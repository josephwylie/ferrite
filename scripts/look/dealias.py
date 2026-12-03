#!/usr/bin/env python3
"""Fold the theme's pure aliases into their base tokens and delete its dead tokens.

The rule in crates/ferrite-ui/src/theme.rs: a token is a base value, or the
call site reads the base value. A token whose whole value is another single
theme token (`pub const NAV_EDGE_FADE: f32 = S5;`) is a pure alias. This tool

1. follows each alias's chain to the token it ends on: a token of the base
   block (the prototype's set, whose own aliases such as `TEXT = INK` are
   the prototype's names and stay), a token whose value is an expression, a
   literal, a call or a path out of the theme, or an alias held below;
2. rewrites every use of the alias in the workspace's Rust (every crate,
   tests included: `theme::X`, `ferrite_ui::theme::X`, a module alias of
   the theme, `use` lists and re-exports, bare names under a theme glob or
   reached through `use super::*`, comments) to that token, drops an import
   the rewrite duplicates and a `use` it empties, and deletes the alias
   with its doc comment;
3. deletes each token below the base block that nothing outside its own
   definition reads, and again until none is left.

It never touches a token whose value is not a single token, and changes
nothing else in theme.rs. An alias whose rewrite is not plainly safe is
skipped with the reason printed: its name or its base's is bound to another
item where it is used, it is used where no theme import visibly reaches,
inside a macro it cannot see through, in a string or by a script, it is
re-exported under its own name, or its type is not its base's. `HOLD` names
the aliases for a metric `measured.md` fixes by name at a value other than
the base value they carry: they stay, listed, for a person to decide.
Vendored crates (vendor/) are out of scope.

Run from anywhere in the checkout, then build:

    python3 scripts/look/dealias.py           # rewrite the tree
    python3 scripts/look/dealias.py --check   # change nothing; exit 1 while work is left
    cargo check --workspace --all-targets

A second run finds nothing to do. Its tests:

    python3 -m unittest discover -s scripts/look -p 'test_dealias.py'
"""

from __future__ import annotations

import argparse
from dataclasses import dataclass, field
from pathlib import Path, PurePosixPath
import re
import subprocess
import sys
from typing import TextIO

ROOT = Path(__file__).resolve().parents[2]
THEME = "crates/ferrite-ui/src/theme.rs"
UI_CRATE = "crates/ferrite-ui/"
MEASURED = "docs/design/look/measured.md"
BASE_OPEN = re.compile(r"^// =+ base$", re.M)
BASE_CLOSE = re.compile(r"^// =+ end of base$", re.M)
# Code outside Rust that may name a token by its name.
SCRIPTS = (".py", ".mjs", ".js", ".json", ".sh")

# Each alias here stands for a metric `measured.md` fixes by name at a value
# other than the base token it carries: folding it would hide the one handle
# a look fix needs. The row it cites must stay in `measured.md`.
HOLD: dict[str, tuple[str, str]] = {
    "ATTACH_CHIP_H": ("| chip | .chip | 24 ×24 |", "the prototype's chips stand 24"),
    "SHELF_CHIP_H": ("| chip | .chip | 24 ×24 |", "the prototype's chips stand 24"),
    "CARET_W": ("| caret | .caret | 17 ×3 | 1.5 ×3 |", "the prototype's caret is 1.5 wide"),
    "PALETTE_PAD_X": ("| palette query | .palette .q | 40 | 560 | 0 12 |",
                      "the prototype's palette query is padded 12"),
    "DECISION_ACTIONS_GAP": ("| ask card | .ask | 121.5 ×2; 175.5 | 640 ×3 | 12 | 8 |",
                             "the prototype's ask card sets its parts 8 apart"),
}

# Macros whose arguments are text, not expressions.
OPAQUE_MACROS = {"stringify", "concat", "concat_idents", "paste"}
BINDERS = {"const", "static", "fn", "struct", "enum", "type", "mod", "trait", "union", "let", "mut"}


# ------------------------------------------------------------------ lexing


@dataclass
class Token:
    kind: str  # ident, punct, str, comment, num, char, life
    text: str
    start: int
    end: int


IDENT = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")
NUMBER = re.compile(r"[0-9][0-9A-Za-z_]*(?:\.(?![.A-Za-z_])[0-9A-Za-z_]*)?")
RAW_STRING = re.compile(r'(?:b|c)?r(#*)"')
STRING = re.compile(r'(?:b|c)?"')


def lex(text: str) -> list[Token]:
    """Rust's tokens, near enough to tell code from comments and strings."""
    tokens: list[Token] = []
    at, size = 0, len(text)

    def take(kind: str, end: int):
        nonlocal at
        tokens.append(Token(kind, text[at:end], at, end))
        at = end

    while at < size:
        ch = text[at]
        if ch.isspace():
            at += 1
        elif text.startswith("//", at):
            end = text.find("\n", at)
            take("comment", size if end < 0 else end)
        elif text.startswith("/*", at):
            depth, end = 1, at + 2
            while end < size and depth:
                step = text[end:end + 2]
                depth += 1 if step == "/*" else -1 if step == "*/" else 0
                end += 2 if step in ("/*", "*/") else 1
            take("comment", end)
        elif raw := RAW_STRING.match(text, at):
            close = '"' + raw.group(1)
            end = text.find(close, raw.end())
            take("str", size if end < 0 else end + len(close))
        elif plain := STRING.match(text, at):
            end = plain.end()
            while end < size and text[end] != '"':
                end += 2 if text[end] == "\\" else 1
            take("str", min(end + 1, size))
        elif ch == "'" or text.startswith("b'", at):
            quote = at + (1 if ch == "'" else 2)
            if text[quote:quote + 1] == "\\":
                end = text.find("'", quote + 2)
                take("char", size if end < 0 else end + 1)
            elif text[quote + 1:quote + 2] == "'":
                take("char", quote + 2)
            else:
                name = IDENT.match(text, at + 1)
                take("life", name.end() if name else at + 1)
        elif text.startswith("r#", at) and IDENT.match(text, at + 2):
            name = IDENT.match(text, at + 2)
            tokens.append(Token("ident", name.group(), at, name.end()))
            at = name.end()
        elif name := IDENT.match(text, at):
            take("ident", name.end())
        elif ch.isdigit():
            take("num", NUMBER.match(text, at).end())
        elif text.startswith("::", at):
            take("punct", at + 2)
        else:
            take("punct", at + 1)
    return tokens


def line_of(text: str, offset: int) -> int:
    return text.count("\n", 0, offset) + 1


# ---------------------------------------------------------------- one file


@dataclass(eq=False)
class Leaf:
    """One entry of a `use` tree that binds a name, or a glob."""
    path: list[str]  # module segments, then the item (none for a glob)
    name: int | None  # code index of the item
    rename: int | None  # code index of the name after `as`
    glob: bool
    start: int  # code index range of the entry within its group
    end: int
    use: "Use"

    def bound(self, source: "Source") -> str | None:
        """The name this entry binds in its scope."""
        if self.glob or self.name is None:
            return None
        if self.rename is not None:
            return source.code[self.rename].text
        return self.path[-2] if self.path[-1] == "self" and len(self.path) > 1 else self.path[-1]


@dataclass(eq=False)
class Group:
    entries: list  # Leaf | Group
    start: int  # code index range, its path prefix included
    end: int


@dataclass(eq=False)
class Use:
    start: int  # code index of `pub` or `use`
    end: int  # code index of `;`
    scope: int
    public: bool
    root: Leaf | Group | None = None
    leaves: list[Leaf] = field(default_factory=list)


@dataclass
class Block:
    parent: int
    module: bool
    super_glob: bool = False


class Source:
    """One Rust file: its code, scopes, imports and local bindings."""

    def __init__(self, path: str, text: str, ui_crate: bool, own_theme: bool):
        self.path = path
        self.text = text
        self.ui_crate = ui_crate
        self.own_theme = own_theme  # its crate has a `theme` module of its own
        tokens = lex(text)
        self.code = [t for t in tokens if t.kind != "comment"]
        self.comments = [t for t in tokens if t.kind == "comment"]
        self.idents: dict[str, list[int]] = {}
        self.scope: list[int] = []
        self.blocks: dict[int, Block] = {-1: Block(-1, True)}
        stack = [-1]
        for i, token in enumerate(self.code):
            self.scope.append(stack[-1])
            if token.kind == "ident":
                self.idents.setdefault(token.text, []).append(i)
            elif token.text == "{":
                module = i >= 2 and self.code[i - 2].text == "mod" and self.code[i - 1].kind == "ident"
                self.blocks[i] = Block(stack[-1], module)
                stack.append(i)
            elif token.text == "}" and len(stack) > 1:
                stack.pop()
        self.uses = self._uses()
        self.leaf_at: dict[int, Leaf] = {}
        for use in self.uses:
            for leaf in use.leaves:
                for at in (leaf.name, leaf.rename):
                    if at is not None:
                        self.leaf_at[at] = leaf
                if leaf.glob and leaf.path == ["super"]:
                    self.blocks[use.scope].super_glob = True
        self.module_aliases = self._module_aliases()
        self.defs = self._defs()
        self.opaque = self._opaque()

    def tok(self, i: int) -> Token:
        return self.code[i] if 0 <= i < len(self.code) else Token("eof", "", len(self.text), len(self.text))

    def line(self, i: int) -> int:
        return line_of(self.text, self.code[i].start)

    # --- use trees

    def _uses(self) -> list[Use]:
        uses = []
        for i in self.idents.get("use", []):
            if self.tok(i - 1).text == "::":
                continue
            start = i
            if self.tok(i - 1).text == "pub":
                start = i - 1
            elif self.tok(i - 1).text == ")" and self.tok(i - 3).text == "(" and self.tok(i - 4).text == "pub":
                start = i - 4
            use = Use(start, i, self.scope[i], start != i)
            use.end, use.root = self._tree(i + 1, [], use)
            uses.append(use)
        return uses

    def _tree(self, i: int, prefix: list[str], use: Use):
        """One use tree from code index `i`: (the index after it, its node)."""
        start, path = i, list(prefix)
        if self.tok(i).text == "::":
            i += 1
        while True:
            token = self.tok(i)
            if token.text == "{":
                entries = []
                i += 1
                while self.tok(i).text not in ("}", "") and self.tok(i).kind != "eof":
                    i, node = self._tree(i, path, use)
                    entries.append(node)
                    if self.tok(i).text == ",":
                        i += 1
                return i + 1, Group(entries, start, i)
            if token.text == "*":
                leaf = Leaf(path, None, None, True, start, i, use)
                use.leaves.append(leaf)
                return i + 1, leaf
            if token.kind != "ident":
                return i, None
            path.append(token.text)
            if self.tok(i + 1).text == "::":
                i += 2
                continue
            rename = i + 2 if self.tok(i + 1).text == "as" and self.tok(i + 2).kind == "ident" else None
            end = rename if rename is not None else i
            leaf = Leaf(path, i, rename, False, start, end, use)
            use.leaves.append(leaf)
            return end + 1, leaf

    def is_theme(self, path: list[str]) -> bool:
        """Whether the module path `path` is ferrite-ui's theme."""
        segments = [s for s in path if s != "self"]
        if segments == ["ferrite_ui", "theme"]:
            return True
        if self.ui_crate and segments and segments[-1] == "theme" and all(
                s in ("crate", "super") for s in segments[:-1]):
            return True
        if len(segments) == 1 and segments[0] in self.module_aliases:
            return True
        return segments == ["theme"] and not self.own_theme

    def _module_aliases(self) -> set[str]:
        """The names this file gives ferrite-ui's theme module."""
        names = set()
        for use in self.uses:
            for leaf in use.leaves:
                if leaf.glob or leaf.name is None:
                    continue
                path = leaf.path[:-1] if leaf.path[-1] == "self" else leaf.path
                if path == ["ferrite_ui", "theme"]:
                    names.add(self.code[leaf.rename].text if leaf.rename is not None else "theme")
        return names

    def theme_leaf(self, leaf: Leaf) -> bool:
        """Whether a `use` entry imports an item of the theme, or globs it."""
        if leaf.glob:
            return self.is_theme(leaf.path)
        if leaf.name is None or leaf.path[-1] == "self":
            return False
        return self.is_theme(leaf.path[:-1])

    # --- names bound in scopes

    def _defs(self) -> list[tuple[str, int]]:
        """(name, scope) for each local item or binding."""
        found = []
        for i, token in enumerate(self.code):
            before = self.tok(i - 1)
            if token.kind != "ident":
                continue
            if before.kind == "ident" and before.text in BINDERS:
                found.append((token.text, self.scope[i]))
            elif before.text == "!" and self.tok(i - 2).text == "macro_rules":
                found.append((token.text, self.scope[i]))
        return found

    def _opaque(self) -> list[tuple[int, int, str]]:
        """Code index ranges no rewrite sees through: `macro_rules!` bodies
        and the arguments of `OPAQUE_MACROS`."""
        ranges = []
        for name in ["macro_rules", *OPAQUE_MACROS]:
            for i in self.idents.get(name, []):
                if self.tok(i + 1).text != "!":
                    continue
                opener = i + 3 if name == "macro_rules" else i + 2
                close = self.matching(opener)
                if close is not None:
                    ranges.append((opener, close, f"{name}!"))
        return ranges

    def matching(self, opener: int) -> int | None:
        pairs = {"(": ")", "[": "]", "{": "}"}
        if self.tok(opener).text not in pairs:
            return None
        depth = 0
        for j in range(opener, len(self.code)):
            if self.code[j].kind != "punct":
                continue
            if self.code[j].text in pairs:
                depth += 1
            elif self.code[j].text in pairs.values():
                depth -= 1
                if depth == 0:
                    return j
        return None

    def macro(self, i: int) -> str | None:
        return next((what for start, end, what in self.opaque if start < i < end), None)

    def chain(self, i: int) -> list[int]:
        """The scopes whose names code index `i` sees, innermost first: up
        to its module's, and on through `use super::*`."""
        scopes, scope = [], self.scope[i]
        while True:
            scopes.append(scope)
            block = self.blocks[scope]
            if scope == -1 or (block.module and not block.super_glob):
                return scopes
            scope = block.parent

    def bindings(self, name: str, scopes: list[int]) -> tuple[list, list]:
        """How `name` is bound in `scopes`: by a theme import (an entry or a
        glob), and by anything else."""
        within = set(scopes)
        theme, other = [], []
        for use in self.uses:
            if use.scope not in within:
                continue
            for leaf in use.leaves:
                if leaf.glob:
                    if self.theme_leaf(leaf):
                        theme.append(leaf)
                elif leaf.bound(self) == name:
                    imports_token = self.theme_leaf(leaf) and leaf.path[-1] == name
                    (theme if imports_token else other).append(leaf)
        other += [scope for bound, scope in self.defs if bound == name and scope in within]
        return theme, other


# ---------------------------------------------------------------- the tree


class Tree:
    """The workspace's Rust, Markdown and scripts, outside vendor/."""

    def __init__(self, root: Path, texts: dict[str, str] | None = None):
        if texts is None:
            texts = {}
            for path in tracked(root):
                if path.startswith("vendor/") or not path.endswith((".rs", ".md", *SCRIPTS)):
                    continue
                try:
                    texts[path] = (root / path).read_text()
                except (OSError, UnicodeDecodeError):
                    continue
        self.texts = texts
        mod_theme = re.compile(r"^\s*(?:pub(?:\([^)]*\))?\s+)?mod theme\b", re.M)
        self.own_theme = {crate_of(p) for p, t in texts.items() if p.endswith(".rs") and mod_theme.search(t)}
        self._sources: dict[str, Source] = {}

    def rust(self) -> list[str]:
        return sorted(p for p in self.texts if p.endswith(".rs"))

    def source(self, path: str) -> Source:
        if path not in self._sources:
            ui = path.startswith(UI_CRATE)
            self._sources[path] = Source(path, self.texts[path], ui, crate_of(path) in self.own_theme and not ui)
        return self._sources[path]

    def replace(self, path: str, text: str):
        self.texts[path] = text
        self._sources.pop(path, None)

    def parent(self, path: str) -> str | None:
        """The file that declares the module `path` holds."""
        file = PurePosixPath(path)
        if file.name in ("lib.rs", "main.rs") or "src" not in file.parts:
            return None
        folder = file.parent.parent if file.name == "mod.rs" else file.parent
        for candidate in (f"{folder}.rs", f"{folder}/mod.rs", f"{folder}/lib.rs", f"{folder}/main.rs"):
            if candidate in self.texts and candidate != path:
                return candidate
        return None

    def bindings(self, path: str, name: str, i: int) -> tuple[list, list]:
        """`Source.bindings` at code index `i`, on into the declaring file
        while each file's root globs `super`."""
        source = self.source(path)
        scopes = source.chain(i)
        theme, other = source.bindings(name, scopes)
        while scopes[-1] == -1 and source.blocks[-1].super_glob and not (theme or other):
            parent = self.parent(source.path)
            if parent is None:
                break
            source, scopes = self.source(parent), [-1]
            theme, other = source.bindings(name, scopes)
        return theme, other


def tracked(root: Path) -> list[str]:
    listed = subprocess.run(["git", "ls-files"], cwd=root, capture_output=True, text=True, check=True)
    return listed.stdout.split()


def crate_of(path: str) -> str:
    parts = path.split("/")
    return "/".join(parts[:2]) if parts[0] == "crates" else parts[0]


# --------------------------------------------------------------- the theme


@dataclass
class Const:
    """A theme token: a `const` at the top of theme.rs."""
    name: str
    type: str
    value: list[int]  # code indices of its value
    decl: int  # code index of `pub` or `const`
    end: int  # code index of its `;`
    name_at: int
    public: bool
    base: bool  # in the base block


def theme_consts(source: Source) -> dict[str, Const]:
    opened, closed = BASE_OPEN.search(source.text), BASE_CLOSE.search(source.text)
    if not opened or not closed:
        raise SystemExit(f"{THEME}: the base block's banners are missing")
    consts: dict[str, Const] = {}
    code = source.code
    for i in source.idents.get("const", []):
        if source.scope[i] != -1 or source.tok(i + 1).kind != "ident" or source.tok(i + 2).text != ":":
            continue
        if source.tok(i - 1).text == "fn" or code[i + 1].text == "_":
            continue
        decl = i - 1 if source.tok(i - 1).text == "pub" else i
        if source.tok(i - 1).text == ")" and source.tok(i - 4).text == "pub":
            decl = i - 4
        depth, j, equals = 0, i + 3, None
        while j < len(code):
            text = code[j].text if code[j].kind == "punct" else ""
            if text and text in "([{":
                depth += 1
            elif text and text in ")]}":
                depth -= 1
            elif text == "=" and depth == 0 and equals is None:
                equals = j
            elif text == ";" and depth == 0:
                break
            j += 1
        name = code[i + 1].text
        consts[name] = Const(name, " ".join(t.text for t in code[i + 3:equals]), list(range(equals + 1, j)),
                             decl, j, i + 1, decl != i, opened.end() <= code[i].start < closed.start())
    return consts


def alias_of(source: Source, const: Const, consts: dict[str, Const]) -> str | None:
    """The theme token a pure alias names, or None."""
    if const.base or len(const.value) != 1:
        return None
    value = source.code[const.value[0]]
    return value.text if value.kind == "ident" and value.text in consts and value.text != const.name else None


# ------------------------------------------------------------------ reads


@dataclass
class Read:
    """One place code reads a theme token by its name."""
    path: str
    index: int  # code index
    how: str  # qualified, leaf, bare, theme (inside theme.rs)


def reads(tree: Tree, name: str, consts: dict[str, Const]) -> tuple[list[Read], list[str]]:
    """Every code occurrence of `name` that reads the theme's token, and
    whatever makes rewriting them unsafe."""
    found: list[Read] = []
    unsafe: list[str] = []
    word = re.compile(rf"\b{name}\b")
    for path in tree.rust():
        text = tree.texts[path]
        if name not in text:
            continue
        source = tree.source(path)
        unsafe += [f"named in a string at {path}:{line_of(text, t.start)}"
                   for t in source.code if t.kind == "str" and name in t.text and word.search(t.text)]
        for i in source.idents.get(name, []):
            if path == THEME and name in consts and i == consts[name].name_at:
                continue
            where = f"{path}:{source.line(i)}"
            before = source.tok(i - 1)
            if before.text == "." or source.tok(i + 1).text == "!":
                continue
            how = classify(tree, source, i, name, before, where, unsafe)
            if how is None:
                continue
            if (macro := source.macro(i)) is not None:
                unsafe.append(f"used inside {macro} at {where}")
            found.append(Read(path, i, how))
    return found, unsafe


def classify(tree: Tree, source: Source, i: int, name: str, before: Token, where: str,
             unsafe: list[str]) -> str | None:
    """How the occurrence at code index `i` reads the theme token, or None
    when it names something else."""
    leaf = source.leaf_at.get(i)
    if leaf is not None:
        if not source.theme_leaf(leaf) or leaf.path[-1] != name:
            if leaf.rename == i or leaf.path[:1] in (["super"], ["crate"], ["self"]):
                unsafe.append(f"imported through `{'::'.join(leaf.path)}` at {where}")
            return None
        if leaf.rename == i:
            return None
        if leaf.use.public and leaf.rename is None:
            unsafe.append(f"re-exported under its own name at {where}")
        return "leaf"
    if before.text == "::":
        prefix = qualifier(source, i)
        if source.is_theme(prefix):
            return "qualified"
        if prefix[:1] in (["super"], ["crate"], ["self"]):
            unsafe.append(f"reached through `{'::'.join(prefix)}::` at {where}")
        return None
    if source.path == THEME:
        return "theme"
    theme, other = tree.bindings(source.path, name, i)
    if other and not theme:
        return None
    if other:
        unsafe.append(f"`{name}` is also bound to another item at {where}")
    elif not theme:
        unsafe.append(f"used where no theme import reaches at {where}")
    return "bare"


def qualifier(source: Source, i: int) -> list[str]:
    """The path before `::name` at code index `i`."""
    segments, j = [], i - 1
    while source.tok(j).text == "::" and source.tok(j - 1).kind == "ident":
        segments.append(source.tok(j - 1).text)
        j -= 2
    return segments[::-1]


def named_by_scripts(tree: Tree, name: str) -> list[str]:
    word = re.compile(rf"\b{name}\b")
    return [p for p, t in tree.texts.items() if p.endswith(SCRIPTS) and name in t and word.search(t)]


def named_by_docs(tree: Tree, name: str) -> list[str]:
    word = re.compile(rf"\b{name}\b")
    return [p for p, t in sorted(tree.texts.items()) if p.endswith(".md") and name in t and word.search(t)]


# ------------------------------------------------------------------- plan


@dataclass
class Edit:
    start: int
    end: int
    text: str


@dataclass
class Plan:
    folded: dict[str, str] = field(default_factory=dict)  # alias -> base
    uses: dict[str, int] = field(default_factory=dict)  # alias -> reads rewritten
    dead: list[str] = field(default_factory=list)
    skipped: dict[str, str] = field(default_factory=dict)  # alias -> why
    held: dict[str, str] = field(default_factory=dict)  # alias -> why
    notes: list[str] = field(default_factory=list)
    tokens: tuple[int, int] = (0, 0)  # theme tokens before and after

    def work(self) -> bool:
        return bool(self.folded or self.dead)


def plan(tree: Tree) -> Plan:
    """Fold, then sweep; `tree` ends holding the rewritten texts."""
    result = Plan()
    consts = theme_consts(tree.source(THEME))
    before = len(consts)
    fold(tree, consts, result)
    while True:
        source = tree.source(THEME)
        consts = theme_consts(source)
        dead = [c for c in consts.values() if not c.base and c.name not in HOLD and not is_read(tree, c, consts)]
        if not dead:
            break
        result.dead += [c.name for c in dead]
        tree.replace(THEME, apply(source.text, deletions(source, consts, {c.name for c in dead}, result.notes)))
    for name in result.dead:
        result.notes += [f"{doc} still names {name}, now deleted" for doc in named_by_docs(tree, name)]
    result.tokens = (before, len(consts))
    return result


def fold(tree: Tree, consts: dict[str, Const], result: Plan):
    source = tree.source(THEME)
    aliases = {name: target for name, c in consts.items() if (target := alias_of(source, c, consts))}
    measured = tree.texts.get(MEASURED, "")
    for name, (row, why) in HOLD.items():
        if name in aliases:
            result.held[name] = f"{why} (`{row}`)"
            if row not in measured:
                result.notes.append(f"{name} is held for `{row}`, which {MEASURED} no longer has")
    stops = {n for n, c in consts.items() if c.base} | set(result.held)

    edits: dict[str, list[Edit]] = {}
    for name in sorted(set(aliases) - set(result.held)):
        base = follow(name, aliases, stops)
        found, unsafe = reads(tree, name, consts)
        why = list(dict.fromkeys(unsafe + obstacles(tree, consts, found, name, base)))
        if why:
            result.skipped[name] = "; ".join(why)
            continue
        for read in found:
            token = tree.source(read.path).code[read.index]
            edits.setdefault(read.path, []).append(Edit(token.start, token.end, base))
        result.folded[name] = base
        result.uses[name] = sum(1 for r in found if not (r.path == THEME and within(consts[name], r.index)))
        result.notes += [f"{doc} still names {name} (now {base})" for doc in named_by_docs(tree, name)]
    if not result.folded:
        return
    for path in tree.rust():
        source = tree.source(path)
        changes = edits.get(path, []) + comment_edits(source, result.folded)
        if path == THEME:
            changes += deletions(source, consts, set(result.folded), result.notes)
        elif path in edits:
            changes = repair_uses(source, changes)
        if changes:
            tree.replace(path, apply(source.text, changes))


def follow(name: str, aliases: dict[str, str], stops: set[str]) -> str:
    seen = {name}
    while name in aliases and name not in stops:
        name = aliases[name]
        if name in seen:
            raise SystemExit(f"{THEME}: an alias cycle through {name}")
        seen.add(name)
    return name


def obstacles(tree: Tree, consts: dict[str, Const], found: list[Read], name: str, base: str) -> list[str]:
    """What stops `base` standing where `name` reads."""
    why = []
    if consts[name].type != consts[base].type:
        why.append(f"its type `{consts[name].type}` is not `{base}`'s `{consts[base].type}`")
    if scripts := named_by_scripts(tree, name):
        why.append("named by " + ", ".join(sorted(scripts)))
    if not consts[base].public and any(r.path != THEME for r in found):
        why.append(f"`{base}` is private to theme.rs")
    for read in found:
        if read.how in ("bare", "leaf"):
            _, other = tree.bindings(read.path, base, read.index)
            if other:
                why.append(f"`{base}` is bound to another item at {read.path}:{tree.source(read.path).line(read.index)}")
    return why


def within(const: Const, index: int) -> bool:
    return const.decl <= index <= const.end


def is_read(tree: Tree, const: Const, consts: dict[str, Const]) -> bool:
    """Whether anything outside the token's own definition reads it."""
    if named_by_scripts(tree, const.name):
        return True
    found, unsafe = reads(tree, const.name, consts)
    return bool(unsafe) or any(not (r.path == THEME and within(const, r.index)) for r in found)


# ---------------------------------------------------------------- editing


def comment_edits(source: Source, names: dict[str, str]) -> list[Edit]:
    word = re.compile(r"\b(" + "|".join(sorted(names, key=len, reverse=True)) + r")\b")
    return [Edit(c.start + m.start(), c.start + m.end(), names[m.group()])
            for c in source.comments for m in word.finditer(c.text)]


def repair_uses(source: Source, edits: list[Edit]) -> list[Edit]:
    """Drop a renamed import that now repeats another in its scope, and the
    group or `use` it leaves empty."""
    renamed = {e.start: e.text for e in edits}
    bound: dict[tuple[int, str], list[Leaf]] = {}
    for use in source.uses:
        for leaf in use.leaves:
            if leaf.glob or leaf.name is None or leaf.rename is not None or not source.theme_leaf(leaf):
                continue
            token = source.code[leaf.name]
            bound.setdefault((use.scope, renamed.get(token.start, token.text)), []).append(leaf)
    drop: set[int] = set()
    for leaves in bound.values():
        fresh = [l for l in leaves if source.code[l.name].start in renamed]
        if len(leaves) < 2 or not fresh:
            continue
        keep = next((l for l in leaves if l not in fresh), fresh[0])
        drop |= {id(l) for l in fresh if l is not keep}
    if not drop:
        return edits
    removals = []
    for use in source.uses:
        if any(id(l) in drop for l in use.leaves):
            removals += removal(source, use, drop)
    return edits + removals


def removal(source: Source, use: Use, drop: set[int]) -> list[Edit]:
    """Edits removing the dropped entries of one `use`: the whole statement
    when nothing is left."""

    def empty(node) -> bool:
        if isinstance(node, Leaf):
            return id(node) in drop
        return all(empty(entry) for entry in node.entries)

    if empty(use.root):
        return [lines_of(source, use.start, use.end)]
    edits = []

    def walk(group: Group):
        for at, entry in enumerate(group.entries):
            if empty(entry):
                edits.append(entry_span(source, group, at))
            elif isinstance(entry, Group):
                walk(entry)

    if isinstance(use.root, Group):
        walk(use.root)
    return edits


def entry_span(source: Source, group: Group, at: int) -> Edit:
    """Entry `at` of `group` with one comma: its line when it stands alone."""
    entry, text = group.entries[at], source.text
    start, end = source.code[entry.start].start, source.code[entry.end].end
    comma = source.tok(entry.end + 1)
    if comma.text == ",":
        line_start = text.rfind("\n", 0, start) + 1
        line_end = text.find("\n", comma.end)
        if not text[line_start:start].strip() and not text[comma.end:line_end].strip():
            return Edit(line_start, line_end + 1, "")
        end = comma.end
        while text[end:end + 1] == " ":
            end += 1
        return Edit(start, end, "")
    if at > 0:
        return Edit(source.code[group.entries[at - 1].end].end, end, "")
    return Edit(start, end, "")


def lines_of(source: Source, first: int, last: int) -> Edit:
    """Code indices `first..=last`, with their lines when they stand alone."""
    text = source.text
    start, end = source.code[first].start, source.code[last].end
    line_start = text.rfind("\n", 0, start) + 1
    line_end = text.find("\n", end)
    line_end = len(text) if line_end < 0 else line_end
    if not text[line_start:start].strip() and not text[end:line_end].strip():
        return Edit(line_start, min(line_end + 1, len(text)), "")
    return Edit(start, end, "")


def deletions(source: Source, consts: dict[str, Const], names: set[str], notes: list[str]) -> list[Edit]:
    """Edits deleting the tokens `names` from theme.rs.

    A token goes with its attributes. A doc comment leads the run of
    declarations under it (the one it stands over and those after it with
    no doc of their own). It stays while what it stands over stays. When
    that goes but the run's rest stays, it stays only if it names one of
    them, or a word of one's name its own token's name lacks, or opens on a
    bold heading (`/// **The Composer…**`, a surface's recipe); otherwise
    it goes too. Either way `notes` says so. When the whole run goes, a bold doc
    stays as the section's plain `//` prose and any other goes. A blank
    line the deletions would set beside another goes."""
    text = source.text
    lines = text.split("\n")
    spans = []  # (name, first line, last line, attribute lines, doc lines)
    for const in sorted(consts.values(), key=lambda c: c.decl):
        first = line_of(text, source.code[const.decl].start) - 1
        last = line_of(text, source.code[const.end].start) - 1
        attrs = first
        while attrs > 0 and lines[attrs - 1].lstrip().startswith("#["):
            attrs -= 1
        doc = attrs
        while doc > 0 and lines[doc - 1].lstrip().startswith("///"):
            doc -= 1
        spans.append((const.name, first, last, range(attrs, first), range(doc, attrs)))
    gone: set[int] = set()
    demote: set[int] = set()
    runs: list[tuple[range, list[str]]] = []
    previous_last = None
    for name, first, last, attrs, doc in spans:
        if name in names:
            gone.update(attrs, range(first, last + 1))
        if doc:
            runs.append((doc, [name]))
        elif runs and previous_last == attrs.start - 1:
            runs[-1][1].append(name)
        previous_last = last
    for doc, members in runs:
        if members[0] not in names:
            continue
        prose = "\n".join(lines[i] for i in doc)
        bold = lines[doc.start].lstrip().startswith("/// **")
        rest = [m for m in members if m not in names]
        if rest and (bold or any(speaks_of(prose, m, members[0]) for m in rest)):
            notes.append(f"the doc over {members[0]} now stands over {rest[0]}")
            continue
        if rest:
            notes.append(f"the doc over {members[0]} went with it; {', '.join(rest)} after it had none")
        (demote if bold and not rest else gone).update(doc)
    kept_blank = None
    for i, line in enumerate(lines):
        if i in gone:
            continue
        if not line.strip() and kept_blank is not None and kept_blank != i - 1 and all(
                j in gone for j in range(kept_blank + 1, i)):
            gone.add(i)
            continue
        kept_blank = i if not line.strip() else None
    offsets = [0]
    for line in lines:
        offsets.append(offsets[-1] + len(line) + 1)
    edits = [Edit(offsets[i], min(offsets[i + 1], len(text)), "") for i in sorted(gone)]
    for i in sorted(demote - gone):
        at = offsets[i] + lines[i].index("///")
        edits.append(Edit(at, at + 3, "//"))
    return edits


def speaks_of(prose: str, name: str, lead: str) -> bool:
    """Whether `prose` names `name`, or a word of it that `lead` lacks."""
    words = {w for w in name.lower().split("_") if len(w) > 2} - set(lead.lower().split("_"))
    return any(re.search(rf"\b{word}\b", prose, re.I) for word in [name.lower(), *words])


def apply(text: str, edits: list[Edit]) -> str:
    """Apply `edits`: a deletion swallows what lies within it, and
    overlapping deletions merge."""
    cuts: list[Edit] = []
    for cut in sorted((e for e in edits if not e.text), key=lambda e: e.start):
        if cuts and cut.start <= cuts[-1].end:
            cuts[-1] = Edit(cuts[-1].start, max(cuts[-1].end, cut.end), "")
        else:
            cuts.append(cut)
    rest = {(e.start, e.end): e for e in edits
            if e.text and not any(c.start <= e.start and e.end <= c.end for c in cuts)}
    for edit in sorted([*cuts, *rest.values()], key=lambda e: e.start, reverse=True):
        text = text[:edit.start] + edit.text + text[edit.end:]
    return text


# ------------------------------------------------------------------- main


def report(result: Plan, check: bool, out: TextIO):
    would = "would " if check else ""
    out.write(f"{would}fold {len(result.folded)} aliases into their base tokens:\n")
    for name, base in sorted(result.folded.items()):
        out.write(f"  {name} -> {base} ({result.uses[name]} uses)\n")
    out.write(f"{would}delete {len(result.dead)} dead tokens:\n")
    out.writelines(f"  {name}\n" for name in result.dead)
    out.write(f"skip {len(result.skipped)} aliases:\n")
    out.writelines(f"  {name}: {why}\n" for name, why in sorted(result.skipped.items()))
    out.write(f"hold {len(result.held)} aliases for a person:\n")
    out.writelines(f"  {name}: {why}\n" for name, why in sorted(result.held.items()))
    out.writelines(f"note: {note}\n" for note in result.notes)
    out.write(f"theme tokens: {result.tokens[0]} -> {result.tokens[1]}\n")


def main(argv: list[str] | None = None, root: Path = ROOT, out: TextIO = sys.stdout) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--check", action="store_true", help="change nothing; exit 1 while work is left")
    args = parser.parse_args(argv)
    tree = Tree(root)
    before = dict(tree.texts)
    result = plan(tree)
    report(result, args.check, out)
    if args.check:
        return 1 if result.work() else 0
    for path in tree.rust():
        if tree.texts[path] != before[path]:
            (root / path).write_text(tree.texts[path])
    return 0


if __name__ == "__main__":
    sys.exit(main())
