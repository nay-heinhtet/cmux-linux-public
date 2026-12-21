#!/bin/sh
# /usr/bin/cmux-linux: the app with its bundled cmux-tui server.
: "${CMUX_LINUX_SERVER_BIN:=/usr/lib/cmux-linux/cmux-tui}"
export CMUX_LINUX_SERVER_BIN
exec /usr/lib/cmux-linux/cmux-linux "$@"
