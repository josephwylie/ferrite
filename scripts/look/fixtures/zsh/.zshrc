# The Terminal tab's shell in a look run (ZDOTDIR points here): a prompt
# with no user or host in it, no history written, and the test run the
# prototype's Terminal tab shows.
unset HISTFILE
PROMPT='%1~ ❯ '
RPROMPT=''

cargo() {
  if [[ $1 == nextest ]]; then
    print '    Starting 48 tests across 3 binaries'
    print -P '     %F{green}Summary%f 48 passed, 0 skipped'
  else
    command cargo "$@"
  fi
}
