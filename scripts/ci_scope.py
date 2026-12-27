#!/usr/bin/env python3
"""Select verification from workspace dependencies, without resolving or building Cargo.

Run locally with `python3 scripts/ci_scope.py --base main` for changed packages,
or without --base to check the boundaries and select the whole workspace.
"""

import argparse
from dataclasses import dataclass, field
from functools import cache, partial
import json
from pathlib import Path
import re
import subprocess
import tomllib

from macos_only import left_out


@dataclass(frozen=True)
class Edge:
    """A normal or build dependency, as its manifest names it."""
    package: str
    optional: bool = False
    default_features: bool = True
    features: frozenset[str] = frozenset()


# The features a release build turns on, where a package has them: its
# defaults, and the Browser's engine (scripts/install-app.sh,
# scripts/package-windows.ps1).
SHIPPED = frozenset({"default", "cef"})


@dataclass(frozen=True)
class Package:
    directory: str
    dependencies: frozenset[str]
    # What its own build links: every edge but a dev-dependency.
    runtime: frozenset[str] = frozenset()
    # Its normal and build edges by the name its manifest gives each, and its
    # features, for what a release build links (`shipped`).
    edges: dict[str, Edge] = field(default_factory=dict)
    features: dict[str, list[str]] = field(default_factory=dict)
    # Files outside its folder that its sources embed, from the root.
    embeds: tuple[str, ...] = ()

    def reads(self, path: str) -> bool:
        """Whether a change to `path` changes what this package builds or tests."""
        return path.startswith((self.directory + "/", *self.embeds))

    @property
    def run(self) -> str:
        """The test run its class puts it in."""
        return next(run for folder, run in CLASSES.items() if self.directory.startswith(folder))


# Where a member's tests run, by its folder: Ferrite's crates on every
# platform, the vendored framework crates on Linux and macOS, in their own
# run with test features. The perf harness is in no test run: its one test is a
# perf run, and building it beside the crates would turn its features (test
# support, the headless window) on in their test builds. The checks
# type-check it. A member in no class fails, so a new kind of crate is
# placed on purpose.
CLASSES = {"crates/": "packages", "vendor/": "vendored", "scripts/bench/": "bench"}

# The vendored crates that build for one platform alone, and which: any other
# platform's build of one is empty.
PLATFORM_CRATES = {"gpui-pre-apple": "macOS", "gpui-pre-macos": "macOS", "gpui-pre-windows": "Windows"}

# A file a Rust source embeds or takes as a module, by its literal path or a
# `concat!`'s first piece. Each is relative to the source's folder.
EMBED = re.compile(r'(?:\binclude(?:_str|_bytes)?!\(\s*(?:concat!\(\s*)?|#\[path\s*=\s*)"([^"]+)"')


def embedded(root: Path, directory: Path) -> tuple[str, ...]:
    """The files outside `directory` that its Rust sources embed."""
    found = set()
    for source in directory.rglob("*.rs"):
        for literal in EMBED.findall(source.read_text(errors="replace")):
            target = (source.parent / literal).resolve()
            if target.is_relative_to(root) and not target.is_relative_to(directory):
                found.add(target.relative_to(root).as_posix())
    return tuple(sorted(found))


def workspace(root: Path) -> dict[str, Package]:
    root = root.resolve()
    manifest = tomllib.loads((root / "Cargo.toml").read_text())
    config = manifest["workspace"]
    inherited = config.get("dependencies", {})
    packages = {}
    excluded = {path.resolve() for pattern in config.get("exclude", []) for path in root.glob(pattern)}
    directories = set()
    for pattern in config["members"]:
        members = {path.resolve() for path in root.glob(pattern)} - excluded
        if not members:
            raise ValueError(f"Workspace member does not exist: {pattern}")
        directories.update(members)
    for directory in sorted(directories):
        data = tomllib.loads((directory / "Cargo.toml").read_text())
        name = data["package"]["name"]
        if not re.fullmatch(r"[A-Za-z0-9_-]+", name) or name in packages:
            raise ValueError(f"Invalid or duplicate workspace package: {name}")
        dependencies = set()
        runtime = set()
        edges = {}
        for table in [data, *data.get("target", {}).values()]:
            for kind in ("dependencies", "dev-dependencies", "build-dependencies"):
                for alias, value in table.get(kind, {}).items():
                    dependency_root = directory
                    if isinstance(value, dict) and value.get("workspace"):
                        value = inherited[alias]
                        dependency_root = root
                    if isinstance(value, dict) and "path" in value:
                        dependency_directory = (dependency_root / value["path"]).resolve()
                        if dependency_directory.is_relative_to(root) and dependency_directory not in directories:
                            relative = dependency_directory.relative_to(root).as_posix()
                            raise ValueError(
                                f"Untracked in-tree path dependency: {name} -> {alias} ({relative}). "
                                "Add its directory to workspace.members and remove any workspace.exclude "
                                "entry, or extend the selector to track it before using this dependency."
                            )
                    dependency = value.get("package", alias) if isinstance(value, dict) else alias
                    dependencies.add(dependency)
                    if kind != "dev-dependencies":
                        runtime.add(dependency)
                        spec = value if isinstance(value, dict) else {}
                        edge = edges.get(alias)
                        # A target table's edge and the plain one are one dependency.
                        edges[alias] = Edge(
                            dependency,
                            spec.get("optional", False) and (edge is None or edge.optional),
                            spec.get("default-features", True) or (edge is not None and edge.default_features),
                            frozenset(spec.get("features", [])) | (edge.features if edge else frozenset()),
                        )
        relative = directory.relative_to(root).as_posix()
        if not relative.startswith(tuple(CLASSES)):
            raise ValueError(f"Workspace member in no class: {name} ({relative}). Give its folder a class in CLASSES.")
        packages[name] = Package(relative, frozenset(dependencies), frozenset(runtime), edges, data.get("features", {}),
                                 embedded(root, directory))
    if not packages:
        raise ValueError("Workspace has no packages")
    return packages


# The window's crates. Each builds without the Server process, so an edit to
# the Server rebuilds no window code; their tests may still run a Server.
WINDOW_CHAIN = ("ferrite-client", "ferrite-ui", "ferrite-terminal", "ferrite-pane", "ferrite-frame", "ferrite-review",
                "ferrite-factory", "ferrite-tools", "ferrite-nav", "ferrite-settings", "ferrite-prs",
                "ferrite-cockpit")


def draws(dependency: str) -> bool:
    """Whether a crate is the GPUI stack's, which builds on a window system's libraries."""
    return dependency == "gpui" or dependency.startswith("gpui-")


def check_boundaries(packages: dict[str, Package]) -> None:
    for source in ("ferrite-core", "ferrite-engine", "ferrite-frame"):
        if source not in packages:
            raise ValueError(f"Required architectural boundary owner is missing: {source}")
    # Core draws nothing (ADR 0001), and `ferrited` runs where no window's
    # libraries are (ADR 0026).
    for source in ("ferrite-core", "ferrite-engine", "ferrite-client", "ferrite-server"):
        if source in packages:
            forbid(packages, source, draws, "dependencies")
    # The Server holds no window model (ADR 0049); its tests drive one.
    if "ferrite-server" in packages:
        forbid(packages, "ferrite-server", lambda name: name == "ferrite-client", "runtime")
    # The frame, the Review, the Factory's views, the tools, the nav, the
    # Settings views and the pull requests build and test without the Cockpit.
    for source in ("ferrite-frame", "ferrite-review", "ferrite-factory", "ferrite-tools", "ferrite-nav",
                   "ferrite-settings", "ferrite-prs"):
        if source in packages:
            forbid(packages, source, lambda name: name == "ferrite-cockpit", "dependencies")
    for source in WINDOW_CHAIN:
        if source in packages:
            forbid(packages, source, lambda name: name == "ferrite-server", "runtime")
            # A released window links no Engine (ADR 0049). Its tests, the
            # demo and the in-process fixture behind a feature may.
            forbid(packages, source, lambda name: name == "ferrite-engine", "shipped")


def forbid(packages: dict[str, Package], source: str, forbidden, edges: str) -> None:
    """Fail when `source` reaches a `forbidden` package over `edges`: every
    edge (`dependencies`), every edge but a dev-dependency (`runtime`), or
    what a release build links (`shipped`)."""
    pending = [((source,), SHIPPED)]
    visited = set()
    while pending:
        chain, features = pending.pop()
        name = chain[-1]
        if forbidden(name):
            raise ValueError(f"Forbidden dependency: {' -> '.join(chain)}")
        if (name, features) in visited or name not in packages:
            continue
        visited.add((name, features))
        if edges == "shipped":
            pending.extend(((*chain, dep), wanted) for dep, wanted in shipped(packages[name], features))
        else:
            pending.extend(((*chain, dep), features) for dep in sorted(getattr(packages[name], edges)))


def shipped(package: Package, requested: frozenset[str]) -> list[tuple[str, frozenset[str]]]:
    """What `package` links when built with the `requested` features, each
    with the features it is built with: its normal and build edges that are
    not optional or that a feature turns on (`dep:x`, `x/f` or `x`)."""
    on, enabled, asked = set(), set(), {}
    pending = [name for name in requested if name in package.features]
    while pending:
        name = pending.pop()
        if name in on:
            continue
        on.add(name)
        for item in package.features[name]:
            if item.startswith("dep:"):
                enabled.add(item[4:])
            elif "/" in item:
                alias, feature = item.split("/", 1)
                if not alias.endswith("?"):
                    enabled.add(alias)
                asked.setdefault(alias.rstrip("?"), set()).add(feature)
            elif item in package.features:
                pending.append(item)
            else:
                enabled.add(item)
    links = []
    for alias, edge in sorted(package.edges.items()):
        if edge.optional and alias not in enabled:
            continue
        wanted = edge.features | asked.get(alias, set()) | ({"default"} if edge.default_features else set())
        links.append((edge.package, frozenset(wanted)))
    return links


# What a path selects in ci.yml, beyond the members that read it. The checks
# are the builds and guards that are not tests.
SHARED = "shared input"  # every package and check, the vendored ones too
DEPENDENCIES = "dependency input"  # as a shared input, but the vendored crates only when `vendored_builds_change`
UNCLASSIFIED = "unclassified input"  # as a shared input
VENDORED = "read by a vendored crate"  # as vendored code: its dependants are not workspace edges
CHECKS = "checks input"  # the app build, visual-reference, CEF and raw-press checks, which both platforms run
WINDOWS = "Windows checks input"  # the guards that read text and the staging contract, which the Windows job alone runs
NOTHING = "no check here"
EVERYTHING = {SHARED, UNCLASSIFIED, VENDORED}
MACOS_JOB = {SHARED, UNCLASSIFIED, CHECKS}  # what the macOS job itself runs or reads, or may

# The first rule naming a path decides what it selects: a file, a folder
# (ending in "/"), or a file type at the root ("*.md"). A path no rule
# names and no member reads is unclassified.
RULES = (
    # Cargo's, the toolchain's and nextest's inputs, this workflow, and the
    # selector deciding what a change runs. Vendored members reach Ferrite
    # through crates.io packages such as gpui-kit, so their dependants are
    # not workspace edges.
    ("Cargo.toml", DEPENDENCIES), ("Cargo.lock", DEPENDENCIES),
    ("rust-toolchain", SHARED), ("rust-toolchain.toml", SHARED),
    (".cargo/", SHARED), (".config/", SHARED), ("vendor/", SHARED), (".github/workflows/ci.yml", SHARED),
    ("scripts/ci_scope.py", SHARED), ("scripts/macos_only.py", SHARED),
    # A script a check here runs, or one it reads or calls, selects that
    # check. Every script ci.yml names needs its own rule, since the folder
    # rule below selects nothing. Every test run reads the quarantine's
    # filter and ends in the JUnit summary.
    ("scripts/quarantine.py", SHARED), ("scripts/junit_summary.py", SHARED),
    ("scripts/typecheck.sh", CHECKS),
    ("scripts/check_raw_presses.py", CHECKS), ("scripts/raw-presses.json", CHECKS),
    ("scripts/check_tangle.py", WINDOWS), ("scripts/tangle.json", WINDOWS), ("scripts/check_crate_graph.py", WINDOWS),
    ("scripts/check_look_census.py", WINDOWS), ("scripts/look-census.json", WINDOWS),
    ("scripts/tests/windows-stage.ps1", WINDOWS), ("scripts/stage-windows.ps1", WINDOWS),
    ("scripts/copy-chromium-windows.ps1", WINDOWS),
    ("scripts/test_warm_worktree.py", WINDOWS), ("scripts/warm-worktree-windows.sh", WINDOWS),
    # The scope job runs its own tests for every change. Other workflows
    # select themselves by their paths, the packaged browser by
    # `browser_input`, and the release by its tag.
    ("scripts/", NOTHING), (".github/workflows/", NOTHING),
    ("docs/", NOTHING), ("skills/", NOTHING), ("*.md", NOTHING),
)


def rule(path: str) -> str | None:
    for pattern, selects in RULES:
        if pattern.endswith("/"):
            named = path.startswith(pattern)
        elif pattern.startswith("*"):
            named = "/" not in path and path.endswith(pattern[1:])
        else:
            named = path == pattern
        if named:
            return selects
    return None


def mac_specific(path: str, owners: set[str], selects: str | None, macos_code: bool) -> str | None:
    """Why a PR that changes `path`, of the members `owners`, needs the macOS
    job, or None. The Windows and Linux jobs run every other test and check a
    PR selects, and a push to main runs macOS for all of it."""
    for needed, why in (
        (selects in MACOS_JOB and not path.startswith("vendor/"), "the macOS job may read it"),
        (any(PLATFORM_CRATES.get(name) == "macOS" for name in owners), "only macOS builds this crate"),
        (path.endswith((".sh", ".plist", ".icns", ".metal", ".m", ".mm", ".swift", ".entitlements", ".applescript")),
         "no Windows test reads this kind of file"),
        # Whichever crate or line it is: which ones the Mac build alone has is not computed.
        (path.endswith(("Cargo.lock", "/Cargo.toml", "/build.rs")), "it can change the Mac build alone"),
        (macos_code, "no other job builds it or what reads it"),
    ):
        if needed:
            return why
    return None


# The packaged browser run (browser-window.yml) holds scarce macOS runners for
# most of an hour, so a PR runs it only for the inputs it alone sees whole:
# the Browser, the app crate, the GPUI stack, dependencies, the packaging
# scripts, and any line naming the `cef` or `browser-smoke` feature. ci.yml
# compiles both features on every PR, so a caller's change that breaks gated
# code fails there. Main runs the packaged browser after merges (a newer merge
# replaces a run still waiting) and every night.
BROWSER_FILES = {"Cargo.toml", "Cargo.lock", "rust-toolchain", "rust-toolchain.toml", ".github/workflows/browser-window.yml",
                 "scripts/ci_scope.py", "scripts/install-app.sh", "scripts/stage-windows.ps1", "scripts/copy-chromium-windows.ps1"}
BROWSER_INPUTS = ("vendor/", ".cargo/", "scripts/patches/", "crates/ferrite/", "crates/ferrite-pane/src/visual/",
                  "crates/ferrite-pane/src/annotation_editor")
CEF_GATE = re.compile(r'feature\s*=\s*"(cef|browser-smoke)"')


def browser_input(path: str) -> bool:
    return (path in BROWSER_FILES or path.startswith(BROWSER_INPUTS) or path.endswith("/Cargo.toml")
            or (path.startswith(("crates/", "scripts/")) and "browser" in path))


def with_dependants(packages: dict[str, Package], names: set[str]) -> set[str]:
    """`names` and every member that depends on one, itself or through others."""
    while True:
        expanded = names | {name for name, package in packages.items() if package.dependencies & names}
        if expanded == names:
            return names
        names = expanded


def linux_tested(packages: dict[str, Package]) -> set[str]:
    """The members whose tests Linux runs: Ferrite's crates that draw nothing,
    and the vendored crates that are no one platform's."""
    drawing = with_dependants(packages, {name for package in packages.values() for name in package.dependencies if draws(name)})
    return {name for name, package in packages.items()
            if package.run == "packages" and name not in drawing
            or package.run == "vendored" and name not in PLATFORM_CRATES}


def select(packages: dict[str, Package], paths: list[str], full: bool = False, browser: bool = False,
           macos: bool = False, vendored_builds: bool = True, macos_code: frozenset[str] = frozenset()) -> dict:
    """What ci.yml checks for a change to `paths`: on Windows always, on Linux
    the tests of the `linux_tested` members (`linux` and `linux_vendored`), and
    on macOS for a `full` run, for all that is selected (`macos`, a push to
    main) or for a Mac-specific change. `vendored_builds` is whether a changed
    Cargo.lock or root Cargo.toml changes what the vendored crates build from.
    `macos_code` are the paths whose change is in code that no other job
    builds, or in a file that only such code reads."""
    check_boundaries(packages)
    selected = set()
    inputs = {SHARED} if full or not paths else set()
    reasons = {"full run or unavailable change list"} if inputs else set()
    needs_macos = bool(inputs)
    for path in paths:
        owners = {name for name, package in packages.items() if package.reads(path)}
        selects = rule(path) or (None if owners else UNCLASSIFIED)
        if selects in (None, NOTHING) and any(packages[name].run == "vendored" for name in owners):
            selects = VENDORED
        if selects == DEPENDENCIES and vendored_builds:
            selects = SHARED
        selected.update(owners)
        reasons.update(f"changed member: {name}" for name in owners)
        if selects not in (None, NOTHING):
            inputs.add(selects)
            reasons.add(f"{selects}: {path}")
        if (owners or selects in MACOS_JOB | {DEPENDENCIES}) and (why := mac_specific(path, owners, selects, path in macos_code)):
            needs_macos = True
            reasons.add(f"macOS: {why}: {path}")
    # An input no rule knows may be one only the packaged run reads.
    browser = browser or not paths or UNCLASSIFIED in inputs or any(map(browser_input, paths))
    if inputs & EVERYTHING:
        selected = set(packages)
    elif DEPENDENCIES in inputs:
        selected = {name for name, package in packages.items() if package.run != "vendored"}
    else:
        selected = with_dependants(packages, selected)
    runs = {run: [] for run in CLASSES.values()}
    for name in sorted(selected):
        runs[packages[name].run].append(name)
    on_linux = linux_tested(packages)
    both = bool(selected) or CHECKS in inputs
    return {
        "browser": browser,
        "checks": both or WINDOWS in inputs,
        "macos": needs_macos or (macos and both),
        **runs,
        "linux": [name for name in runs["packages"] if name in on_linux],
        "linux_vendored": [name for name in runs["vendored"] if name in on_linux],
        "decisions": {name: name in selected for name in sorted(packages)},
        "reasons": sorted(reasons) or ["nothing this workflow checks changed"],
    }


def succeeds(root: Path, *args: str) -> bool:
    return subprocess.run(["git", *args], cwd=root, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0


def comparison(root: Path, head: str, base: str | None, checked: list[str]) -> str | None:
    """What to compare `head` with, or None to check everything. A PR's
    `base` must share history with `head`. A push to main takes the newest
    `checked` commit, whose run succeeded, that `head` descends from: a change
    whose run was cancelled or failed is checked again. A first push has none,
    and a forced one can leave them all behind."""
    if base:
        return base if succeeds(root, "merge-base", base, head) else None
    if not checked:
        return None
    tip = subprocess.run(["git", "rev-parse", f"{head}^{{commit}}"], cwd=root, check=True,
                         capture_output=True, text=True).stdout.strip()
    return next((commit for commit in checked
                 if commit != tip and succeeds(root, "merge-base", "--is-ancestor", commit, head)), None)


def changed_paths(root: Path, base: str, head: str) -> list[str]:
    result = subprocess.run(
        ["git", "diff", "--name-only", "--no-renames", "-z", f"{base}...{head}", "--"],
        cwd=root, check=True, stdout=subprocess.PIPE,
    )
    paths = result.stdout.decode().split("\0")
    return [path for path in paths if path]


def locked(lock: str, members: list[str]) -> set:
    """The Cargo.lock entries that `members` build from, each with the entries
    its dependencies resolve to."""
    entries = {}
    for entry in tomllib.loads(lock).get("package", []):
        entries.setdefault(entry["name"], []).append(entry)

    def identity(entry: dict) -> tuple:
        return tuple(entry.get(key) for key in ("name", "version", "source", "checksum"))

    def resolve(dependency: str) -> dict:
        # "name", then its version and "(source)" where the name alone is not one
        # entry. A git source is named without its commit.
        name, version, source, *_ = [*dependency.split(" "), "", ""]
        return next(entry for entry in entries[name]
                    if version in ("", entry["version"])
                    and source in ("", f"({entry.get('source', '').split('#')[0]})"))

    pending = [entry for name in members for entry in entries.get(name, []) if "source" not in entry]
    found = {}
    while pending:
        entry = pending.pop()
        if identity(entry) not in found:
            dependencies = [resolve(dependency) for dependency in entry.get("dependencies", [])]
            found[identity(entry)] = frozenset(map(identity, dependencies))
            pending.extend(dependencies)
    return set(found.items())


def fork(root: Path, base: str, head: str) -> str:
    return subprocess.run(["git", "merge-base", base, head], cwd=root, check=True, capture_output=True, text=True).stdout.strip()


def shown(root: Path, revision: str, path: str) -> str | None:
    result = subprocess.run(["git", "show", f"{revision}:{path}"], cwd=root, capture_output=True)
    return result.stdout.decode(errors="replace") if result.returncode == 0 else None


HUNK = re.compile(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@", re.MULTILINE)


def readers(root: Path, revision: str, path: str, folders: list[str]) -> dict[str, set[int]]:
    """The lines of Rust that name the file `path`, by source under `folders`.
    One a comment names does not count. A source may leave the ending out."""
    name, stem = re.escape(Path(path).name), re.escape(Path(path).stem)
    named = re.compile(rf'(?<![\w.-]){name}(?![\w-])|["/]{stem}"')
    found = {}
    result = subprocess.run(["git", "grep", "-nzF", "-e", Path(path).stem, revision, "--", *(f"{folder}/*.rs" for folder in folders)],
                            cwd=root, stdout=subprocess.PIPE)
    if result.returncode > 1:  # 1 is no match
        result.check_returncode()
    for hit in result.stdout.decode(errors="replace").splitlines():
        source, line, text = hit.split("\0", 2)
        if named.search(text) and not text.lstrip().startswith("//"):
            found.setdefault(source.removeprefix(f"{revision}:"), set()).add(int(line))
    return found


def changed_macos_code(root: Path, base: str, head: str, paths: list[str], packages: dict[str, Package]) -> frozenset[str]:
    """The `paths` whose diff adds or removes a line that no other job of a PR
    builds, since Windows leaves it out, and so does Linux or it tests no such
    crate. A file that is not Rust is one where each line that names it is."""
    revisions = {revision: cache(partial(shown, root, revision)) for revision in (fork(root, base, head), head)}
    on_linux = linux_tested(packages)

    def owners(path: str) -> set[str]:
        return {name for name, package in packages.items() if package.reads(path)}

    @cache
    def alone(path: str, revision: str) -> set[int]:
        return left_out(path, revisions[revision], linux=bool(owners(path)) and owners(path) <= on_linux)

    found = set()
    for path in paths:
        if not path.endswith(".rs"):
            folders = [packages[name].directory for name in owners(path)]
            for revision in revisions if folders else ():
                named = readers(root, revision, path, folders)
                if named and all(lines <= alone(source, revision) for source, lines in named.items()):
                    found.add(path)
            continue
        before, after = (alone(path, revision) for revision in revisions)
        if not before | after:
            continue
        diff = subprocess.run(["git", "diff", "--unified=0", "--no-renames", "--no-color", *revisions, "--", path],
                              cwd=root, check=True, stdout=subprocess.PIPE).stdout.decode(errors="replace")
        for hunk in HUNK.finditer(diff):
            for start, count, lines in ((hunk[1], hunk[2], before), (hunk[3], hunk[4], after)):
                if not lines.isdisjoint(range(int(start), int(start) + int(count or 1))):
                    found.add(path)
    return frozenset(found)


def vendored_builds_change(root: Path, base: str, head: str, packages: dict[str, Package]) -> bool:
    """Whether Cargo.lock or the root Cargo.toml changed in what the vendored
    crates build from: an entry they reach, or any setting of the manifest.
    A file missing on either side counts as a change."""
    revisions = (fork(root, base, head), head)
    locks = [shown(root, revision, "Cargo.lock") for revision in revisions]
    manifests = [shown(root, revision, "Cargo.toml") for revision in revisions]
    if None in locks + manifests:
        return True
    vendored = [name for name, package in packages.items() if package.run == "vendored"]
    return (tomllib.loads(manifests[0]) != tomllib.loads(manifests[1])
            or locked(locks[0], vendored) != locked(locks[1], vendored))


def changes_cef_gate(root: Path, base: str, head: str) -> bool:
    """Whether the diff adds or removes a line naming the `cef` or `browser-smoke` feature."""
    result = subprocess.run(
        ["git", "diff", "--unified=0", "--no-renames", "--no-color", f"{base}...{head}", "--"],
        cwd=root, check=True, stdout=subprocess.PIPE,
    )
    return any(line[:1] in "+-" and not line.startswith(("+++", "---")) and CEF_GATE.search(line)
               for line in result.stdout.decode(errors="replace").splitlines() if line)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[1])
    since = parser.add_mutually_exclusive_group()
    since.add_argument("--base", help="Compare against this Git revision's merge base")
    since.add_argument("--checked", nargs="*", default=[], metavar="COMMIT",
                       help="Commits whose run on main succeeded, newest first: compare against the first HEAD descends from")
    parser.add_argument("--head", default="HEAD")
    parser.add_argument("--full", action="store_true", help="Select every package and check, on both platforms")
    parser.add_argument("--macos", action="store_true", help="Run macOS for all that is selected, not only for a Mac-specific change")
    parser.add_argument("--browser", action="store_true", help="Select the packaged browser checks")
    parser.add_argument("--github-output", type=Path)
    args = parser.parse_args()
    if any(revision.startswith("-") for revision in [args.base or "", args.head, *args.checked]):
        parser.error("Git revisions cannot start with a dash")
    root = args.root.resolve()
    base = comparison(root, args.head, args.base, args.checked)
    paths = changed_paths(root, base, args.head) if base else []
    browser = args.browser or (bool(base) and changes_cef_gate(root, base, args.head))
    packages = workspace(root)
    result = select(packages, paths, full=args.full or not base, browser=browser, macos=args.macos,
                    vendored_builds=not base or vendored_builds_change(root, base, args.head, packages),
                    macos_code=changed_macos_code(root, base, args.head, paths, packages) if base else frozenset())
    print(json.dumps(result, indent=2))
    if args.github_output:
        with args.github_output.open("a") as output:
            for name in ("browser", "checks", "macos"):
                output.write(f"{name}={str(result[name]).lower()}\n")
            for name in ("packages", "linux", "vendored", "linux_vendored"):
                output.write(f"{name}={' '.join(result[name])}\n")


if __name__ == "__main__":
    main()
