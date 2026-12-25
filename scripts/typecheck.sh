#!/usr/bin/env bash
#
# typecheck.sh — the one typecheck, for a change here and for CI (ci.yml).
#
# The app is checked by itself, as it ships, and again with the
# visual-reference scenes and the perf harness. Those turn on `test-support`,
# so beside them the app compiles even where it calls something exported only
# for tests.
#
# --build builds the app instead of checking it: CI's later steps use the build.

set -euo pipefail
cd "$(dirname "$0")/.."

app=check
if [ "${1-}" = --build ]; then app=build; fi

set -x
cargo "$app" -p ferrite --locked
cargo check -p ferrite -p ferrite-bench --locked --features ferrite/visual-reference
