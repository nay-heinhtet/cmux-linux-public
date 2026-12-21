#!/bin/sh
# Stand-in teammate: announces itself, then reports to the agent hooks the
# way Claude Code does: SessionStart, then "researcher" asks to run a tool
# (PermissionRequest) and "tester" finishes its turn (Stop).
name=$1
sid=$(cat /proc/sys/kernel/random/uuid)
echo "teammate $name: working (TMUX_PANE=$TMUX_PANE)"
hook() {
  [ -n "$CMUX_TUI_HOOK" ] || return 0
  printf '{"session_id":"%s","hook_event_name":"%s","cwd":"%s","transcript_path":""%s}' \
    "$sid" "$1" "$PWD" "$2" | "$CMUX_TUI_HOOK" claude "$1" >/dev/null 2>&1
}
hook SessionStart ""
sleep 0.5
hook UserPromptSubmit ""
sleep 2
if [ "$name" = researcher ]; then
  hook PermissionRequest ',"tool_name":"Bash","tool_input":{"command":"cargo test"}'
  echo "teammate $name: waiting for permission to run cargo test"
else
  hook Stop ',"stop_hook_active":false'
  echo "teammate $name: done"
fi
exec cat
