#!/usr/bin/env bash
# Starts a private headless KWin (Wayland) for visual checks: headless-kwin.sh [start|stop]
sock=wayland-cmuxtest
case "${1:-start}" in
  start) [ -S "$XDG_RUNTIME_DIR/$sock" ] && exit 0
         setsid -f bash -c "kwin_wayland --virtual --socket $sock --width 1600 --height 1000 --no-lockscreen >$XDG_RUNTIME_DIR/kwin-cmuxtest.log 2>&1"
         sleep 2 ;;
  stop)  pkill -f "kwin_wayland --virtual --socket $sock" ;;
esac
