#!/bin/sh
# A tiny sidebar plugin for tests: prints the workspace list every 2 s.
while :; do
  printf '\033[H\033[2J\033[1m cmux test plugin\033[0m\n'
  cmux-tui --socket "$CMUX_TUI_SOCKET" workspace list 2>/dev/null | head -10
  sleep 2
done
