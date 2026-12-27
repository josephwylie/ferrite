#!/usr/bin/env bash
#
# typecheck.sh — the one typecheck, for a change here and for CI (ci.yml).
#
# The app is checked by itself, as it ships, and again with the
# visual-reference scenes and the perf harness. Those turn on `test-support`,
# so beside them the app compiles even where it calls something exported only
# for tests.
#
# On Windows every crate and its tests are then checked for macOS and for
# Linux, so code only those compile fails here and not in CI, which compiles
# nothing for Linux. No C compiler for them is needed: a check reads no
# compiled C, so scripts/cross/stub.rs stands in for one. The two are checked
# apart, since cargo gives crates checked for both the features of both.
# --no-cross leaves the two out, for a rerun that needs only this system.
#
# --build builds the app instead of checking it, and checks this system alone:
# CI's later steps use the build.

set -euo pipefail
cd "$(dirname "$0")/.."

app=check
cross=yes
case "${1-}" in
  --build) app=build cross=no ;;
  --no-cross) cross=no ;;
esac

# Every setting here is for this one cargo command, and the stub is on no
# other's PATH. It is named and not given by its path: crates with C code are
# rebuilt when CC changes, and the path differs in each worktree.
check_for() {
  local system=$1 triple=$2 stub=ferrite-cross-stub
  if [ ! -d "$(rustc --print target-libdir --target "$triple")" ]; then
    echo "typecheck: not checked for $system; to add it: rustup target add $triple" >&2
    return
  fi
  mkdir -p target/cross
  rustc --edition 2021 -o "target/cross/$stub.exe" scripts/cross/stub.rs
  echo "typecheck: for $system" >&2
  local of=${triple//-/_}
  # Without RUST_FONTCONFIG_DLOPEN, fontconfig's build script wants the library.
  env PATH="$PWD/target/cross:$PATH" RUSTC_WRAPPER="$stub" RUST_FONTCONFIG_DLOPEN=1 \
    "CC_$of=$stub" "CXX_$of=$stub" "AR_$of=$stub" "RANLIB_$of=$stub" \
    "CMAKE_$of=$stub" "PKG_CONFIG_$of=$stub" \
    cargo check --tests --locked --target "$triple"
}

(
  set -x
  cargo "$app" -p ferrite --locked
  cargo check -p ferrite -p ferrite-bench --locked --features ferrite/visual-reference
)

case "$cross $(uname -s)" in
  "yes MINGW"* | "yes MSYS"*)
    check_for macOS aarch64-apple-darwin
    check_for Linux x86_64-unknown-linux-gnu
    ;;
  *) echo "typecheck: this system only; macOS and Linux are checked too on Windows, without --build or --no-cross" >&2 ;;
esac
