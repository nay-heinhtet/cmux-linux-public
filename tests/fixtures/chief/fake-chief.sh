#!/bin/sh
# Stand-in for the Chief brain (`claude --append-system-prompt <Chief prompt>`):
# shows it got the prompt, then does what the prompt teaches for "start a
# task": one `cmux chief dispatch … --wait-working --json -- '<task>'`.
here=$(cd "$(dirname "$0")" && pwd)
while [ $# -gt 0 ]; do
  case $1 in --append-system-prompt) prompt=$2; shift 2;; *) shift;; esac
done
echo "chief: system prompt begins: $(printf '%s' "$prompt" | head -c 70)…"
printf '%s' "$prompt" | grep -q 'cmux chief dispatch' && echo "chief: prompt teaches cmux chief dispatch"
echo "user> run the project tests in a new workspace"
CMUX_CHIEF_CLAUDE_PATH="$here/fake-agent.sh" CMUX_CUSTOM_CLAUDE_PATH="$here/fake-agent.sh" \
  cmux chief dispatch --agent claude --name "Run project tests" --cwd "$here/../project" --wait-working --json -- 'Run the project tests and report failures.'
echo "chief: Started \"Run project tests\"; the agent is working there."
exec sleep 600
