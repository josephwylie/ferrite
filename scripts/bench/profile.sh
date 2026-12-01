#!/usr/bin/env bash
# Sample a command's CPU with Windows Performance Recorder and dump the
# trace with symbols, for scripts/bench/stacks.py to read. Needs an
# elevated shell (ETW kernel sampling). Profile runs you do not report.
#
#   scripts/bench/profile.sh target/prof/heavy target/release -- \
#       target/release/ferrite-bench.exe stream-delta --case heavy
#   python -I scripts/bench/stacks.py target/prof/heavy.txt --within scenarios6stream
set -euo pipefail

out=$1
symbols=$2
shift 2
[ "$1" = "--" ] && shift
mkdir -p "$(dirname "$out")"
wpr -start CPU -filemode
status=0
"$@" || status=$?
wpr -stop "$(cygpath -w "$out.etl")" >/dev/null
_NT_SYMBOL_PATH="$(cygpath -w "$symbols")" xperf -i "$(cygpath -w "$out.etl")" -symbols \
    -o "$(cygpath -w "$out.txt")" -a dumper >/dev/null
rm -f "$out.etl"
rm -rf "$out.etl.NGENPDB"
echo "profile: $out.txt (command exited $status)"
