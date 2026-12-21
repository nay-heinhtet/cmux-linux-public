#!/bin/sh
# Feature 12 pass check: a script makes a workspace, splits it, sends keys.
set -eu
S="${1:-test-3}"
ws=$(cmux --session "$S" new-workspace --name scripted --cwd /tmp | awk '{print $2}')
echo "created $ws"
cmux --session "$S" new-split right --workspace "$ws"
cmux --session "$S" send --workspace "$ws" 'echo hello from a cmux script\n'
cmux --session "$S" send-key --workspace "$ws" ctrl-l
cmux --session "$S" send --workspace "$ws" 'printf "typed by script: %s\\n" "$(pwd)"'
cmux --session "$S" send-key --workspace "$ws" enter
sleep 1
cmux --session "$S" list-panes --workspace "$ws"
cmux --session "$S" read-screen --workspace "$ws" --lines 3
