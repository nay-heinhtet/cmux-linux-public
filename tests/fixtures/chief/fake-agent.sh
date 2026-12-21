#!/bin/sh
# Stand-in coding agent for `cmux chief dispatch`: takes the task as its last
# argument and reports a working turn through the agent hooks like Claude Code.
task=$(eval echo \${$#})
sid=$(cat /proc/sys/kernel/random/uuid)
hook() {
  [ -n "$CMUX_TUI_HOOK" ] || return 0
  printf '{"session_id":"%s","hook_event_name":"%s","cwd":"%s","transcript_path":""}' "$sid" "$1" "$PWD" | "$CMUX_TUI_HOOK" claude "$1" >/dev/null 2>&1
}
echo "agent: task: $task"
echo "agent: cwd: $PWD"
hook SessionStart
hook UserPromptSubmit
echo "agent: working…"
exec sleep 600
