#!/usr/bin/env bash
# Dev helper: dev.sh start|stop|restart <session>
# Runs the build in ../dist (made by `cbuild`) against a session, pid in $XDG_RUNTIME_DIR.
set -u
cmd="$1"; s="${2:-test-2}"
pidf="${XDG_RUNTIME_DIR:-/tmp}/cmux-linux-$s.pid"
log="${CMUX_LINUX_LOG:-${XDG_RUNTIME_DIR:-/tmp}/cmux-linux-$s.log}"
stop() { [ -f "$pidf" ] && kill "$(cat "$pidf")" 2>/dev/null; rm -f "$pidf"; sleep 0.5; }
# Checks run on a private headless KWin (`kwin_wayland --virtual`) when one
# is up, so a locked or blanked desktop never suspends the window under test.
disp="${CMUX_LINUX_DISPLAY:-wayland-cmuxtest}"
if [ -S "${XDG_RUNTIME_DIR}/$disp" ]; then export WAYLAND_DISPLAY="$disp"; fi
# Never leak the calling agent's Claude Code session into test servers.
for v in $(env | grep -E '^(CLAUDE|CLAUDECODE|ANTHROPIC)' | cut -d= -f1); do unset "$v"; done
start() {
  setsid -f "$(dirname "$0")/../dist/cmux-linux" --session "$s" >"$log" 2>&1
  sleep 0.3; pgrep -n -f "dist/cmux-linux --session $s\$" >"$pidf"
  sleep "${WAIT:-2.5}"
}
case "$cmd" in start) start;; stop) stop;; restart) stop; start;; esac
