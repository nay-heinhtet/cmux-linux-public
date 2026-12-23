# cmux-linux report

cmux-linux is a native Linux port of the cmux Mac app (Mac sources at cmux commit `dd0ff4a4`, version 0.65.2). It is a GTK 4 + libadwaita client of the unchanged `cmux-tui` server, with VTE terminals and a CEF browser. Every line of `PARITY.md` is marked:

| Status | Count |
|---|---|
| Main features: works | 6 |
| Main features: works, with differences | 17 |
| Main features: partly blocked | 1 |
| Extras: works | 68 |
| Extras: works, with differences | 9 |
| Extras: blocked or on hold | 5 |
| Packaging | built and installed system-wide |

`PARITY.md` has the full notes.

## Main features

| # | Feature | Status | Difference from the Mac app |
|---|---|---|---|
| 1 | Window and workspaces | differs | Closing one of several windows moves its workspaces to another window instead of closing them. |
| 2 | Vertical tabs sidebar | differs | Long paths are shortened in the middle, not by the Mac's `…/` rules. |
| 3 | Splits and horizontal tabs | works | — |
| 4 | Terminals | differs | Right-click always opens the cmux menu, even when the program in the terminal uses the mouse. |
| 5 | Agent notification rings | differs | A prompt dismissed with Esc leaves the agent marked "needs input" until its next hook event. |
| 6 | Notification panel | differs | Dismiss hides one row locally; the server can only clear per terminal or all. |
| 7 | Desktop notifications | works | Delivery was proven through the D-Bus log; the popup wasn't clicked, because the screen was locked during the run. |
| 8 | Hook install | works | — |
| 9 | Chromium browser pane | differs | Software rendering, pop-ups open in the same tab, and DevTools opens as a split. Pages run in Chromium's sandbox; without one, the browser stays off. |
| 10 | Scriptable browser | differs | A session started outside the app needs a restart by the app before agents can drive its browser. |
| 11 | Session restore | differs | Restored history is plain text, and programs aren't revived after a reboot (as specified). |
| 12 | CLI and socket API | differs | Mac-only command families (cloud, VM, mobile, simulator) aren't translated; `--window` is ignored. |
| 13 | Ghostty config | differs | Options VTE can't do (shaders, ligatures, font features, keybinds) are listed instead of applied. |
| 14 | Keyboard shortcuts | differs | Cmd maps to Ctrl+Shift (and Super for some); the desktop may take Super shortcuts first. |
| 15 | Command palette and custom commands | differs | `setting` actions, action icons and chord shortcuts in `cmux.json` aren't supported. |
| 16 | Find and global search | differs | Browser page text isn't indexed (titles and URLs are), and there's no stored index. |
| 17 | Window hints | works | — |
| 18 | SSH workspaces | works | — |
| 19 | Claude Code Teams | works | Checked with a stand-in that replays Claude Code's tmux calls, not live Claude. |
| 20 | Agent hibernation | differs | No memory-pressure trigger, and the placeholder is a sleeping shell rather than an in-app view. |
| 21 | Canvas | differs | No viewport zoom or overview, and no join/break of panes. |
| 22 | Chief | differs | Chief is a terminal chat, with no Home chat UI, memory editor or Cloud section. |
| 23 | Browser import | differs | Imports cookies only, with no history or bookmarks. |
| 24 | Settings, updates, localization, account and cloud | partly blocked | See the notes after this table. |

Notes on feature 24:
- **Blocked:** finishing sign-in, Cloud, Devices, Mobile and Hive. They need a cmux account and plan, which this run was not allowed to use.
- **Settings:** about 60 Mac settings tied to Mac-only features are missing.
- **Updates:** the check reports upstream releases but doesn't install them.
- **Translations:** cover about 175 strings per language.

## Extras with differences, blockers and new keys

| Extra | Status | Difference |
|---|---|---|
| E2 Show/Hide All Windows hotkey | differs | Wayland apps can't register global hotkeys. Bind `cmux app toggle-windows` in the desktop's shortcut settings. |
| E5 Tray icon | differs | A StatusNotifierItem with the unread count; right click opens the notification list in the window rather than a dropdown. |
| E9 Restore previous launch | differs | The app always restores at launch, so there is no separate action. |
| E43 Jump to last prompt | differs | No prompt marks reach the app, so it finds the last prompt-looking line. |
| E47 Text box | differs | A compose dialog rather than a box under the terminal. |
| E55 Dock | differs | The docked shell is the app's own terminal, so it doesn't survive an app restart. |
| E60 Agent inbox | differs | Lists unread agent alerts; the server doesn't expose agent-to-agent messages. |
| E75 Telemetry setting | differs | The setting is stored, but nothing is ever sent. |
| E76 Shift+Enter | works | Sends ESC CR, so Claude Code inserts a new line. Tested with real keys in Claude Code; plain Enter unchanged. |
| E77 Ctrl+Backspace | works | Sends Ctrl+W. Tested with real keys in bash (`aaa bbb` → `aaa`) and Claude Code; plain Backspace unchanged. |
| E79 Slow server at boot | works | Fixed a bug that erased saved layouts when the server started late after a reboot. Tested with a server that starts 25 s late after a simulated reboot: both workspaces and their history came back. |
| E80 Image paste, any image type | works | Ctrl+Shift+V now takes JPEG and other types, not only PNG. Not tested live (no `wl-copy` to put a JPEG on the clipboard). Claude Code's own Ctrl+V needs `wl-clipboard` installed. |
| E81 New tab in an empty workspace | works | Fixed: Ctrl+Shift+T did nothing in workspaces whose terminals died, because the app sent it to a dead pane. Now it opens a terminal, and empty workspaces show an Open Terminal button. Tested with real keys after killing a session's terminals. |
| E82 Disk backups | works | Every 5 minutes cmux copies layouts and terminal history to `~/.local/state/cmux-linux/backups/<session>/<UTC time>/`, synced to disk and renamed into place so a power cut cannot leave a half-written backup. Keeps the newest 12 plus one per day for 7 days. If the saved state comes back empty after a crash, cmux takes the layouts from the newest backup. Tested: wiped the saved state and killed the server and terminals, relaunch rebuilt the workspace from the backup. |
| E78 Pane drag and drop | differs | Drag a tab onto a pane's edge to split, or onto its center to join as tabs. Tested with real pointer input. Plain Ctrl+V paste was dropped. |
| E56 Machines sidebar | blocked | Needs a cmux account and plan. |
| E70 iOS Simulator | blocked | macOS only. |
| E71 Computer Use | blocked | Built on macOS Accessibility APIs. |
| E72 Menu bar profiling | blocked | Built on macOS sampling tools. |
| E73 Team picker | blocked | Needs a cmux account. |

## How it was checked

- **Isolated test sessions.** Every check ran against test sessions (`test-2`, `test-3`, `test-5`) on a private headless KWin, so the locked desktop never blocked them. Your `main` session was never touched.
- **Stand-ins for Claude.** To save your usage, Claude-driven features (teams, hibernation, fork, Chief) were checked with stand-in scripts in `tests/fixtures/`. They report through the real agent hooks. During the hibernation work, real Claude started once by mistake. It stopped at the folder-trust prompt, which I cancelled.
- **Browser import.** It used a throwaway Chrome profile. Your Chrome profile wasn't read.
- **Bugs fixed while checking extras:**
  - A crash when switching tabs during a layout rebuild.
  - Move Workspace Down did nothing.
  - Moving a tab right did nothing.
  - A dead binary path after rebuilds.

## Changes outside the repo

- **Status line in `~/.claude/settings.json`.** A `statusLine` entry now runs `~/.local/bin/cmux-usage-statusline`, which writes usage to `~/.local/state/cmux-linux/usage.json`. It was added at your request, for pacing the run.
- **Test files under `~/.local/share/cmux-linux-test`.** They hold the test sshd. Nothing in `~/.ssh` or `~/.config` was written.
- **Test KWin on a private bus.** Earlier runs started the headless test KWin on your desktop's D-Bus. When it exited it deactivated KWin's global shortcuts (Alt+Tab stopped until you logged in again). Tests now run it under `dbus-run-session`. On the 2026-11-30 run, your desktop's shortcuts stayed active throughout.
- **Not done: Docs logging and the artifact index.** Your CLAUDE.md asks for the learning log and artifact index in Claude Docs. They were skipped, because this run was told not to use connected accounts.
- **Not touched: pid 71688.** It wasn't started by this run, and it had exited on its own by the end. All test servers and helpers (headless KWin, test sshd on port 2222, local sites on 3000 and 8765) were stopped. The first cleanup missed 52 terminal processes that cmux-tui keeps alive after its server stops (for session restore), in test-3, test-5, test-6 and test-7; they were stopped later. Your `main` session was never stopped.

## Run it

```sh
# development build
cd ~/src/cmux-linux
cargo build --release --offline
target/release/cmux-linux                     # the main session
target/release/cmux-linux --session test-1    # a separate session
target/release/cmux --help                    # the CLI

# tests
cargo test --offline

# package
cd packaging/arch && makepkg -si
```

**Packaging status: installed.**
- **Built:** `makepkg -fd` built `packaging/arch/cmux-linux-0.65.2-1-x86_64.pkg.tar.zst`, and all tests passed.
- **Installed:** the run had no sudo, so you ran `sudo pacman -U` on that file. `/usr/bin/cmux-linux` starts the app with its bundled server, and `/usr/bin/cmux` is the CLI. The interim `~/.local` copy was removed.
- **Note:** `makepkg -s` asks pacman for `cargo`, but cargo comes from rustup here. Use `makepkg -sid` or install the `rust` package.
- **Disk:** /home filled up during packaging. `cargo clean` later freed 9.9 GB; rebuilding needs no download, because CEF lives in `~/src/cef-cache`.

## Update it

```sh
# 1. Update the cmux checkout and rebuild the pinned server.
cd ~/src/cmux && git pull && (cd cmux-tui && cargo build --release)
# 2. Move the pin in ~/src/cmux-linux/Cargo.toml (comment) and
#    BASE_VERSION in crates/core/src/update.rs, then rebuild and test.
cd ~/src/cmux-linux && cargo build --release --offline && cargo test --offline
# 3. Refresh the generated tables from the Mac sources.
python3 scripts/gen-shortcuts.py && python3 scripts/gen-i18n.py
# 4. Rebuild the package.
cd packaging/arch && makepkg -sif
```
