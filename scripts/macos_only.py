"""The lines of a crate that a macOS build has and a PR's other builds leave out.

ci_scope.py asks, to tell whether a PR needs the macOS job. It reads what a
`cfg` says, so macOS code in a new file needs no list. What it cannot see is
code that two platforms build and that behaves differently on each, a module
that `#[path]` names, and code whose `cfg` a macro adds.
"""

from functools import cache
from itertools import product
from pathlib import PurePosixPath
import re
from typing import Callable

from check_tangle import code

# What each CI runner's `cfg` holds, of the names FACT matches: they have no
# other. Any other `target_*` is not understood. The rest, such as `test` or a
# feature, may hold or not on each.
MACOS = frozenset({"unix", "target_family_unix", "target_os_macos", "target_vendor_apple", "target_arch_aarch64",
                   "target_pointer_width_64", "target_endian_little"})
WINDOWS = frozenset({"windows", "target_family_windows", "target_os_windows", "target_vendor_pc", "target_env_msvc",
                     "target_arch_x86_64", "target_pointer_width_64", "target_endian_little"})
LINUX = frozenset({"unix", "target_family_unix", "target_os_linux", "target_vendor_unknown", "target_env_gnu",
                   "target_arch_x86_64", "target_pointer_width_64", "target_endian_little"})
FACT = re.compile(r"unix|windows|target_(?:family|os|vendor|env|arch|pointer_width|endian)_\w+")

PLATFORM = re.compile(r"\b(?:unix|windows|target_\w+)\b")
NAME = re.compile(r"\b([A-Za-z_]\w*)\b(?!\s*\()(?:\s*=)?")
# `target_os = "macos"` is read as the name `target_os_macos`, since `code`
# blanks strings.
TARGET = re.compile(r'\b(target_\w+)\s*=\s*"(\w+)"')
CFG = re.compile(r"#\s*(?P<inner>!?)\s*\[\s*cfg(?P<attr>_attr)?\s*\(|\bcfg\s*!\s*[({[]")
NESTED = re.compile(r"\bcfg(?:_attr)?\s*\(")
CHOICE = re.compile(r"\bcfg_(?:if|select)\s*!\s*[({[]")
BRACKETS = re.compile(r"[][{}();,]")
ATTRIBUTE = re.compile(r"\s*#\s*\[")
# A `<=` opens no generics, and neither `->` nor `=>` closes them.
ITEM_MARKS = re.compile(r"[][{}();,|]|<(?!=)|(?<![-=])>|\bwhere\b")
# How an item or a `let` starts. No item goes on with one of these after a `}`.
NEXT = re.compile(r"\s*(?:#|(?:let|use|static|const|type|pub|fn|impl|struct|enum|mod|trait|unsafe|async|extern|union)\b)")


def holds(predicate: str, platform: frozenset[str], others: tuple[bool, ...]) -> bool | None:
    """Whether `predicate` holds on `platform` when each name in it that is
    not a platform's does as `others` says, in order. None when it is not
    understood."""
    free = iter(others)

    def value(name: re.Match) -> str:
        if FACT.fullmatch(name[1]):
            return str(int(name[1] in platform))
        return name[1] if PLATFORM.fullmatch(name[1]) else str(int(next(free)))

    def fold(group: re.Match) -> str:
        values = [each == "1" for each in re.findall("[01]", group[2])]
        return str(int({"all": all, "any": any, "not": lambda negated: not all(negated)}[group[1]](values)))

    text = NAME.sub(value, predicate)
    folded = None
    while text != folded:
        folded, text = text, re.sub(r"\b(all|any|not)\s*\(([01,\s]*)\)", fold, text)
    return {"0": False, "1": True}.get(text.strip())


@cache
def differs(predicate: str, platform: frozenset[str], macos_only: bool) -> bool:
    """Whether `predicate` can hold on macOS and not on `platform`, or, unless
    `macos_only`, the other way round. One not understood does."""
    # Each mention varies alone: two features read the same here, since `code` blanks strings.
    free = sum(not PLATFORM.fullmatch(name[1]) for name in NAME.finditer(predicate))
    for others in product((True, False), repeat=free):
        macos, other = holds(predicate, MACOS, others), holds(predicate, platform, others)
        if None in (macos, other) or (macos and not other if macos_only else macos != other):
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
def rust_lines(source: str, platform: frozenset[str]) -> set[int]:
    """The lines a build for `platform` leaves out of a Rust file and macOS's
    has, with each `cfg` that names a platform: to change one moves code
    between the builds. A block that asks `cfg!` which platform it is on
    counts whole, as does a `cfg_if!` or `cfg_select!` that names one."""
    text = code(TARGET.sub(r"\1_\2", source))
    found = set()
    for choice in CHOICE.finditer(text):
        stop = end(text, choice.end())
        if PLATFORM.search(text, choice.end(), stop):
            found.update(range(text.count("\n", 0, choice.start()) + 1, text.count("\n", 0, stop) + 2))
    for cfg in CFG.finditer(text):
        close = end(text, cfg.end())
        predicate = text[cfg.end():close - 1]
        # With another `cfg` in it, the whole is not understood.
        if cfg["attr"] and not NESTED.search(predicate):
            predicate = text[cfg.end():end(text, cfg.end(), ",") - 1]
        if not PLATFORM.search(predicate):
            continue
        start, stop = cfg.start(), close
        attribute = cfg.group().startswith("#")
        # Where Linux reads a gate as macOS does, a change to it moves the same
        # code on both. On Windows the code that uses it may be missing.
        if platform == LINUX and not differs(predicate, platform, macos_only=False):
            continue
        if differs(predicate, platform, macos_only=attribute and not cfg["attr"]):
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


def left_out(path: str, read: Callable[[str], str | None], linux: bool = False) -> set[int]:
    """The lines of `path` that a PR's Windows build leaves out, and its Linux
    build too where it has one (`linux`). Each build is asked about the whole
    file, so code that one gate keeps from Windows and another from Linux is
    left out of both. `read` gives a file's text, or None."""
    source = read(path)
    if source is None:
        return set()
    return set.intersection(*(
        set(range(1, source.count("\n") + 2)) if module_left_out(path, read, platform) else rust_lines(source, platform)
        for platform in ((WINDOWS, LINUX) if linux else (WINDOWS,))))


def module_left_out(path: str, read: Callable[[str], str | None], platform: frozenset[str]) -> bool:
    """Whether a build for `platform` leaves out a module above `path`."""
    file = PurePosixPath(path)
    name, folder = (file.parent.name, file.parent.parent) if file.name == "mod.rs" else (file.stem, file.parent)
    for parent in (folder / "mod.rs", folder / "lib.rs", folder / "main.rs", folder.parent / f"{folder.name}.rs"):
        source = read(str(parent)) if parent != file else None
        declared = source and re.search(rf"^[^/\n]*\bmod {re.escape(name)};", source, re.MULTILINE)
        if declared:
            line = source.count("\n", 0, declared.end()) + 1
            return line in rust_lines(source, platform) or module_left_out(str(parent), read, platform)
    return False
