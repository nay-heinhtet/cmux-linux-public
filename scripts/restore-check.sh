#!/usr/bin/env bash
# Restore check (spec "Testing and acceptance" step 4): screenshot, then kill
# the app, the server and (with --reboot) every terminal host and shell of the
# session, relaunch, and screenshot again.  restore-check.sh <session> <tag> [--reboot] [workspace-index]
set -u
S="$1"; TAG="$2"; MODE="${3:-}"; IDX="${4:-1}"
D="$(cd "$(dirname "$0")/.." && pwd)"; C="$D/scripts/ctl.sh"
"$C" "$S" test-action "@0 select $IDX"; sleep 1.5
"$C" "$S" screenshot "$D/evidence/$TAG-before.png#0"
sleep 22   # let the periodic capture run
AP=$(cat "$XDG_RUNTIME_DIR/cmux-linux-$S.pid"); SP=$(cmux-tui server status --session "$S" | awk '/^pid/{print $2}')
kill -9 "$AP" "$SP"
if [ "$MODE" = "--reboot" ]; then
  for p in $(pgrep -f '__terminal-host'); do
    kids=$(ps -eo pid,ppid | awk -v h="$p" '$2==h{print $1}')
    for k in $kids; do
      if tr '\0' '\n' < "/proc/$k/environ" 2>/dev/null | grep -q "^CMUX_TUI_SOCKET=.*/$S.sock"; then kill -9 "$p" $kids; break; fi
    done
  done 2>/dev/null
fi
sleep 1.5
"$D/scripts/dev.sh" start "$S"; sleep 4
"$C" "$S" test-action "@0 select $IDX"; sleep 2
"$C" "$S" screenshot "$D/evidence/$TAG-after.png#0"
grep 'rebuilt' "$XDG_RUNTIME_DIR/cmux-linux-$S.log" || true
