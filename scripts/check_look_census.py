#!/usr/bin/env python3
"""Hold design values written outside the theme to a baseline that only falls.

The look has one source: crates/ferrite-ui/src/theme.rs, which holds the
token set of docs/design/look/. This counts every colour, size, radius,
duration and face written anywhere else in the crates that draw, per crate,
and compares the counts with scripts/look-census.json. It also counts the
tokens the theme itself names, so the set stays the prototype's. A count may only
fall, and a fall is recorded in the change that makes it, so a stray value
cannot come back in its place. Tests, comments and string literals are not
counted. Run locally with:

    python3 scripts/check_look_census.py

Add --list to print each value's file and line, optionally for one crate
(`--list ferrite-nav`), and --write to record the counts as the baseline.
"""

import argparse
import json
from pathlib import Path
import re
import sys
from typing import TextIO

from check_tangle import code

ROOT = Path(__file__).resolve().parents[1]
BASELINE = ROOT / "scripts" / "look-census.json"
RECORD = "python3 scripts/check_look_census.py --write"
THEME = "crates/ferrite-ui/src/theme.rs"
# The crates that draw. The rest hold no view.
CRATES = ("ferrite", "ferrite-cockpit", "ferrite-factory", "ferrite-focus-notify", "ferrite-frame", "ferrite-nav",
          "ferrite-pane", "ferrite-prs", "ferrite-review", "ferrite-reviewr", "ferrite-settings", "ferrite-terminal",
          "ferrite-tools", "ferrite-ui")
# Tests, and the harnesses that drive the window rather than draw it.
TEST_FILE = re.compile(r"(^|/)(tests?|testing|benches|demo|headless|smoke|browser_smoke|visual_reference)(\.rs$|/)"
                       r"|_tests?\.rs$")
TEST_ITEM = re.compile(r"#\[cfg\(test\)\]")
NUMBER = r"-?\d[\d_]*(?:\.\d*)?(?:_?f32|_?f64)?"
NOT_ZERO = r"(?!0\.?0*\s*\))"
# A timer is not motion: a named constant saying what it waits for, or a
# line that sleeps, polls or sets a deadline.
TIMER = (r"\b(?:const|static)\s+\w*(?:TIMEOUT|POLL|GRACE|DELAY|TICK|INTERVAL|RETRY|DEBOUNCE|DEADLINE|TTL|EVERY|WAIT|"
         r"BUDGET|BACKOFF|LINGER|IDLE|STALE|PERIOD|QUIET|AFTER)\w*\s*:[^=\n]*=[^;]*;"
         r"|^[^\n]*\b(?:sleep|timeout|deadline|elapsed|recv_timeout|wait_timeout|Instant::now|interval|park_timeout)\b"
         r"[^\n]*$")
# Each kind's forms, tried in order: what one form matches is blanked before
# the next kind looks, so a radius is not also a size.
KINDS: dict[str, tuple[str, ...]] = {
    "radius": (
        rf"\.rounded(?:_[a-z]+)*\(\s*px\(\s*{NOT_ZERO}{NUMBER}\s*\)",
        r"\.rounded(?:_[a-z]+)*_(?:xs|sm|md|lg|\d?xl)\(\)",
        rf"\bconst\s+\w*(?:RADIUS|ROUND|CORNER)\w*\s*:\s*(?:f32|Pixels)\s*=\s*(?:px\(\s*)?{NUMBER}",
    ),
    "duration": (
        rf"Duration::from_(?:millis|micros|secs|secs_f32|secs_f64)\(\s*{NUMBER}\s*\)",
        r"\bconst\s+\w+_MS\s*:\s*u64\s*=\s*\d",
        r"\b(?:CubicBezier::new|cubic_bezier)\(\s*-?[\d.]",
    ),
    "colour": (
        r"\b0x[0-9A-Fa-f]{6}(?:[0-9A-Fa-f]{2})?\b",
        r"\bhsla\(\s*[\d.]",
        r"\bHsla\s*\{\s*[hsla]\s*:",
        r"\b(?:black|white|red|green|blue|yellow)\(\)",
        r"\.(?:opacity|alpha|fade_out)\(\s*0?\.\d+\s*\)",
    ),
    "face": (
        r"\bFontWeight(?:::[A-Z_]+|\(\s*\d)",
        # A family named in place: its string is blanked before this looks.
        r"\.font_family\(\s+\)",
        r"\.(?:font_(?:thin|light|normal|medium|semibold|bold|extrabold|black))\(\)",
    ),
    "size": (
        rf"\b(?:px|rems)\(\s*{NOT_ZERO}{NUMBER}\s*\)",
        r"\.(?:w|h|size|min_[wh]|max_[wh]|gap(?:_[xy])?|[pm][xytblr]?|top|left|right|bottom|inset)_"
        r"(?!0\(\))(?:\d+(?:p\d+)?|px)\(\)",
        r"\.text_(?:xs|sm|base|lg|\d?xl)\(\)",
        rf"\bconst\s+\w+\s*:\s*(?:f32|Pixels)\s*=\s*(?:px\(\s*)?{NUMBER}",
    ),
}
# A provider's brand colour (`PROVIDER_CLAUDE`) is its own, as its logomark
# is, not the look's: the badge behind a mark is not counted.
TOKEN = re.compile(r"^\s*pub const (?!PROVIDER_(?!INK\b)\w+: u32\b)", re.MULTILINE)
TOKENS = "theme tokens"
FORMS = {kind: re.compile("|".join(f"(?:{form})" for form in forms)) for kind, forms in KINDS.items()}


def blank(text: str, start: int, end: int) -> str:
    return text[:start] + re.sub(r"[^\n]", " ", text[start:end]) + text[end:]


def without_tests(text: str) -> str:
    """`text` with each `#[cfg(test)]` item blanked, keeping its lines."""
    at = 0
    while mark := TEST_ITEM.search(text, at):
        end, depth = mark.end(), 0
        for end, char in enumerate(text[mark.end():], mark.end() + 1):
            depth += (char == "{") - (char == "}")
            if (char == "}" and depth == 0) or (char == ";" and depth == 0):
                break
        text, at = blank(text, mark.start(), end), end
    return text


def values(source: str) -> list[tuple[str, int]]:
    """Each design value in one file's source, as its kind and line."""
    text = without_tests(code(source))
    for timer in re.finditer(TIMER, text, re.MULTILINE | re.IGNORECASE):
        text = blank(text, timer.start(), timer.end())
    found = []
    for kind, forms in FORMS.items():
        for match in list(forms.finditer(text)):
            found.append((kind, text.count("\n", 0, match.start()) + 1))
            text = blank(text, match.start(), match.end())
    return sorted(found, key=lambda value: value[1])


def census(root: Path) -> dict[str, list[tuple[str, str, int]]]:
    """Each crate's values, as kind, file and line."""
    found: dict[str, list[tuple[str, str, int]]] = {}
    for crate in CRATES:
        found[crate] = []
        for path in sorted((root / "crates" / crate).glob("**/*.rs")):
            name = path.relative_to(root).as_posix()
            if name == THEME or TEST_FILE.search(name.removeprefix(f"crates/{crate}/")):
                continue
            found[crate] += [(kind, name, line) for kind, line in values(path.read_text(encoding="utf-8"))]
    return found


def count(root: Path, found: dict[str, list[tuple[str, str, int]]]) -> dict[str, dict[str, int]]:
    """Each crate's values by kind, and the theme's tokens under their own name."""
    counts = {crate: {kind: sum(1 for value in listed if value[0] == kind) for kind in KINDS}
              for crate, listed in found.items()}
    return counts | {TOKENS: {"named": len(TOKEN.findall(code((root / THEME).read_text(encoding="utf-8"))))}}


def total(counts: dict[str, dict[str, int]]) -> int:
    return sum(sum(kinds.values()) for kinds in counts.values())


def table(counts: dict[str, dict[str, int]], out: TextIO) -> None:
    counts = dict(counts)
    tokens = counts.pop(TOKENS)["named"]
    print(f"{'crate':22}" + "".join(f"{kind:>9}" for kind in KINDS) + f"{'all':>9}", file=out)
    for crate, kinds in counts.items():
        print(f"{crate:22}" + "".join(f"{kinds[kind]:9}" for kind in KINDS) + f"{sum(kinds.values()):9}", file=out)
    print(f"{'all':22}" + "".join(f"{sum(kinds[kind] for kinds in counts.values()):9}" for kind in KINDS)
          + f"{total(counts):9}", file=out)
    print(f"{TOKENS}: {tokens}", file=out)


def check(counts: dict[str, dict[str, int]], baseline: dict[str, dict[str, int]], out: TextIO) -> bool:
    table(counts, out)
    moved = {way: [f"{crate} {kind} {baseline.get(crate, {}).get(kind, 0)} to {kinds[kind]}"
                   for crate, kinds in counts.items() for kind in kinds
                   if compare(kinds[kind], baseline.get(crate, {}).get(kind, 0))]
             for way, compare in (("Rose", int.__gt__), ("Fell", int.__lt__))}
    if moved["Rose"]:
        print(f"Rose: {'; '.join(moved['Rose'])}. A colour, size, radius, duration or face is written once, in "
              f"{THEME}, and read from there. `--list <crate>` prints where each one is.", file=out)
    if moved["Fell"]:
        print(f"Fell: {'; '.join(moved['Fell'])}. Record the fall in this change, so a later rise cannot take "
              "its place.", file=out)
    if moved["Rose"] or moved["Fell"]:
        print(f"To record the counts, run `{RECORD}` and commit scripts/look-census.json. It refuses a total that "
              "rose. If it conflicts with another change, rebase onto that change and run it again.", file=out)
    return not (moved["Rose"] or moved["Fell"])


def main(argv: list[str] | None = None, out: TextIO = sys.stdout) -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--baseline", type=Path, default=BASELINE)
    parser.add_argument("--root", type=Path, default=ROOT)
    parser.add_argument("--write", action="store_true", help="Record the counts as the baseline")
    parser.add_argument("--list", nargs="?", const="", metavar="CRATE", help="Print each value's kind, file and line")
    args = parser.parse_args(argv)
    found = census(args.root.resolve())
    counts = count(args.root.resolve(), found)
    if args.list is not None:
        for crate, listed in found.items():
            if args.list in ("", crate):
                for kind, name, line in listed:
                    print(f"{name}:{line}: {kind}", file=out)
        return 0
    if args.write:
        before = total(json.loads(args.baseline.read_text())) if args.baseline.exists() else None
        if before is not None and total(counts) > before:
            print(f"The total rose from {before} to {total(counts)}: not recorded. Moving code between crates "
                  "keeps the total; a new value belongs in the theme.", file=out)
            return 1
        args.baseline.write_text(json.dumps(counts, indent=2) + "\n", newline="\n")
        table(counts, out)
        print(f"Wrote {args.baseline.name}.", file=out)
        return 0
    return 0 if check(counts, json.loads(args.baseline.read_text()), out) else 1


if __name__ == "__main__":
    sys.exit(main())
