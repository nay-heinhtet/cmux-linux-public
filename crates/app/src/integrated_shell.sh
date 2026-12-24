# Ends a script by becoming the user's shell, set up as cmux-tui sets up its own
# default shell. cmux-tui does that only for terminals started without a command,
# so a restored or forked tab would otherwise keep whatever PATH the startup
# files leave, and `codex` would run without its hooks (no Working label).
shell=${SHELL:-/bin/bash}
dir=
if [ "${CMUX_TUI_SHELL_INTEGRATION-}" != none ]; then
  dir=$(ls -td "${XDG_STATE_HOME:-$HOME/.local/state}"/cmux-tui/shell-integration/*/ 2>/dev/null | head -n 1)
  dir=${dir%/}
fi
case ${dir:+${shell##*/}} in
  bash)
    if [ -f "$dir/bash/ghostty.bash" ]; then
      if [ -n "${ENV-}" ]; then export GHOSTTY_BASH_ENV="$ENV"; fi
      if [ -z "${HISTFILE-}" ] || [ "$HISTFILE" = "$HOME/.bash_history" ]; then
        export HISTFILE="$HOME/.bash_history" GHOSTTY_BASH_UNEXPORT_HISTFILE=1
      fi
      export ENV="$dir/bash/ghostty.bash" GHOSTTY_BASH_INJECT=1
      exec "$shell" --posix
    fi ;;
  zsh)
    if [ -d "$dir/zsh" ]; then
      if [ -n "${ZDOTDIR-}" ]; then export GHOSTTY_ZSH_ZDOTDIR="$ZDOTDIR"; fi
      export ZDOTDIR="$dir/zsh"
    fi ;;
  fish)
    export GHOSTTY_SHELL_INTEGRATION_XDG_DIR="$dir"
    export XDG_DATA_DIRS="$dir:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}" ;;
esac
exec "$shell"
