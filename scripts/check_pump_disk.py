#!/usr/bin/env python3
"""Keep the Server's pump able to see every wait for the disk (docs/adr/0009).

The pump serves every window, and a debug build panics where it waits for the
disk. It can tell only where the code says so. This finds each function of the
Engine and the Server that asks the disk something or starts a process, and
fails on one that does not say `pump::waits()` or `disk::asks()`. Run locally
with:

    python3 scripts/check_pump_disk.py
"""

from pathlib import Path
import re
import sys
from typing import Iterator, NamedTuple

from check_tangle import code

ROOT = Path(__file__).resolve().parents[1]
SOURCES = ["crates/ferrite-engine/src", "crates/ferrite-server/src",
           "crates/ferrite-core/src/git_read.rs", "crates/ferrite-core/src/git_read/files.rs",
           "crates/ferrite-core/src/repository.rs", "crates/ferrite-core/src/changes.rs",
           "crates/ferrite-core/src/file_operations.rs", "crates/ferrite-core/src/spawn.rs"]
# A bare call that waits for the disk, or for a process to start.
ASKS = re.compile(r"\bfs::(?!File\b|Metadata\b|Permissions\b)\w+\(|\bFile::(open|create|create_new)\("
                  r"|\bOpenOptions::new\(|\.(try_exists|exists|is_dir|is_file)\(\)"
                  r"|\.(symlink_)?metadata\(\)|(?<!\bdisk::)\bcanonicalize\(|\.(spawn|output)\(\)")
SAYS = re.compile(r"\bwaits\(\)|\basks\(\)")
ONLY_TESTS = re.compile(r"#\[cfg\((test|any\(test\b[^\]]*)\)\]")
TEST_MODULE = re.compile(ONLY_TESTS.pattern + r"\s*(?:pub(?:\([^)]*\))?\s+)?mod (\w+);")
FN = re.compile(r"\bfn (\w+)")


class Bare(NamedTuple):
    file: str
    line: int
    function: str
    body: int


def body(text: str, start: int) -> tuple[int, int] | None:
    """The braces of the item at `start`; none for one that ends in `;`."""
    depth = 0
    for mark in re.compile(r"[(\[{;)\]}]").finditer(text, start):
        if mark.group() == "{" and depth == 0:
            nested = 0
            for brace in re.compile(r"[{}]").finditer(text, mark.start()):
                nested += 1 if brace.group() == "{" else -1
                if nested == 0:
                    return mark.start(), brace.end()
        if mark.group() == ";" and depth == 0:
            return None
        depth += {"(": 1, "[": 1, ")": -1, "]": -1}.get(mark.group(), 0)
    return None


def bare(file: str, source: str) -> Iterator[Bare]:
    text = code(source)
    tests = [found for mark in ONLY_TESTS.finditer(text) if (found := body(text, mark.end()))]
    functions = [(mark[1], found) for mark in FN.finditer(text) if (found := body(text, mark.end()))]
    for call in ASKS.finditer(text):
        if any(start < call.start() < end for start, end in tests):
            continue
        around = [(name, start, end) for name, (start, end) in functions if start < call.start() < end]
        if not around or any(SAYS.search(text, start, end) for _, start, end in around):
            continue
        name, start, _ = around[-1]
        yield Bare(file, text.count("\n", 0, call.start()) + 1, name, start)


def test_modules(file: str, source: str) -> Iterator[str]:
    """The modules `file` has for tests alone, each a path without `.rs`."""
    path = Path(file)
    home = path.parent if path.name in ("lib.rs", "main.rs", "mod.rs") else path.with_suffix("")
    return ((home / mark[2]).as_posix() for mark in TEST_MODULE.finditer(code(source)))


def files(root: Path) -> Iterator[tuple[str, str]]:
    paths = [path for source in SOURCES for path in ([root / source] if source.endswith(".rs")
                                                     else sorted((root / source).rglob("*.rs")))]
    read = {path.relative_to(root).as_posix(): path.read_text(encoding="utf-8") for path in paths}
    tests = {module for name, source in read.items() for module in test_modules(name, source)}
    for name, source in read.items():
        path = Path(name).with_suffix("")
        if not any(module.as_posix() in tests for module in (path, *path.parents)):
            yield name, source


def main() -> int:
    found = [call for name, source in files(ROOT) for call in bare(name, source)]
    for call in found:
        print(f"{call.file}:{call.line}: {call.function} waits for the disk and does not say so.")
    if found:
        print("Say `pump::waits()` there, or `disk::asks()` for a question about a path, and ask it "
              "where the pump does not wait (docs/adr/0009, \"The rule is checked\").")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
