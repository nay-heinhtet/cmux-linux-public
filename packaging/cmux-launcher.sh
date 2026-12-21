#!/bin/sh
# cmux launcher (~/.local/bin/cmux): the packaged CLI when installed,
# otherwise the development build.
for c in /usr/lib/cmux-linux/cmux "$HOME/src/cmux-linux/target/release/cmux" "$HOME/src/cmux-linux/target/debug/cmux"; do
  [ -x "$c" ] && exec "$c" "$@"
done
echo "cmux: cmux-linux is not installed" >&2
exit 127
