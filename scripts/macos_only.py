"""The lines of a crate that a macOS build has and a Windows build leaves out.

ci_scope.py asks, to tell whether a PR needs the macOS job. It reads what a
`cfg` says, so macOS code in a new file needs no list. What it cannot see is
code that both platforms build and that behaves differently on each, a
module that `#[path]` names, and code whose `cfg` a macro adds.
"""

from functools import cache
from pathlib import PurePosixPath
import re
from typing import Callable

from check_tangle import code

# What each platform's `cfg` holds. A name in neither set, such as `test` or a
# feature, may hold or not on both.
MACOS = {"unix", "target_family_unix", "target_os_macos", "target_vendor_apple", "target_arch_aarch64"}
WINDOWS = {"windows", "target_family_windows", "target_os_windows", "target_vendor_pc", "target_env_msvc",
           "target_arch_x86_64"}

PLATFORM = re.compile(r"\b(?:unix|windows|target_\w+)\b")
# `target_os = "macos"` is read as the name `target_os_macos`, since `code`
# blanks strings.
TARGET = re.compile(r'\b(target_\w+)\s*=\s*"(\w+)"')
CFG = re.compile(r"#\s*(?P<inner>!?)\s*\[\s*cfg(?P<attr>_attr)?\s*\(|\bcfg\s*!\s*[({[]")
CHOICE = re.compile(r"\bcfg_(?:if|select)\s*!\s*[({[]")
BRACKETS = re.compile(r"[][{}();,]")
ATTRIBUTE = re.compile(r"\s*#\s*\[")
# A `<=` opens no generics, and neither `->` nor `=>` closes them.
ITEM_MARKS = re.compile(r"[][{}();,|]|<(?!=)|(?<![-=])>|\bwhere\b")
# How an item or a `let` starts. No item goes on with one of these after a `}`.
NEXT = re.compile(r"\s*(?:#|(?:let|use|static|const|type|pub|fn|impl|struct|enum|mod|trait|unsafe|async|extern|union)\b)")


def holds(predicate: str, platform: set[str], others: bool) -> bool | None:
    """Whether `predicate` holds on `platform` when every name that is not a
    platform's does (`others`) or does not. None when it is not understood."""
    def value(name: re.Match) -> str:
        return str(int(name[1] in platform if PLATFORM.fullmatch(name[1]) else others))

    def fold(group: re.Match) -> str:
        values = [each == "1" for each in re.findall("[01]", group[2])]
        return str(int({"all": all, "any": any, "not": lambda negated: not all(negated)}[group[1]](values)))

    text = re.sub(r"\b([A-Za-z_]\w*)\b(?!\s*\()(?:\s*=)?", value, predicate)
    folded = None
    while text != folded:
        folded, text = text, re.sub(r"\b(all|any|not)\s*\(([01,\s]*)\)", fold, text)
    return {"0": False, "1": True}.get(text.strip())


def differs(predicate: str, macos_only: bool) -> bool:
    """Whether `predicate` can hold on macOS and not on Windows, or, unless
    `macos_only`, the other way round. One not understood does."""
    for others in (True, False):
        macos, windows = holds(predicate, MACOS, others), holds(predicate, WINDOWS, others)
        if None in (macos, windows) or (macos and not windows if macos_only else macos != windows):
            return True
    return False


def end(text: str, start: int, stops: str = "") -> int:
    """Where the brackets around `start` close, or the first of `stops`
    outside any bracket after it."""
    depth = 0
    for mark in BRACKETS.finditer(text, start):
        at, char = mark.end(), mark.group()
        if char in "[{(":
            depth += 1
        elif char in "]})":
            depth -= 1
            if depth < 0:
                return at
        elif depth == 0 and char in stops:
            return at
    return len(text)


def item_end(text: str, start: int) -> int:
    """Where the item, field, argument, match arm or statement after an
    attribute has ended for certain, at the latest where the block around it
    does. A `}` may close a pattern, a generic argument or the first half of
    an `if`, so it ends an item only before what starts another. A comma ends
    none that may be inside `<A, B>`, `|a, b|` or a `where`."""
    while attribute := ATTRIBUTE.match(text, start):
        start = end(text, attribute.end())
    comma_ends, depth, generics = True, 0, 0
    for mark in ITEM_MARKS.finditer(text, start):
        at, char = mark.end(), mark.group()
        if char in "[{(":
            depth += 1
        elif char in "]})":
            depth -= 1
            if depth < 0 or depth == 0 and char == "}" and NEXT.match(text, at):
                return at
        elif depth:
            continue
        elif char == ";" or char == "," and comma_ends and not generics:
            return at
        elif char in ("|", "where"):
            comma_ends = False
        elif char == "<":
            generics += 1
        elif char == ">":
            generics = max(0, generics - 1)
    return len(text)


def block_start(text: str, at: int, brackets: str = "{}") -> int:
    """Where the innermost block around `at` opens, or `at` outside any."""
    depth = 0
    for index in range(at - 1, -1, -1):
        depth += {brackets[1]: 1, brackets[0]: -1}.get(text[index], 0)
        if depth < 0:
            return index + 1
    return at


def item_start(text: str, start: int) -> int:
    """Where the first attribute of the item starts that has one at `start`."""
    while (above := text[:start].rstrip()).endswith("]"):
        above = text[:block_start(text, len(above) - 1, "[]") - 1].rstrip()
        if not above.endswith("#"):
            break
        start = len(above) - 1
    return start


@cache
def rust_lines(source: str) -> set[int]:
    """The lines a Windows build leaves out of a Rust file, with each `cfg`
    that names a platform: to change one moves code between the builds. A
    block that asks `cfg!` which platform it is on counts whole, as does a
    `cfg_if!` or `cfg_select!` that names one."""
    text = code(TARGET.sub(r"\1_\2", source))
    found = set()
    for choice in CHOICE.finditer(text):
        stop = end(text, choice.end())
        if PLATFORM.search(text, choice.end(), stop):
            found.update(range(text.count("\n", 0, choice.start()) + 1, text.count("\n", 0, stop) + 2))
    for cfg in CFG.finditer(text):
        close = end(text, cfg.end())
        predicate = text[cfg.end():close - 1]
        if cfg["attr"]:
            predicate = text[cfg.end():end(text, cfg.end(), ",") - 1]
        if not PLATFORM.search(predicate):
            continue
        start, stop = cfg.start(), close
        attribute = cfg.group().startswith("#")
        if differs(predicate, macos_only=attribute and not cfg["attr"]):
            if cfg["inner"]:
                start, stop = 0, len(text)
            elif attribute:
                start = item_start(text, start)
                stop = item_end(text, end(text, close))
            else:
                start = block_start(text, cfg.start())
                stop = end(text, start, "" if start < cfg.start() else ";")
        found.update(range(text.count("\n", 0, start) + 1, text.count("\n", 0, stop) + 2))
    return found


def left_out(path: str, read: Callable[[str], str | None]) -> set[int]:
    """The lines of `path` that a Windows build leaves out: all of them when
    a module above it is left out. `read` gives a file's text, or None."""
    source = read(path)
    if source is None:
        return set()
    if module_left_out(path, read):
        return set(range(1, source.count("\n") + 2))
    return rust_lines(source)


def module_left_out(path: str, read: Callable[[str], str | None]) -> bool:
    file = PurePosixPath(path)
    name, folder = (file.parent.name, file.parent.parent) if file.name == "mod.rs" else (file.stem, file.parent)
    for parent in (folder / "mod.rs", folder / "lib.rs", folder / "main.rs", folder.parent / f"{folder.name}.rs"):
        source = read(str(parent)) if parent != file else None
        declared = source and re.search(rf"^[^/\n]*\bmod {re.escape(name)};", source, re.MULTILINE)
        if declared:
            line = source.count("\n", 0, declared.end()) + 1
            return line in rust_lines(source) or module_left_out(str(parent), read)
    return False
