#!/usr/bin/env bash
# Drive a running cmux-linux over D-Bus: ctl.sh <session> <action> [string-arg]
# e.g. ctl.sh test-2 screenshot /tmp/x.png ; ctl.sh test-2 test-action "win split-right"
set -euo pipefail
s="$1"; act="$2"; arg="${3-}"
id="com.cmuxterm.CmuxLinux"; [ "$s" != main ] && id="$id.s_${s//-/_}"
path="/${id//./\/}"
# A blanked display stops frame callbacks, and an unrendered window snapshots
# as empty, so wake the display before capturing.
if [ "$act" = screenshot ] && [ ! -S "$XDG_RUNTIME_DIR/wayland-cmuxtest" ]; then
  gdbus call --session --dest org.freedesktop.ScreenSaver --object-path /ScreenSaver \
    --method org.freedesktop.ScreenSaver.SimulateUserActivity >/dev/null 2>&1 || true
  sleep 1.2
fi
if [ -n "$arg" ]; then param="[<'${arg//\'/\\\'}'>]"; else param="[]"; fi
gdbus call --session --dest "$id" --object-path "$path" \
  --method org.freedesktop.Application.ActivateAction "$act" "$param" '{}' >/dev/null
