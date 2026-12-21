#!/usr/bin/env bash
# Fires each implemented extra action on a running test app and logs the
# window state after it: extras-check.sh <session> <out.txt>
set -u
s="$1"; out="$2"; d="$(dirname "$0")"
log="${XDG_RUNTIME_DIR:-/tmp}/cmux-linux-$s.log"
cli="$d/../dist/cmux --session $s"
: >"$out"
mark=$(wc -l <"$log")
act() { "$d/ctl.sh" "$s" test-action "$*"; sleep "${PAUSE:-0.8}"; }
step() {
  echo "### $*" >>"$out"
  act action "$@"
  act ui-state
  tail -n +"$((mark + 1))" "$log" | grep -E 'cmux-linux: (action|ui-state)' >>"$out"
  mark=$(wc -l <"$log")
  $cli tree 2>/dev/null | sed -n '/^workspace:[0-9]*  extras/,/^workspace/p' | grep -v '^workspace:[0-9]*  [^e]' | sed 's/^/    tree: /' >>"$out"
}
step newLocalWorkspace
$cli workspace "$($cli tree | grep "^workspace" | tail -1 | awk "{print \$2}")" rename extras >/dev/null 2>&1
for a in "splitRight" "splitDown" "newSurface" "newSurface" "prevSurface" "nextSurface" "selectSurfaceByNumber 1" \
  "moveSurfaceRight" "moveSurfaceLeft" "focusPreviousPane" "focusNextPane" "focusPaneByNumber 1" "focusHistoryBack" \
  "focusHistoryForward" "focusHistoryLast" "resizePaneLeft" "resizePaneRight" "equalizeSplits" "newPaneAutoLayout" \
  "increaseWorkspaceTerminalFontSize" "increaseWorkspaceTerminalFontSize" "decreaseWorkspaceTerminalFontSize" \
  "resetWorkspaceTerminalFontSize" "clearScreenKeepScrollback" "sizeTerminalToMyWindow" "triggerFlash" \
  "closeOtherTabsInPane" "closeTab" "toggleSidebar" "toggleSidebar" "focusSidebar" "moveWorkspaceUp" "moveWorkspaceDown" \
  "prevSidebarTab" "nextSidebarTab" "selectWorkspaceByNumber 1" "toggleFullScreen" "toggleFullScreen" "reloadConfiguration" \
  "toggleUnread" "markAllNotificationsRead" "newWindow" "closeWindow"; do
  step $a
done
