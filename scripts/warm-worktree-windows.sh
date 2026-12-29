#!/usr/bin/env bash
#
# warm-worktree-windows.sh — scripts/warm-worktree.sh for Windows: give a git
# worktree the main checkout's build, so its next `cargo` run compiles only
# what its branch changes. Runs in Git for Windows' bash.
#
# What it does, and why, is as in scripts/warm-worktree.sh. Four things
# differ. Windows has no APFS clone, so robocopy copies the build: every byte
# on NTFS (about a minute, and the copy's full size on disk), a clone on a
# ReFS Dev Drive. File times are stamped in one Python process, since a `cmp`
# and a `touch` for each file take minutes here. And `target/release` comes
# along with `target/debug` when the main checkout has one, since
# scripts/bench builds release and a cold one is several GB a worktree. So
# does what scripts/typecheck.sh keeps for macOS and Linux, which it checks
# only here. And rustc's `incremental` state is not copied (see the copy).
#
# A worktree is only as warm as the main checkout: scripts/refresh-main.py
# builds there when `main` moves. Build there what a release worktree needs.
#
# Nothing reclaims a worktree's build on Windows yet
# (scripts/reclaim-worktree-builds.py needs fcntl and lsof): remove a
# worktree once its work is done.

set -euo pipefail

case "$(uname -s)" in MINGW* | MSYS*) ;; *) exit 0 ;; esac
command -v cargo >/dev/null || exit 0

HERE="$(git rev-parse --show-toplevel)"
MAIN="$(git worktree list --porcelain | sed -n '1s/^worktree //p')"
[ "$HERE" != "$MAIN" ] || exit 0

# The copy is only reusable by the compiler that built it.
if command -v rustup >/dev/null; then
  toolchain="$(cd "$MAIN" && rustup show active-toolchain | cut -d' ' -f1)"
  rustup override set "$toolchain" --path "$HERE" >/dev/null
fi

# A worktree on another volume than the main checkout (a tool that keeps its
# worktrees elsewhere) would get every byte of the build on that volume: a
# clone needs both ends on one ReFS volume. So its `target` becomes a
# junction to a directory beside the main checkout's worktrees, and the copy
# below is a clone again. Remove that directory with the worktree. Volumes
# are asked of Windows: a Dev Drive mounted in a folder has no drive letter.
volume() {
  powershell.exe -NoProfile -Command \
    "(Get-Volume -FilePath '$(cygpath -w "$1")').UniqueId" 2>/dev/null | tr -d '\r'
}
if [ ! -e "$HERE/target" ] && [ "$(volume "$HERE")" != "$(volume "$MAIN")" ]; then
  held="$(dirname "$MAIN")/.worktrees/$(basename "$MAIN")/_targets/$(basename "$HERE")"
  mkdir -p "$held"
  MSYS_NO_PATHCONV=1 cmd.exe /c mklink /J \
    "$(cygpath -w "$HERE/target")" "$(cygpath -w "$held")" >/dev/null
fi

# Cargo writes `C:\\Users\\...`, read here as `C:/Users/...`.
build_dir() {
  (cd "$1" && cargo metadata --no-deps --format-version 1 2>/dev/null) |
    sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p' | sed 's|\\\\|/|g'
}
FROM="$(build_dir "$MAIN")"
TO="$(build_dir "$HERE")"
[ "$FROM" != "$TO" ] || exit 0
profiles=()
for profile in debug release aarch64-apple-darwin x86_64-unknown-linux-gnu; do
  if [ -d "$FROM/$profile" ] && [ ! -e "$TO/$profile" ]; then
    profiles+=("$profile")
  fi
done
if [ ${#profiles[@]} -eq 0 ]; then
  [ -e "$TO/debug" ] ||
    echo "warm-worktree: $MAIN has no build to give, so the first build here starts cold; run scripts/warm-main.sh there" >&2
  exit 0
fi

# Copied beside its place and moved in, so a copy cut short is never taken
# for a build directory. A build running in the main checkout holds files
# open and removes others mid-copy: robocopy tries such a file once more and
# leaves it out (exit code 8). A unit built there since the copy began may be
# half old and half new here, so it is dropped, and cargo builds it again.
# Only a code of 16 or more is a copy that failed. Its summary gives the bytes it
# copied: a main checkout that has built next to nothing (cargo makes
# `debug/` for a build script alone) copies fine and warms nothing, so the
# size is said, and a small one is called cold.
# `incremental` stays behind: rustc ignores that state in a folder other than
# the one it was written in, and it is over half of the build's files.
mkdir -p "$TO"
total=0
said=""
began="$(date +%s)"
for profile in "${profiles[@]}"; do
  rm -rf "$TO/$profile.warming"
  summary="$(MSYS_NO_PATHCONV=1 robocopy "$(cygpath -w "$FROM/$profile")" "$(cygpath -w "$TO/$profile.warming")" \
    /E /XD incremental /COPY:DAT /DCOPY:T /MT:32 /R:1 /W:1 /NFL /NDL /NJH /NP /BYTES)" || [ $? -lt 16 ]
  mv "$TO/$profile.warming" "$TO/$profile"
  touch "$TO/$profile/.warmed"
  bytes="$(printf '%s\n' "$summary" | tr -d '\r' | awk '$1 == "Bytes" && $2 == ":" { print $3 }')"
  total=$((total + ${bytes:-0}))
  said="$said${said:+, }$profile $(awk -v b="${bytes:-0}" 'BEGIN { printf "%.1f GB", b / 2^30 }')"
done
# After the copy: a build that ran in the main checkout meanwhile is newer than
# a file stamped before it, and cargo would take it as built from that file.
cd "$HERE"
python3 - "$MAIN" "$FROM" "$TO" "$began" <<'STAMP'
import filecmp, os, shutil, subprocess, sys
from pathlib import Path, PurePath

main, source, copy, began = sys.argv[1:]

# Cargo writes in a unit's fingerprint as it starts to build it and as it ends.
def built_since(unit):
    try:
        return any(stamp.stat().st_mtime >= int(began) for stamp in unit.glob("fingerprint/*"))
    except FileNotFoundError:
        return True

# A build for this machine is at <profile>/build, one for another at <target>/<profile>/build.
for units in ("*/build/*/*", "*/*/build/*/*"):
    for unit in Path(source).glob(units):
        if built_since(unit):
            shutil.rmtree(os.path.join(copy, unit.relative_to(source)), ignore_errors=True)

def listed(*git):
    out = subprocess.run(["git", *git], capture_output=True).stdout
    return [path for path in out.decode().split("\0") if path]

tracked = listed("ls-files", "-z")
for file in tracked:
    theirs = os.path.join(main, file)
    if os.path.isfile(theirs) and os.path.isfile(file) and filecmp.cmp(theirs, file, shallow=False):
        stat = os.stat(theirs)
        os.utime(file, ns=(stat.st_atime_ns, stat.st_mtime_ns))
    elif os.path.isfile(file):
        os.utime(file)
for folder in {str(folder) for file in tracked for folder in PurePath(file).parents}:
    theirs = os.path.join(main, folder)
    if os.path.isdir(theirs) and sorted(os.listdir(theirs)) == sorted(os.listdir(folder)):
        stat = os.stat(theirs)
        os.utime(folder, ns=(stat.st_atime_ns, stat.st_mtime_ns))
    else:
        os.utime(folder)
untracked = listed("ls-files", "-z", "--others", "--exclude-standard")
for file in untracked + listed("grep", "-lzE", r'env!\("CARGO_(MANIFEST_DIR|BIN_EXE_)', "--", "*.rs"):
    os.utime(file)
STAMP
# Git still holds the times from before: a checkout would write each stamped file anew.
git update-index -q --refresh

echo "warm-worktree: $said copied from $MAIN" >&2
if [ "$total" -lt $((1 << 30)) ]; then
  echo "warm-worktree: that is next to nothing, so the first build here starts cold; run scripts/warm-main.sh in $MAIN" >&2
fi
