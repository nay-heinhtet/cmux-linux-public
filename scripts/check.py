#!/usr/bin/env python3
"""Reliability check: runs the real app on a private test session and says
pass or fail. Takes a few minutes and needs no help.

    scripts/check.py [--no-previous] [--only NAME[,NAME]]

CHECK_BIN_DIR       build under test (default: <target>/release)
CHECK_PREVIOUS_DIR  the previous package's files (default: /usr/lib/cmux-linux)
CHECK_SERVER_BIN    cmux-tui to use (default: the previous package's)

Nothing of yours is touched: home, state, config, runtime folder, D-Bus
session and display are all private and removed afterwards.
"""
import argparse, json, os, re, shutil, signal, socket, subprocess, sys, tempfile, time
from pathlib import Path

REPO = Path(__file__).resolve().parent.parent
FIXTURES = REPO / "tests/fixtures/check"
SESSION = "check"
APP_ID = f"com.cmuxterm.CmuxLinux.s_{SESSION}"
# Never run from the menu sweep: they end the app or reach outside the sandbox.
SKIP_ACTIONS = re.compile(r"quit|close|sleep|lock|update|logout|restart", re.I)
MARK = "check-history-7351"
DOCK = "cmux-linux:dock"


class Fail(Exception):
    pass


def expect(cond, what):
    if not cond:
        raise Fail(what)


def wait_for(what, probe, timeout=30.0):
    end = time.time() + timeout
    last = None
    while time.time() < end:
        try:
            last = probe()
            if last:
                return last
        except (OSError, ValueError, KeyError) as e:
            last = e
        time.sleep(0.5)
    raise Fail(f"{what} (waited {timeout:.0f} s; last seen: {last!r})")


# ---- the sandbox ----

def ancestors():
    """This script and whatever started it, which cleanup must leave alone."""
    out, pid = set(), os.getpid()
    while pid > 1:
        out.add(pid)
        try:
            pid = int(Path(f"/proc/{pid}/stat").read_text().rsplit(")", 1)[1].split()[1])
        except OSError:
            break
    return out


def sandbox_processes(root, keep=()):
    """Processes started inside the sandbox, found by their environment."""
    want = f"XDG_RUNTIME_DIR={root}/run".encode()
    out, ours = {}, ancestors()
    for d in Path("/proc").iterdir():
        if not d.name.isdigit() or int(d.name) in ours:
            continue
        try:
            if want not in (d / "environ").read_bytes().split(b"\0"):
                continue
            cmd = (d / "cmdline").read_bytes().replace(b"\0", b" ").decode(errors="replace").strip()
            comm = (d / "comm").read_text().strip()
        except OSError:
            continue
        if comm not in keep and cmd:
            out[int(d.name)] = cmd
    return out


HOST = ("kwin_wayland", "dbus-daemon", "dbus-run-sessio", "gdbus")


def kill(pids):
    for p in pids:
        try:
            os.kill(p, signal.SIGKILL)
        except ProcessLookupError:
            pass


class Box:
    def __init__(self, root, bin_dir, previous_dir, server_bin):
        self.root = root
        self.display = None
        self.bin_dir, self.previous_dir, self.server_bin = bin_dir, previous_dir, server_bin
        self.app = None
        self.log = self.root / "app.log"

    def env(self):
        return dict(os.environ)

    def start_display(self):
        self.display = subprocess.Popen(["kwin_wayland", "--virtual", "--socket", "wayland-check", "--width", "1600", "--height", "1000",
                          "--no-lockscreen"], env={k: v for k, v in self.env().items() if k != "WAYLAND_DISPLAY"},
                         stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)
        wait_for("the hidden display did not start", lambda: (self.root / "run/wayland-check").exists(), 15)

    # -- the app --

    def start(self, bin_dir=None, server=None):
        env = self.env()
        env["CMUX_LINUX_SERVER_BIN"] = str(server or self.server_bin)
        env["CHECK_REAL_SERVER"] = str(self.server_bin)
        with open(self.log, "ab") as log:
            self.app = subprocess.Popen([str((bin_dir or self.bin_dir) / "cmux-linux"), "--session", SESSION],
                                        env=env, stdout=log, stderr=log, start_new_session=True)
        self.wait_ready()

    def wait_ready(self):
        """Until the app answers on the bus and has had time to act on what it found."""
        wait_for("the app did not start", lambda: not self.alive() or self.action("test-action", "ready"), 60)
        time.sleep(6)

    def alive(self):
        return self.app is not None and self.app.poll() is None

    def kill_app(self):
        if self.app:
            self.app.kill()
            self.app.wait()

    def action(self, name, arg=None):
        param = "[]" if arg is None else "[<'%s'>]" % arg.replace("\\", "\\\\").replace("'", "\\'")
        return subprocess.run(["gdbus", "call", "--session", "--timeout", "10", "--dest", APP_ID,
                               "--object-path", "/" + APP_ID.replace(".", "/"),
                               "--method", "org.freedesktop.Application.ActivateAction", name, param, "{}"],
                              env=self.env(), capture_output=True).returncode == 0

    def test_action(self, cmd):
        return self.action("test-action", cmd)

    def reboot(self):
        """Ends everything of the session, as a power cut would."""
        self.kill_app()
        for _ in range(3):
            kill(sandbox_processes(self.root, keep=HOST))
            time.sleep(0.7)

    # -- the server --

    def call(self, cmd, **params):
        path = self.root / "run" / f"cmux-tui-{os.getuid()}" / f"{SESSION}.sock"
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(10)
            s.connect(str(path))
            f = s.makefile("rw")
            f.write(json.dumps({"id": 1, "cmd": cmd, **params}) + "\n")
            f.flush()
            while True:
                r = json.loads(f.readline())
                if r.get("id") == 1:
                    expect(r.get("ok"), f"server command {cmd} failed: {r}")
                    return r.get("data") or {}

    def server_pid(self):
        out = subprocess.run([str(self.server_bin), "server", "status", "--session", SESSION], env=self.env(),
                             capture_output=True, text=True).stdout
        m = re.search(r"^pid\s+(\d+)", out, re.M)
        return int(m.group(1)) if m else None

    def workspaces(self):
        return [w for w in self.call("list-workspaces")["workspaces"] if w.get("name") != DOCK]

    def docks(self):
        """The live Dock shells."""
        return [t for w in self.call("list-workspaces")["workspaces"] if w.get("name") == DOCK
                for s in w["screens"] for p in s["panes"] for t in p["tabs"] if not t.get("dead")]

    def running(self, command):
        return sorted(p for p, c in sandbox_processes(self.root).items() if c == command)

    def tabs(self):
        return [t for w in self.workspaces() for s in w["screens"] for p in s["panes"] for t in p["tabs"]]

    def screen(self, surface):
        return self.call("read-screen", surface=surface).get("text", "")

    def layout(self):
        """What a person would see: splits, and each tab's kind and folder."""
        def shape(node, panes):
            if "pane" in node:
                return panes[node["pane"]]
            return [node.get("dir"), shape(node["a"], panes), shape(node["b"], panes)]

        def folder(t):
            if t.get("kind") == "browser":
                return ["browser", t.get("url")]
            info = self.call("process-info", surface=t["surface"])
            return ["terminal", info.get("foreground_cwd") or info.get("cwd")]

        out = []
        for w in self.workspaces():
            for s in w["screens"]:
                panes = {p["id"]: [folder(t) for t in p["tabs"]] for p in s["panes"]}
                out.append(shape(s["layout"], panes))
        return out

    def programs(self):
        return sorted(p for p, c in sandbox_processes(self.root).items() if c.startswith("sleep 7351"))

    def surface_showing(self, text):
        for t in self.tabs():
            if t.get("kind") != "browser" and text in self.screen(t["surface"]):
                return t["surface"]
        return None

    def cleanup(self):
        self.kill_app()
        for _ in range(3):
            kill(sandbox_processes(self.root))
            time.sleep(0.5)
        if self.display:  # its environment can't be read, so end it by handle
            self.display.kill()
            self.display.wait()
        shutil.rmtree(self.root, ignore_errors=True)


def sandbox_env(root):
    """A home, state, config, runtime folder and PATH of the check's own."""
    home = root / "home"
    for d in ("home/proj-a", "home/proj-b", "run", "bin"):
        (root / d).mkdir(parents=True)
    os.chmod(root / "run", 0o700)
    for f in ("claude", "xdg-open"):
        os.symlink(FIXTURES / f, root / "bin" / f)
    e = {k: v for k, v in os.environ.items() if not re.match(r"CLAUDE|ANTHROPIC|CMUX|XDG_|WAYLAND|DISPLAY|DBUS_", k)}
    e.update(HOME=str(home), XDG_RUNTIME_DIR=str(root / "run"), XDG_STATE_HOME=str(home / "state"),
             XDG_CONFIG_HOME=str(home / "config"), XDG_DATA_HOME=str(home / "data"), XDG_CACHE_HOME=str(home / "cache"),
             SHELL="/bin/bash", BROWSER="true", PATH=f"{root / 'bin'}:{e['PATH']}", WAYLAND_DISPLAY="wayland-check",
             CMUX_LINUX_NO_ONBOARDING="1", CHECK_ROOT=str(root))
    return e


# ---- the checks, in the order they build on each other ----

def setup(box):
    """Two panes in two folders: a program and history in one, a chat in the other."""
    home = box.root / "home"
    box.start()
    first = wait_for("the app opened no terminal", lambda: [t for t in box.tabs()], 60)[0]["surface"]
    box.call("send", surface=first, text=f"cd {home}/proj-a && echo {MARK} && sleep 7351\n")
    pane = box.workspaces()[0]["screens"][0]["panes"][0]["id"]
    second = box.call("split", pane=pane, dir="right")["surface"]
    box.call("send", surface=second, text=f"cd {home}/proj-b && claude\n")
    wait_for("the fake chat did not start", lambda: "lighthouse" in box.screen(second), 30)
    box.sid = re.search(r"New session (\S+)", box.screen(second)).group(1)
    wait_for("the program did not start", lambda: len(box.programs()) == 1)
    time.sleep(25)  # one periodic save of layouts and history
    box.wanted = box.layout()
    expect(len(box.wanted) == 1 and box.wanted[0][0] == "right", f"setup layout is wrong: {box.wanted}")


def same_layout(box, when, timeout=40):
    def probe():
        got = box.layout()
        return got == box.wanted or (_ for _ in ()).throw(ValueError(f"layout is {got}, wanted {box.wanted}"))
    wait_for(f"the layout did not come back {when}", probe, timeout)


def kill_app(box):
    before = box.programs()
    box.kill_app()
    box.start()
    same_layout(box, "after the app was killed")
    expect(box.programs() == before, f"running programs changed: {before} -> {box.programs()}")


def kill_server(box):
    before = box.programs()
    kill([box.server_pid()])
    try:
        wait_for("server back", box.server_pid, 15)
    except Fail:
        box.kill_app()
        box.start()
    same_layout(box, "after the server was killed")
    expect(box.programs() == before, f"running programs changed: {before} -> {box.programs()}")


def rebooted(box):
    """The chat's offer and the history after a rebuild; returns the offer's surface."""
    same_layout(box, "after a reboot", 60)
    wait_for("the history did not come back", lambda: box.surface_showing(MARK), 20)
    return wait_for("no offer to resume the chat", lambda: box.surface_showing("Press Enter to resume"), 20)


def fake_reboot(box):
    box.reboot()
    box.start()
    offer = rebooted(box)
    expect("Resumed session" not in box.screen(offer), "the chat resumed by itself")
    time.sleep(25)
    box.reboot()  # an offer nobody answered must survive another reboot
    box.start()
    offer = rebooted(box)
    box.call("send", surface=offer, text="\r")
    try:
        wait_for("Enter did not resume the chat", lambda: f"Resumed session {box.sid}" in box.screen(offer), 20)
    except Fail as e:
        raise Fail(f"{e}\n{box.screen(offer)}")
    time.sleep(25)


def late_server(box):
    box.reboot()
    box.start(server=FIXTURES / "slow-server")
    same_layout(box, "when the server started 25 s late", 90)
    time.sleep(25)


def wiped_state(box):
    box.kill_app()
    box.start()  # a fresh run backs up at its first save
    same_layout(box, "before wiping")
    time.sleep(25)
    box.kill_app()
    state = box.root / "home/state/cmux-linux"
    expect(list((state / "backups" / SESSION).glob("2*")), "no backup was written")
    windows = json.loads((state / "windows.json").read_text())["sessions"][SESSION]
    for subject in ["synced"] + [w["id"] for w in windows]:
        box.call("put-frontend-projection", frontend="cmux-linux", scope="personal" if subject != "synced" else "shared",
                 subject_key=subject, schema_version=1, projection={}, origin="check", mutation_id=f"wipe-{subject}-{time.time()}")
    box.reboot()
    box.start()
    same_layout(box, "from the backup after the saved state was wiped", 60)
    time.sleep(25)


def previous_package(box):
    expect((box.previous_dir / "cmux-linux").exists(),
           f"no previous package in {box.previous_dir}; pass --no-previous once if there is none")
    box.reboot()
    box.start(bin_dir=box.previous_dir)
    same_layout(box, "in the previous package", 60)
    box.kill_app()
    box.start()


def open_dock(box, window=0, count=1):
    box.test_action(f"@{window} action switchRightSidebarToDock")
    return wait_for("no Dock shell appeared", lambda: len(box.docks()) == count and box.docks(), 20)


def dock_survives(box):
    surface = open_dock(box)[0]["surface"]
    time.sleep(2)
    box.call("send", surface=surface, text="sleep 7352\n")
    before = wait_for("the Dock program did not start", lambda: box.running("sleep 7352"))
    box.kill_app()
    box.start()
    open_dock(box)
    expect(box.running("sleep 7352") == before, "the Dock program did not survive killing the app")
    expect(box.docks()[0]["surface"] == surface, "the app opened another Dock shell instead of its own")
    box.reboot()
    box.start()
    open_dock(box)
    expect(not box.running("sleep 7352"), "the Dock program is still there after a reboot")
    same_layout(box, "with a Dock shell, after a reboot", 60)


def window_close_asks(box):
    box.test_action("action newWindow")
    time.sleep(4)
    first = {t["surface"] for t in open_dock(box)}
    second = [t for t in open_dock(box, window=1, count=2) if t["surface"] not in first][0]["surface"]
    time.sleep(2)
    box.call("send", surface=second, text="sleep 7353\n")
    wait_for("the second Dock program did not start", lambda: box.running("sleep 7353"))
    box.test_action("@1 action closeWindow")
    time.sleep(3)
    expect(box.running("sleep 7353") and len(box.docks()) == 2, "closing a window ended its Dock program without asking")
    box.test_action("dialog cancel")
    time.sleep(1)
    expect(box.running("sleep 7353"), "Cancel still ended the Dock program")
    box.test_action("@1 action closeWindow")
    time.sleep(2)
    box.test_action("dialog close")
    wait_for("Close did not end the Dock shell", lambda: not box.running("sleep 7353") and len(box.docks()) == 1, 20)


def quit_asks(box):
    same_layout(box, "before the quit check", 60)
    # A chat of its own: earlier checks may have left only old output behind.
    pane = box.workspaces()[0]["screens"][0]["panes"][0]["id"]
    chat = box.call("new-tab", pane=pane)["surface"]
    time.sleep(2)
    box.call("send", surface=chat, text="claude\n")
    wait_for("the fake chat did not start", lambda: "lighthouse" in box.screen(chat), 30)
    box.call("send", surface=chat, text="busy\n")
    time.sleep(8)  # let the app see the agent working
    expect(box.action("quit"), "the app did not take the Quit action")
    time.sleep(4)
    expect(box.alive(), "Quit ended the app without asking while an agent was busy")
    box.test_action("dialog cancel")


def processes_after_quit(box):
    box.action("quit")
    time.sleep(2)
    box.test_action("dialog quit")
    wait_for("the app did not quit", lambda: not box.alive(), 20)
    time.sleep(5)
    left = sandbox_processes(box.root, keep=HOST)
    expect(not left, "still running after Quit:\n" + "\n".join(f"    {p} {c[:120]}" for p, c in left.items()))


def menu_actions(box):
    names = sorted(set(re.findall(r'action: "(\w+)"', (REPO / "crates/core/src/shortcuts_table.rs").read_text())))
    expect(names, "found no menu actions to try")
    if not box.alive():
        box.start()
        wait_for("the app did not start", box.tabs, 60)
    crashed = []
    for name in [n for n in names if not SKIP_ACTIONS.search(n)]:
        box.test_action(f"action {name}")
        time.sleep(0.3)
        box.test_action("dialog cancel")
        if not box.alive():
            crashed.append(name)
            box.start()
            wait_for("the app did not restart", box.tabs, 60)
    expect(not crashed, f"the app crashed on: {', '.join(crashed)}")


BLOCKING = [kill_app, kill_server, fake_reboot, late_server, wiped_state, previous_package, dock_survives,
            window_close_asks, quit_asks]
WARNING = [processes_after_quit, menu_actions]


def target_dir():
    out = subprocess.run(["cargo", "metadata", "--no-deps", "--format-version", "1"], cwd=REPO,
                         capture_output=True, text=True, check=True).stdout
    return Path(json.loads(out)["target_directory"])


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--no-previous", action="store_true", help="skip the previous-package check (first release only)")
    ap.add_argument("--only", help="run only these checks (comma separated); not a full pass")
    args = ap.parse_args()
    only = set(args.only.split(",")) if args.only else None
    known = {"unit_tests", *(f.__name__ for f in BLOCKING + WARNING)}
    if only and only - known:
        ap.error(f"unknown check: {', '.join(only - known)}; known: {', '.join(sorted(known))}")

    if not os.environ.get("CHECK_ROOT"):
        failed = []
        if not only or "unit_tests" in only:
            r = subprocess.run(["cargo", "test", "--quiet"], cwd=REPO)
            print(("PASS" if r.returncode == 0 else "FAIL") + "  unit_tests", flush=True)
            failed = [] if r.returncode == 0 else ["unit_tests"]
            if only == {"unit_tests"}:
                return r.returncode
        # Everything else runs on a D-Bus session of its own.
        env = sandbox_env(Path(tempfile.mkdtemp(prefix="cmux-check-")))
        env["CHECK_UNIT_FAILED"] = ",".join(failed)
        # The build paths are worked out with the real home, before it is hidden.
        env["CHECK_BIN_DIR"] = os.environ.get("CHECK_BIN_DIR") or str(target_dir() / "release")
        os.execvpe("dbus-run-session", ["dbus-run-session", f"--config-file={FIXTURES / 'dbus.conf'}", "--",
                                        sys.executable, __file__, *sys.argv[1:]], env)

    root = Path(os.environ["CHECK_ROOT"])
    bin_dir = Path(os.environ["CHECK_BIN_DIR"]).resolve()
    previous = Path(os.environ.get("CHECK_PREVIOUS_DIR", "/usr/lib/cmux-linux"))
    server = Path(os.environ.get("CHECK_SERVER_BIN") or previous / "cmux-tui")
    for f in (bin_dir / "cmux-linux", server):
        if not f.exists():
            print(f"FAIL  missing {f}; build first (cargo build --release)")
            shutil.rmtree(root, ignore_errors=True)
            return 1

    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
    failed = [x for x in os.environ.get("CHECK_UNIT_FAILED", "").split(",") if x]
    warnings = []
    box = Box(root, bin_dir, previous, server)
    try:
        box.start_display()
        setup(box)
        for check in BLOCKING + WARNING:
            name = check.__name__
            if (only and name not in only) or (args.no_previous and check is previous_package):
                continue
            began = time.time()
            try:
                if not box.alive() and check not in WARNING:
                    box.start()
                check(box)
                print(f"PASS  {name}  ({time.time() - began:.0f} s)", flush=True)
            except Fail as e:
                (warnings if check in WARNING else failed).append(name)
                print(f"{'WARN' if check in WARNING else 'FAIL'}  {name}: {e}", flush=True)
    except Fail as e:
        failed.append("setup")
        print(f"FAIL  setup: {e}")
    finally:
        if failed:
            print("--- last lines of the app log ---")
            print("\n".join(box.log.read_text(errors="replace").splitlines()[-25:]) if box.log.exists() else "(none)")
        box.cleanup()

    print(f"\nwarnings: {', '.join(warnings) or 'none'}")
    if failed:
        print(f"RESULT: FAIL ({', '.join(failed)})")
        return 1
    print("RESULT: PASS" + (" (partial run)" if only or args.no_previous else ""))
    return 0


if __name__ == "__main__":
    sys.exit(main())
