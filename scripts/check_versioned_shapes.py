#!/usr/bin/env python3
"""Hold each version number to the shape it stands for.

What Ferrite writes for another build of itself to read (a Thread's log, the
hand-off of a restart, a file in the Store) carries a number that says how it
is written. This reads each such shape off its Rust types, as deep as they
go, and compares it with the one recorded for its number in
scripts/versioned-shapes/. Nobody has to remember the number: a shape that
changes and is not recorded again fails, and so does a version that `SHAPES`
does not name. Run locally with:

    python3 scripts/check_versioned_shapes.py

It says whether the number must be raised. Once it is, add --write to record
the shape it now stands for. That says what an older build's document lacks.

A number also stands for what a value means, and for what a `with` module
writes. A change to either alone is not seen here. A test pins what a place in
a log counts from (`a_place_counts_as_the_versions_that_name_it_say`,
ferrite-engine).
"""

import argparse
from functools import cached_property
import hashlib
from pathlib import Path
import re
import sys
from typing import Iterator, NamedTuple, TextIO

from check_pump_disk import ONLY_TESTS, body, test_modules
from check_tangle import NOT_CODE, block_end, code

ROOT = Path(__file__).resolve().parents[1]
RECORDS = "scripts/versioned-shapes"
WRITE = "python3 scripts/check_versioned_shapes.py --write"


class Shape(NamedTuple):
    file: str
    # The constant that holds the number, and the field of it that does.
    constant: str
    # `file.rs:Type`, or `Type` in `file`. Each is written whole: a root of
    # its own is one that another holds only as a `serde_json::Value`.
    roots: tuple[str, ...]
    field: str = ""
    # Its two ends speak one shape or none, so any change raises the number.
    # Of the rest, a field that may be absent is added under the same one: an
    # older build reads past it, and would refuse the whole were it raised.
    exact: bool = False


CORE, ENGINE, SERVER = (f"crates/ferrite-{crate}/src" for crate in ("core", "engine", "server"))
COCKPIT = "crates/ferrite-cockpit/src/cockpit"
SHAPES = {
    "log": Shape(f"{CORE}/thread_log.rs", "SCHEMA_VERSION", ("Header", "Record")),
    "history": Shape(f"{CORE}/protocol/pages.rs", "OURS",
                     ("HistoryShape", "WireOpening", "WireHeard", f"{CORE}/thread_log/page.rs:Question",
                      f"{CORE}/thread_log/page.rs:Answer"), field="pages", exact=True),
    "handoff": Shape(f"{SERVER}/handoff.rs", "VERSION",
                     ("Handoff", f"{SERVER}/subagents.rs:SubagentRuntime", f"{ENGINE}/engine/handoff.rs:Carried",
                      f"{ENGINE}/engine/subagents.rs:ManagedSubagent", f"{ENGINE}/providers/claude.rs:Carried",
                      f"{ENGINE}/providers/codex.rs:Carried", f"{ENGINE}/providers/acp/mod.rs:Carried",
                      f"{ENGINE}/providers/antigravity/subagents.rs:BrainScanner")),
    "projects": Shape(f"{CORE}/project.rs", "SCHEMA_VERSION", ("PersistedRegistry",)),
    "drafts": Shape(f"{CORE}/drafts.rs", "VERSION", ("Stored",)),
    "cited-sources": Shape(f"{CORE}/cited_sources.rs", "VERSION", ("Stored",)),
    "factory": Shape(f"{ENGINE}/factory.rs", "SCHEMA_VERSION", ("State", f"{ENGINE}/factory/store.rs:Archived")),
    "limits": Shape(f"{ENGINE}/providers/limits.rs", "SCHEMA", ("File",)),
    "usage-ledger": Shape(f"{ENGINE}/usage_history/ledger.rs", "SCHEMA", ("Entry",)),
    "model-catalogs": Shape(f"{ENGINE}/providers/model_cache.rs", "SCHEMA", ("Snapshot",)),
    "browser-tabs": Shape(f"{CORE}/browser.rs", "VERSION", ("Saved",)),
    "panel": Shape(f"{COCKPIT}/surfaces.rs", "SCHEMA_VERSION", ("Persisted",)),
    "recent-pages": Shape(f"{COCKPIT}/browser/recent.rs", "VERSION", ("Stored",)),
    "files": Shape("crates/ferrite-tools/src/files/working_set.rs", "SCHEMA_VERSION", ("Persisted",)),
}
# Version constants another check holds.
HELD_ELSEWHERE = {
    # Every message has a frozen fixture (`protocol/tests.rs`).
    f"{CORE}/protocol.rs": "GENERATION",
}
# Types that carry a version of their own, so a shape that holds one ends there.
ENDS = {
    f"{CORE}/thread_log.rs:Record": "the log's",
    f"{CORE}/protocol.rs:ServerMessage": "the protocol's",
    f"{CORE}/protocol/inputs.rs:WireInput": "the protocol's",
}

VERSION = re.compile(r"\bconst (\w*(?:VERSION|SCHEMA|GENERATION)\w*): u\d+ = \d+;")
LITERAL = re.compile(r"\b(?:version|schema): \d+\b")
TOKEN = re.compile(r"""b?r(\#*)".*?"\1|b?"(?:\\.|[^"\\])*"|b?'(?:\\.|[^\\'])'|'\w+|\w+|::|->|\S""", re.DOTALL)
OPEN, CLOSE = "([{<", ")]}>"
DEFAULTED = re.compile(r"#\[serde\([^\]]*\bdefault\b|: Option<(?!.*\bwith=)")
Names = tuple[str, ...]


def uncommented(text: str) -> str:
    """Rust source with each comment blanked, keeping its literals."""
    kept, at = [], 0
    while match := NOT_CODE.search(text, at):
        comment = match.group().startswith("/")
        end = block_end(text, match.start()) if match.group() == "/*" else match.end()
        kept += [text[at:match.start()], " " if comment else match.group()]
        at = end
    return "".join(kept) + text[at:]


def tokens_of(text: str) -> list[str]:
    return [token.group() for token in TOKEN.finditer(text)]


def closes(tokens: list[str], start: int) -> int:
    """Where the bracket at `start` closes."""
    opens = tokens[start]
    ends = CLOSE[OPEN.index(opens)]
    depth = 0
    for at in range(start, len(tokens)):
        depth += (tokens[at] == opens) - (tokens[at] == ends)
        if depth == 0:
            return at
    raise ValueError(f"unclosed {opens}")


def parts(tokens: list[str]) -> Iterator[list[str]]:
    """What stands between the commas of `tokens`, brackets kept whole."""
    part, depth = [], 0
    for token in tokens:
        depth += (token in OPEN) - (token in CLOSE)
        if token == "," and depth == 0:
            yield part
            part = []
        else:
            part.append(token)
    if part:
        yield part


def attributes(tokens: list[str]) -> tuple[list[str], list[str]]:
    """What of `tokens`' attributes says how it is written, and the rest of
    `tokens` with no attribute and no visibility."""
    said, at = [], 0
    while tokens[at:at + 1] == ["#"]:
        end = closes(tokens, at + 1)
        if tokens[at + 2] in ("serde", "cfg"):
            said.append(joined(tokens[at:end + 1]))
        at = end + 1
    if tokens[at:at + 1] == ["pub"]:
        at = closes(tokens, at + 1) + 1 if tokens[at + 1:at + 2] == ["("] else at + 1
    return said, tokens[at:]


def joined(tokens: list[str]) -> str:
    return re.sub(r"(?<=[,:])(?=\w)", " ", re.sub(r"(?<!\w) | (?!\w)", "", " ".join(tokens))).replace(":: ", "::")


class Item(NamedTuple):
    kind: str
    said: list[str]
    # Its generics, and then its body or what it is another name of.
    tokens: list[str]


class Module:
    """One source file: its types, and what each name in it stands for."""

    def __init__(self, text: str):
        self.tokens = tokens_of(uncommented(text))

    @cached_property
    def items(self) -> dict[str, Item]:
        found: dict[str, Item] = {}
        start = 0
        for at, token in enumerate(self.tokens):
            if token in ("struct", "enum", "type") and re.match(r"[A-Z]", self.tokens[at + 1]):
                end = next(end for end in range(at, len(self.tokens)) if self.tokens[end] in (";", "{"))
                if self.tokens[end] == "{":
                    end = closes(self.tokens, end)
                said, _ = attributes(self.tokens[start:at])
                found.setdefault(self.tokens[at + 1], Item(token, said, self.tokens[at + 2:end + 1]))
            # An item's attributes follow the end of the one before it.
            if token in (";", "}", "{"):
                start = at + 1
        return found

    @cached_property
    def uses(self) -> tuple[dict[str, Names], list[Names]]:
        named: dict[str, Names] = {}
        globs: list[Names] = []

        def take(tokens: list[str], before: Names) -> None:
            for part in parts(tokens):
                names = [token for token in part if token != "::"]
                if "{" in names:
                    at = part.index("{")
                    take(part[at + 1:closes(part, at)], before + tuple(names[:names.index("{")]))
                elif names[-1] == "*":
                    globs.append(before + tuple(names[:-1]))
                elif "as" in names:
                    named[names[-1]] = before + tuple(names[:-2])
                elif names[-1] == "self":
                    named[before[-1]] = before
                else:
                    named[names[-1]] = before + tuple(names)

        for at, token in enumerate(self.tokens):
            if token == "use":
                take(self.tokens[at + 1:self.tokens.index(";", at)], ())
        return named, globs

    def written_by_hand(self, name: str) -> Iterator[list[str]]:
        """Each `impl` that writes or reads `name` in place of a derive."""
        for at, token in enumerate(self.tokens):
            if token != "impl":
                continue
            body = self.tokens.index("{", at)
            head = self.tokens[at:body]
            if {"Serialize", "Deserialize"} & set(head) and "for" in head and name in head[head.index("for"):]:
                yield self.tokens[at:closes(self.tokens, body) + 1]


class Found(NamedTuple):
    module: Names
    name: str


class Sources:
    def __init__(self, root: Path):
        self.root = root
        self.files: dict[Names, Path] = {}
        for path in sorted((root / "crates").glob("*/src/**/*.rs")):
            crate, _, *within = path.relative_to(root / "crates").with_suffix("").parts
            if within[-1] in ("mod", "lib", "main"):
                within.pop()
            self.files.setdefault((crate, *within), path)
        self.modules: dict[Names, Module] = {}

    def module(self, path: Names) -> Module:
        if path not in self.modules:
            self.modules[path] = Module(self.files[path].read_text(encoding="utf-8"))
        return self.modules[path]

    def at(self, file: str) -> Names:
        return next(module for module, path in self.files.items() if path == self.root / file)

    def named(self, root: str, file: str) -> Found:
        file, _, name = root.rpartition(":") if ":" in root else (file, "", root)
        found = Found(self.at(file), name)
        if name not in self.module(found.module).items:
            raise LookupError(f"{file} has no {name}: name in SHAPES what is written now")
        return found

    @cached_property
    def names(self) -> set[str]:
        """Every type here, by name alone."""
        return {name for path in self.files.values()
                for name in re.findall(r"\b(?:struct|enum) ([A-Z]\w*)", path.read_text(encoding="utf-8"))}

    def find(self, module: Names, path: Names, seen: frozenset = frozenset()) -> Found | None:
        """The type `path` names in `module`. `None`: none of Ferrite's."""
        if (module, path) in seen:
            return None
        seen |= {(module, path)}
        first, *rest = path
        if first in ("crate", "self"):
            return self.find(module[:1] if first == "crate" else module, tuple(rest), seen)
        if first == "super":
            return self.find(module[:-1], tuple(rest), seen)
        if (crate := first.replace("_", "-"),) in self.files and rest:
            return self.find((crate,), tuple(rest), seen)
        here = self.module(module)
        if not rest and first in here.items:
            return Found(module, first)
        if rest and (*module, first) in self.files:
            return self.find((*module, first), tuple(rest), seen)
        named, globs = here.uses
        # An enum's variant is written after the enum's own name.
        if rest and first in here.items:
            return Found(module, first)
        if first in named:
            return self.find(module, (*named[first], *rest), seen)
        # A glob's own path is never found through another.
        if any(path[:len(glob)] == glob for glob in globs):
            return None
        return next(filter(None, (self.find(module, (*glob, *path), seen) for glob in globs)), None)


class Reading:
    """One shape, read off the sources from its roots down."""

    def __init__(self, sources: Sources, shape: Shape):
        self.sources = sources
        # What is said of each: what of it, and what that is.
        self.types: dict[Found, list[tuple[str, str]]] = {}
        self.roots = [sources.named(root, shape.file) for root in shape.roots]
        for root in self.roots:
            self.take(root)

    def take(self, found: Found) -> None:
        if found in self.types:
            return
        module = self.sources.module(found.module)
        item = module.items[found.name]
        taken = self.types[found] = []
        file = self.sources.files[found.module].relative_to(self.sources.root).as_posix()
        whose = ENDS.get(f"{file}:{found.name}")
        if whose and found not in self.roots:
            taken.append(("", f" is held to {whose} version"))
            return
        tokens, generics = item.tokens, set()
        if tokens[0] == "<":
            end = closes(tokens, 0)
            generics = {part[0] for part in parts(tokens[1:end])}
            tokens = tokens[end + 1:]
        said = " ".join(item.said)
        taken.append(("", f" {said}"))
        for body in module.written_by_hand(found.name):
            head = "Deserialize" if "Deserialize" in body[:body.index("{")] else "Serialize"
            taken.append((f" impl {head}:", " " + hashlib.sha256(" ".join(body).encode()).hexdigest()[:12]))
        self.follow(found, said, generics)
        if item.kind == "type":
            taken.append((" =", " " + self.typed(found, tokens[1:-1], generics)))
        elif tokens[0] == "(":
            held = [attributes(part) for part in parts(tokens[1:closes(tokens, 0)])]
            types = ", ".join(" ".join([self.typed(found, rest, generics), *said]) for said, rest in held)
            taken.append((" holds", f" ({types})"))
        elif tokens[0] == "{":
            taken.extend(self.body(found, item.kind, tokens[1:-1], generics))

    def body(self, found: Found, kind: str, tokens: list[str], generics: set[str]) -> Iterator[tuple[str, str]]:
        for part in parts(tokens):
            said, rest = attributes(part)
            said = " ".join(said)
            if re.search(r"serde\(skip\)|cfg\(test\)", said):
                continue
            self.follow(found, said, generics)
            if kind == "struct":
                yield f".{rest[0]}", f": {self.typed(found, rest[2:], generics)} {said}"
            elif rest[1:2] == ["{"]:
                yield f"::{rest[0]}", f" {said}"
                for field, what in self.body(found, "struct", rest[2:-1], generics):
                    yield f"::{rest[0]}{field}", what
            else:
                yield f"::{rest[0]}", f" {self.typed(found, rest[1:], generics)} {said}"

    def follow(self, found: Found, said: str, generics: set[str]) -> None:
        """The types that an attribute says stand in for this one."""
        for path in re.findall(r'\b(?:from|into|try_from)="([^"]+)"', said):
            self.typed(found, tokens_of(path), generics)

    def typed(self, found: Found, tokens: list[str], generics: set[str]) -> str:
        """`tokens` with each type by its own name, every one of Ferrite's taken."""
        kept: list[str] = []
        at = 0
        while at < len(tokens):
            if not re.match(r"[A-Za-z_]\w*$", tokens[at]) or tokens[at] in ("dyn", "static"):
                kept.append(tokens[at])
                at += 1
                continue
            path = [tokens[at]]
            while tokens[at + 1:at + 2] == ["::"]:
                path.append(tokens[at + 2])
                at += 2
            at += 1
            kept.append(path[-1])
            if path[0] in generics or path[0] == "Self":
                continue
            target = self.sources.find(found.module, tuple(path))
            if target:
                self.take(target)
            elif path[-1] in self.sources.names and not self.is_elsewhere(found.module, path[0]):
                raise LookupError(f"{'::'.join(found.module)}::{found.name} holds a {'::'.join(path)}, "
                                  "and this script cannot tell which: import it by name there")
        return joined(kept)

    def is_elsewhere(self, module: Names, name: str) -> bool:
        """Whether `name` is another crate's, by what `module` imports."""
        root = self.sources.module(module).uses[0].get(name, (name,))[0]
        ours = root in ("crate", "self", "super", name) or {(root.replace("_", "-"),), (*module, root)} & set(self.sources.files)
        return root in ("std", "core") or not ours

    def lines(self) -> list[str]:
        """One for each thing its writer and its reader must agree on."""
        shared = [found.name for found in self.types]
        listed = []
        for found, kept in self.types.items():
            name = found.name if shared.count(found.name) == 1 else "::".join((*found.module[1:], found.name))
            listed += [re.sub(" +", " ", f"{name}{key}{what}").rstrip() for key, what in kept]
        return sorted(listed)


class Record(NamedTuple):
    """A shape as recorded. The number stands on one line with a digest of the
    shape, so two changes that raise it to the same one conflict."""

    number: int
    digest: str
    lines: list[str]

    @classmethod
    def of(cls, number: int, lines: list[str]) -> "Record":
        return cls(number, hashlib.sha256("\n".join(lines).encode()).hexdigest()[:12], lines)

    @classmethod
    def read(cls, text: str) -> "Record":
        first, _, *lines = text.splitlines()
        found = re.match(r"version (\d+), shape (\w+)", first)
        return cls(int(found[1]), found[2], lines)

    def text(self) -> str:
        return "\n".join([f"version {self.number}, shape {self.digest}", "", *self.lines, ""])


def number(sources: Sources, shape: Shape) -> int:
    text = uncommented((sources.root / shape.file).read_text(encoding="utf-8"))
    value = re.search(rf"\bconst {shape.constant}\b[^=]*=([^;]+);", text)
    digits = value and re.search(rf"\b{shape.field}: (\d+)" if shape.field else r"^\s*(\d+)$", value[1])
    if not digits:
        raise LookupError(f"{shape.file} has no {shape.constant} with a number")
    return int(digits[1])


def subject(line: str) -> str:
    """The type, variant or field that a line of a record is about."""
    return line.split(" ")[0].rstrip(":")


def lacked(old: list[str], new: list[str]) -> list[str]:
    """The fields of `new` that a document of `old` lacks and its reader asks for."""
    had = set(map(subject, old))
    optional = {subject(line) for line in new if DEFAULTED.search(line)}
    asked = []
    for line in new:
        field = subject(line)
        holder = field.rpartition(".")[0]
        if holder in had and field not in had and not {field, holder} & optional:
            asked.append(line)
    return asked


def grown(old: list[str], new: list[str]) -> bool:
    """Whether a build of either reads what the other wrote: all that `old`
    had is there, and what is new is a field that may be absent."""
    had = set(map(subject, old))
    added = {subject(line) for line in set(new) - set(old)}
    variants = {name for name in added if "." not in name and name.rpartition("::")[0] in had}
    return set(old) <= set(new) and not variants and not lacked(old, new)


def unnamed(sources: Sources, known: set[tuple[str, str]]) -> Iterator[tuple[str, str]]:
    """Each version that shipped code holds and `known` does not."""
    tests = set()
    held = []
    for path in sources.files.values():
        file, raw = path.relative_to(sources.root).as_posix(), path.read_text(encoding="utf-8")
        if "cfg(" in raw:
            tests |= set(test_modules(file, raw))
        if VERSION.search(raw) or LITERAL.search(raw):
            text = code(raw)
            for start, end in [found for mark in ONLY_TESTS.finditer(text) if (found := body(text, mark.end()))][::-1]:
                text = text[:start] + text[end:]
            held += [(file, constant) for constant in VERSION.findall(text)]
            if "Serialize" in text:
                held += [(file, f"`{literal}`") for literal in LITERAL.findall(text)]
    for file, version in held:
        path = Path(file).with_suffix("")
        if (file, version) not in known and not any(at.as_posix() in tests for at in (path, *path.parents)):
            yield file, version


def check(root: Path, shapes: dict[str, Shape], write: bool, out: TextIO) -> bool:
    sources = Sources(root)
    good = True
    known = {(shape.file, shape.constant) for shape in shapes.values()} | set(HELD_ELSEWHERE.items())
    for file, version in unnamed(sources, known):
        good = False
        print(f"{file}: nothing holds {version} to the shape it is the version of. Keep the number in a constant, "
              f"name it and the type written under it in SHAPES (scripts/check_versioned_shapes.py), then run `{WRITE}`.",
              file=out)
    for name, shape in shapes.items():
        now = Record.of(number(sources, shape), Reading(sources, shape).lines())
        file = root / RECORDS / f"{name}.txt"
        was = Record.read(file.read_text(encoding="utf-8")) if file.exists() else None
        if was == now:
            continue
        raised = was is None or now.number > was.number
        if write and (raised or (now.number == was.number and not shape.exact and grown(was.lines, now.lines))):
            file.parent.mkdir(exist_ok=True)
            file.write_text(now.text(), encoding="utf-8", newline="\n")
            print(f"{name}: recorded as version {now.number}.", file=out)
            for line in lacked(was.lines, now.lines) if was else []:
                print(f"  A document of version {was.number} lacks `{line}`: give it a default, or see "
                      "that such a document is converted or refused.", file=out)
            continue
        good = False
        where = f"{shape.constant}{'.' * bool(shape.field)}{shape.field} in {shape.file}"
        if now.number < was.number:
            print(f"{name}: {where} is {now.number}, and {was.number} was recorded. It is only raised.", file=out)
        elif raised:
            print(f"{name}: {where} was raised to {now.number}. Run `{WRITE}` and commit {RECORDS}/{name}.txt.", file=out)
        else:
            print(f"{name}: what is written changed, and its version is still {now.number}:", file=out)
            if was.lines == now.lines:
                print("  Two changes each took that number for a shape of their own.", file=out)
            for sign, lines in (("-", set(was.lines) - set(now.lines)), ("+", set(now.lines) - set(was.lines))):
                for line in sorted(lines):
                    print(f"  {sign} {line}", file=out)
            if not shape.exact and grown(was.lines, now.lines):
                print(f"  An older build reads past this, so the number stands. Run `{WRITE}` and commit {RECORDS}/{name}.txt.", file=out)
            else:
                print(f"  Another build would misread it. Raise {where} to {now.number + 1}, "
                      f"then run `{WRITE}` and commit {RECORDS}/{name}.txt.", file=out)
    if good:
        print(f"Versioned shapes checked: {', '.join(shapes)}.", file=out)
    return good


def main(argv: list[str] | None = None, out: TextIO = sys.stdout, shapes: dict[str, Shape] = SHAPES) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--write", action="store_true", help="Record each shape whose number is right for it")
    args = parser.parse_args(argv)
    return 0 if check(args.root.resolve(), shapes, args.write, out) else 1


if __name__ == "__main__":
    sys.exit(main())
