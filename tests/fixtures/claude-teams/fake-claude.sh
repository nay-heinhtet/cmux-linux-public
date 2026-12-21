#!/bin/sh
# Stand-in for `claude` under `cmux claude-teams`: makes the same tmux calls,
# in the same order, as Claude Code 2.1.330's TmuxBackend does when it spawns
# two named teammates inside tmux (createTeammatePaneWithLeader,
# setPaneBorderColor, setPaneTitle, rebalancePanesWithLeader,
# sendCommandToPane). Teammates run fake-teammate.sh.
here=$(cd "$(dirname "$0")" && pwd)
echo "lead: claude $*" | cut -c1-120
echo "lead: TMUX=$TMUX TMUX_PANE=$TMUX_PANE teams=$CLAUDE_CODE_EXPERIMENTAL_AGENT_TEAMS"
tmux -V || exit 1
S=${TMUX%%,*}
leader=$TMUX_PANE
win=$(tmux -S "$S" display-message -t "$leader" -p '#{window_id}')
spawn() {
  name=$1 color=$2
  count=$(tmux -S "$S" list-panes -t "$win" -F '#{pane_id}' | grep -c .)
  if [ "$count" -eq 1 ]; then
    pane=$(tmux -S "$S" split-window -d -t "$leader" -h -l 70% -P -F '#{pane_id}' -- cat)
  else
    others=$(tmux -S "$S" list-panes -t "$win" -F '#{pane_id}' | tail -n +2)
    n=$(echo "$others" | grep -c .)
    target=$(echo "$others" | sed -n "$(( (n - 1) / 2 + 1 ))p")
    if [ $((n % 2)) -eq 1 ]; then d=-v; else d=-h; fi
    pane=$(tmux -S "$S" split-window -d -t "$target" $d -P -F '#{pane_id}' -- cat)
  fi
  [ -n "$pane" ] || { echo "lead: split failed"; return 1; }
  tmux -S "$S" set-option -p -t "$pane" window-style "bg=default,fg=$color"
  tmux -S "$S" set-option -p -t "$pane" pane-border-style "fg=$color"
  tmux -S "$S" set-option -p -t "$pane" pane-active-border-style "fg=$color"
  tmux -S "$S" select-pane -t "$pane" -T "$name"
  tmux -S "$S" set-option -p -t "$pane" pane-border-format "#[fg=$color,bold] #{pane_title} #[default]"
  if [ "$(tmux -S "$S" list-panes -t "$win" -F '#{pane_id}' | grep -c .)" -gt 2 ]; then
    tmux -S "$S" select-layout -t "$win" main-vertical
    tmux -S "$S" resize-pane -t "$leader" -x 30%
  fi
  tmux -S "$S" set-option -p -t "$pane" remain-on-exit failed
  tmux -S "$S" show-options -Av -t "$pane" default-shell >/dev/null
  tmux -S "$S" respawn-pane -k -t "$pane" -- "cd '$PWD' && exec '$here/fake-teammate.sh' $name"
  echo "lead: spawned $name in $pane"
}
spawn researcher blue
spawn tester green
echo "lead: panes now: $(tmux -S "$S" list-panes -t "$win" -F '#{pane_id}=#{pane_title}' | tr '\n' ' ')"
exec cat
