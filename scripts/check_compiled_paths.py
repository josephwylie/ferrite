#!/usr/bin/env python3
"""Find each path of this checkout compiled into the code.

A new worktree starts with the main checkout's build (scripts/warm-worktree.sh),
so what is built must not hold the checkout it was built in: a test would read
the main checkout's fixtures and run its binaries. Such a path is one of
Cargo's, taken with `env!` or `option_env!`. Written instead:

- a test's fixture: a path from the crate's folder, where cargo and nextest
  run its tests (`std::path::absolute` where another process reads it)
- the binary a test runs: `std::env::var_os("CARGO_BIN_EXE_<name>")`
- a file the app itself needs: `include_bytes!` or `include_str!`

A build script asks for `CARGO_MANIFEST_DIR` as it runs, which is no breach.
Run locally with:

    python3 scripts/check_compiled_paths.py
"""

from pathlib import Path
import re
import subprocess
import sys
from typing import Iterator

ROOT = Path(__file__).resolve().parents[1]
COMPILED = re.compile(r'\b(?:option_)?env!\s*[(\[{]\s*(?:r#*)?"(CARGO_(?:MANIFEST_(?:DIR|PATH)|BIN_EXE_[^"]*|TARGET_TMPDIR))"')


def compiled(source: str) -> Iterator[tuple[int, str]]:
    """The line and the variable of each path `source` compiles in."""
    for found in COMPILED.finditer(source):
        yield source.count("\n", 0, found.start()) + 1, found[1]


def main() -> int:
    # The spikes build by themselves, never from the main checkout's build.
    listed = subprocess.run(["git", "ls-files", "-z", "*.rs", ":!spikes"], cwd=ROOT, check=True, stdout=subprocess.PIPE)
    found = [
        f"{file}:{line}: {variable}"
        for file in listed.stdout.decode().split("\0") if file
        for line, variable in compiled((ROOT / file).read_text(encoding="utf-8"))
    ]
    for path in found:
        print(f"{path} is compiled in, so a warm worktree would use the main checkout's (see {Path(__file__).name})")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
