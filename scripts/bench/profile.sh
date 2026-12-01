#!/usr/bin/env bash
# Needs an elevated shell: WPR's CPU profile samples the kernel through ETW.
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
