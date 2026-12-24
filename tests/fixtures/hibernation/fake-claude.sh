#!/bin/sh
# Stand-in for an interactive `claude` that can be resumed: it keeps a tiny
# transcript per session and reports to the agent hooks like Claude Code
# (SessionStart, UserPromptSubmit, Stop). `--resume <id>` replays that
# session and reports the same session id.
store=${XDG_RUNTIME_DIR:-/tmp}/fake-claude-sessions
mkdir -p "$store"
hook() {
  [ -n "$CMUX_TUI_HOOK" ] || return 0
  printf '{"session_id":"%s","hook_event_name":"%s","cwd":"%s","transcript_path":"%s"%s}' \
    "$sid" "$1" "$PWD" "$store/$sid.log" "$2" | "$CMUX_TUI_HOOK" claude "$1" >/dev/null 2>&1
}
# The server's claude wrapper puts its own flags first, so look everywhere.
resume= fork= prev=
for a in "$@"; do
  [ "$prev" = --resume ] && resume=$a
  [ "$a" = --fork-session ] && fork=1
  prev=$a
done
if [ -n "$resume" ]; then
  sid=$resume
  [ -f "$store/$sid.log" ] || { echo "No conversation found with session ID: $sid"; exit 1; }
  if [ -n "$fork" ]; then
    # Claude Code's fork: a new session that starts from the old transcript.
    old=$sid; sid=$(cat /proc/sys/kernel/random/uuid)
    cp "$store/$old.log" "$store/$sid.log"
    echo "✻ Forked session $old into $sid (pid $$)"
  else
    echo "✻ Resumed session $sid (pid $$)"
  fi
  cat "$store/$sid.log"
  hook SessionStart ',"source":"resume"'
else
  sid=$(cat /proc/sys/kernel/random/uuid)
  echo "✻ New session $sid (pid $$)"
  hook SessionStart ',"source":"startup"'
  sleep 0.4
  hook UserPromptSubmit ''
  printf '> remember the word: lighthouse\n● Noted: lighthouse.\n' | tee "$store/$sid.log"
  hook Stop ',"stop_hook_active":false'
fi
while IFS= read -r line; do
  hook UserPromptSubmit ''
  # "busy" starts a turn that never ends, for checks that need a working agent.
  [ "$line" = busy ] && continue
  printf '> %s\n● (stand-in) ok\n' "$line" | tee -a "$store/$sid.log"
  hook Stop ',"stop_hook_active":false'
done
