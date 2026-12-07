#!/usr/bin/env python3
"""Drive an isolated headless Ferrite into each state of the look prototype and shoot it.

    scenes.py list
    scenes.py shoot  --out DIR [--only id,id] [--keep]
    scenes.py bounds --out FILE.json [--only id,id] [--also sel,sel] [--keep]
    scenes.py record --out DIR --motion NAME [--scale 20] [--frames 40]

`shoot` starts one fv run of this checkout (skills/verify-ferrite/scripts/fv),
seeds it, drives the window to each state with keys, clicks and CLI calls,
saves DIR/<state>.png (2880x1800, 1440x900 at 2x) and stops the run. A state
it cannot reach is listed in DIR/report.json with the reason. `bounds` drives
the same states and writes where each landmark selector was drawn, in window
points, with the selectors drawn in any state and the landmarks never drawn. `record` shoots a burst of frames of one motion (see MOTIONS).

Seeding, with no model and no network:

- A fake `claude` (fixtures/bin/claude) is put first on PATH for the run's
  Server, so every Thread runs it instead of Claude Code. It speaks the
  stream-json and control protocol in the shapes of the real captures in
  crates/ferrite-engine/tests/fixtures and plays one scripted turn per
  prompt from fixtures/turns.json: streamed text, thinking, tool steps with
  diffs, subagents, permission and question Decisions, elicitations,
  Ferrite's own next_steps tool, a TodoWrite plan, rate limits. A Thread started
  with LOOK_SCENE=<name> in its env gets that scene's version of a prompt.
  A turn can hold mid-step until scenes.py touches a signal file. A stand-in
  `codex` (fixtures/bin/codex) only answers --version: it outranks the
  installed Codex, so the model picker shows Ferrite's own Codex list. Both
  are linked from /tmp/ferrite-look/bin-<run> (on Windows, batch files in
  ~/ferrite-look/bin-<run>), the path Settings › About shows.
- The forge is the host's `gh` with a config of the run's own, which sends
  every request to a Unix socket scenes.py answers (forge.py; Windows has
  none, so there `gh` is signed out): the
  prototype's pull requests, and #566 on feat/one-token-set. Where it is
  served, the run's repo has its GitHub origin, so the main Thread's branch
  has the prototype's open pull request.
- The run's repo (Project 1, renamed Ferrite) gets a small Rust tree with a
  branch `feat/one-token-set` three commits ahead of main plus uncommitted
  edits, so Changes, Review and the @ menu have real content. Storefront,
  Infra and Docs are empty git repos registered as Projects.
- The Threads are started through the CLI (`thread start`, `agent prompt`),
  the user's own scripting path; windows features are driven through the
  window (`fv key/type/click`).

Everything is replayed identically on every run; only wall-clock times
(Worked for 3s, 4m ago) differ from the prototype's.

How the states are reached:

- STATES run in their listed order, grouped by scene: the main Thread is
  started once per scene (live, agents, attach, ends, approval, question,
  ...), and the one shown before is renamed to a SHELVED title and parked,
  so the sidebar, palette and board recents hold one main Thread.
- Before each state the popups left up are escaped and the panel goes back
  to Overview; `settle` puts back what a state changed for the shot.
- A Thread's toast is drawn only with the sidebar folded (cmd-b); with it
  open the sidebar row is the queue. Factory tasks are started with the
  board shown, so their alerts close themselves instead of covering later
  states.
- Opening the panel (alt-cmd-b) closes the details card as it goes, so the
  two are toggled in that order with a pause between.

`record` is the motion recipe: it plays the motion at FERRITE_MOTION_SCALE
times its length and shoots `window shot` back to back, writing the frames,
DIR/<motion>/frames.json (each frame's time, the capture and motion rates)
and DIR/<motion>/<motion>.mp4 cut back to the real timing with ffmpeg. Each
shot is one CLI round trip plus the headless clock's 60ms ticks, which caps
the capture rate; the scale buys the motion its frames.
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import forge

HERE = Path(__file__).resolve().parent
CHECKOUT = HERE.parent.parent
WINDOWS = sys.platform == "win32"
# fv on Windows is fv_windows.py: the run under %TEMP%, the CLI ferrite.exe
# and the keymap's ctrl where macOS has cmd (skills/verify-ferrite, "Windows").
FV = CHECKOUT / "skills" / "verify-ferrite" / "scripts" / ("fv_windows.py" if WINDOWS else "fv")
BINARY = CHECKOUT / "target" / "debug" / ("ferrite.exe" if WINDOWS else "ferrite")  # the CLI fv runs
TEMP = Path(tempfile.gettempdir()).resolve() if WINDOWS else Path("/tmp")
# The scratch a run keeps beside its fv run: signals, the fake CLIs, logs.
SCRATCH = Path.home() / "ferrite-look" if WINDOWS else Path("/tmp/ferrite-look")
FIXTURES = HERE / "fixtures"
SHOTS = CHECKOUT / "docs" / "design" / "look" / "shots"
PROTO_STATES = SCRATCH / "proto" / "states.json"

MAIN_TITLE = "One token set for every surface"
# The titles a main variant is parked under.
SHELVED = ["Sidebar row heights", "Corner radius audit", "Composer glass pass", "Menu timing pass",
           "Panel tab strip spacing", "Toast surface colour", "Settings sheet greys", "Scrollbar tint",
           "Chip heights", "Focus ring colour"]
MAIN_PROMPT = "Ferrite's colours and sizes are all over the place. Put every surface on one token set."

# Landmarks `bounds` reads in every state (window points). Rows are added per run.
LANDMARKS = [
    "nav-column", "nav-head", "nav-search", "nav-list", "nav-list-body", "nav-foot",
    "view-head", "view-title", "view-breadcrumb", "title-tools", "history-arrows",
    "content-card", "board", "stage", "transcript-prompt", "transcript-answer", "turn-fold", "transcript-tail", "next-steps",
    "composer-block", "composer-row", "composer-toolbar", "composer-footer", "composer-send", "composer-attach",
    "panel", "panel-head", "panel-tabs", "panel-body", "panel-context", "details-card",
    "question-island", "approval-prompt", "decision-actions", "find-bar", "palette", "settings-card",
    "context-menu", "mode-menu", "model-picker", "plan-usage-card", "choice-menu", "answer-menu",
    "decision-allow-menu", "composer-menu-drawer", "panel-tab-Overview", "panel-plus", "panel-maximize",
    "panel-environment", "decision-head", "approval-well",
    "question-choice-0-0", "question-choice-0-1", "decision-eyebrow", "lightbox", "review", "prs-board", "factory-board",
    "nav-undo-notice", "nav-hover-card", "empty-board", "start-hero", "draft-empty",
]


class Refused(Exception):
    pass


# --- one fv run


class Run:
    def __init__(self, run_id, extra_env=None):
        self.id = run_id
        self.root = TEMP / f"fv-{run_id}"
        self.repo = self.root / "repo"
        self.signals = SCRATCH / f"signals-{run_id}"
        # Links to the fake CLIs, so Settings › About names this path and
        # not the checkout's.
        self.bin = SCRATCH / f"bin-{run_id}"
        self.forge = forge.Forge(SCRATCH / f"gh-{run_id}")
        self.evidence = CHECKOUT / "target" / "verify-ferrite" / run_id
        env = dict(os.environ)
        for name in ("FERRITE_SOCKET", "FERRITE_THREAD_ID", "FERRITE_BIN"):
            env.pop(name, None)
        env["PATH"] = f"{self.bin}{os.pathsep}{env.get('PATH', '')}"
        env["LOOK_SIGNALS"] = str(self.signals)
        env["FERRITE_LOOK_LOG"] = str(SCRATCH / "logs" / f"{run_id}-fake.log")
        env["FV_RUN"] = run_id
        if not WINDOWS:
            env["SHELL"] = "/bin/zsh"
            env["ZDOTDIR"] = str(FIXTURES / "zsh")  # the Terminal tab's prompt and test run
        # The glyph art held where the prototype's shots catch it: New thread
        # and the board at t = 0.001s (a state on its own run may hold another).
        env["FERRITE_ART_TIME"] = "0.001"
        env.update(forge.env(self.forge.folder))
        env.update(extra_env or {})
        self.env = env
        self.launched = False

    def fv(self, *args, check=True):
        done = subprocess.run([sys.executable, str(FV), *map(str, args)], env=self.env, cwd=CHECKOUT,
                              capture_output=True, text=True)
        if done.returncode != 0 and not BINARY.exists():
            # scripts/reclaim-worktree-builds.py swaps an idle worktree's
            # target/debug for a fresh clone when the disk runs low. The run's
            # app keeps running; only the CLI is gone until the clone lands.
            deadline = time.monotonic() + 300
            while not BINARY.exists() and time.monotonic() < deadline:
                time.sleep(2)
            done = subprocess.run([sys.executable, str(FV), *map(str, args)], env=self.env, cwd=CHECKOUT,
                                  capture_output=True, text=True)
        if check and done.returncode != 0:
            raise Refused(f"fv {' '.join(map(str, args))[:160]}: {(done.stderr or done.stdout).strip()[:400]}")
        return done

    def launch(self):
        self.signals.mkdir(parents=True, exist_ok=True)
        Path(self.env["FERRITE_LOOK_LOG"]).parent.mkdir(parents=True, exist_ok=True)
        shutil.rmtree(self.bin, ignore_errors=True)
        self.bin.mkdir(parents=True)
        for cli in (FIXTURES / "bin").iterdir():
            if WINDOWS:
                # Windows runs a CLI by its extension: the fake claude through
                # this Python, the fake codex's one answer as a batch file.
                (self.bin / f"{cli.name}.cmd").write_text(windows_cli(cli))
            else:
                (self.bin / cli.name).symlink_to(cli)
        self.forge.start()
        started = time.monotonic()
        self.fv("launch", self.id)
        self.launched = True
        return time.monotonic() - started

    def stop(self):
        if self.launched:
            print(self.fv("stop", check=False).stdout.strip().splitlines()[-1:], file=sys.stderr)
            self.launched = False
        shutil.rmtree(self.signals, ignore_errors=True)
        shutil.rmtree(self.bin, ignore_errors=True)
        self.forge.stop()

    def cli(self, *args, check=True):
        done = self.fv("cli", "--", *args, check=check)
        line = (done.stdout or done.stderr).strip().splitlines()
        try:
            answer = json.loads(line[-1]) if line else {}
        except json.JSONDecodeError:  # fv itself failed, before the CLI answered
            raise Refused(f"fv cli -- {' '.join(map(str, args))[:120]}: {' '.join(line)[-400:]}")
        return answer.get("result", answer)

    # window

    def key(self, *keys):
        if WINDOWS:
            keys = tuple("-".join("ctrl" if part == "cmd" else part for part in key.split("-")) for key in keys)
        return self.cli("window", "key", "--", *keys)

    def type(self, text):
        return self.cli("window", "type", "--", text)

    def click(self, selector=None, x=None, y=None, right=False, double=False, command=False, check=True):
        args = ["window", "click"]
        if selector:
            args += ["--selector", selector]
        else:
            args += ["--x", round(x), "--y", round(y)]
        args += ["--right"] * right + ["--double"] * double + ["--command"] * command
        # A row still sliding into the list (or a panel opening) is drawn
        # clipped for a moment, longer on a slowed clock.
        deadline = time.monotonic() + 2.0 * self.slowed
        while True:
            try:
                return self.cli(*args, check=check)
            except Refused as why:
                if "out of sight" not in str(why) or time.monotonic() > deadline:
                    raise
                time.sleep(0.25)

    @property
    def slowed(self):
        """How many times slower than real the window's motion runs."""
        return float(self.env.get("FERRITE_MOTION_SCALE", "1"))

    def wait_motion(self, seconds):
        """Wait out a motion `seconds` long on the real clock."""
        time.sleep(seconds * self.slowed)

    def find(self, selector):
        answer = self.cli("window", "find", "--", selector, check=False)
        return answer if answer.get("answer") == "found" else None

    def text(self, selector):
        return self.cli("window", "text", "--", selector, check=False).get("lines")

    def wait(self, selector, gone=False, seconds=6.0):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            if (self.find(selector) is None) == gone:
                return True
            time.sleep(0.2)
        raise Refused(f"`{selector}` {'still drawn' if gone else 'never drawn'} after {seconds}s")

    def shot(self, path):
        path = Path(path).resolve()
        path.parent.mkdir(parents=True, exist_ok=True)
        tmp = path.with_suffix(".part.png")
        self.cli("window", "shot", tmp)
        tmp.replace(path)
        return path

    def signal(self, name):
        (self.signals / name).touch()


# --- what the run holds


class Look:
    """The run plus what was seeded into it, seeded lazily so `--only` works."""

    def __init__(self, run):
        self.run = run
        self.done = set()
        self.threads = {}  # title -> id
        self.mains = {}  # scene -> id
        self.shown = None  # the main variant on screen
        self.strips = set()  # Threads whose panel strip opens as the prototype's
        self.parked = 0  # main variants parked since
        self.projects = {}

    def once(self, name, fn):
        if name not in self.done:
            self.done.add(name)
            fn()

    # threads

    def start(self, title, project="Ferrite", prompt=None, scene="", focus=False, until="done", model="opus"):
        cwd = self.projects.get(project, self.run.repo)
        args = ["thread", "start", "--cwd", cwd, "--title", title, "--ready", "--timeout-ms", "30000",
                f"--args=--model", f"--args={model}", "--args=--effort", "--args=high"]
        if focus:
            args.append("--focus")
        if scene:
            args += ["--env", json.dumps({"LOOK_SCENE": scene})]
        tid = self.run.cli(*args)["thread"]["thread"]
        self.threads[title] = tid
        if prompt:
            self.prompt(tid, prompt, until)
        return tid

    def prompt(self, tid, text, until="done"):
        args = ["agent", "prompt", str(tid)]
        if until == "done":
            args += ["--wait", "--timeout-ms", "60000"]
        elif until:
            args += ["--until", until, "--timeout-ms", "30000"]
        self.run.cli(*args, "--", text)

    def held(self, name, seconds=30):
        """Wait until the fake's turn reached the hold `name` releases."""
        flag = self.run.signals / f"held-{name}"
        deadline = time.monotonic() + seconds
        while not flag.exists():
            if time.monotonic() > deadline:
                raise Refused(f"the turn never reached its hold {name}")
            time.sleep(0.2)
        time.sleep(0.5)

    def pin(self, tid):
        """Pin `tid` from its title's menu, as the operator does: the
        prototype draws the main Thread as the sidebar's first row, over the
        rows whose Decisions wait, and only a pin stands over those
        (`nav_state`). Its title menu then says Unpin, the app's word."""
        self.focus(tid)
        self.run.click("view-title")
        self.run.wait("context-menu")
        self.run.click("context-menu-row-1")  # Pin
        time.sleep(0.4)

    def focus(self, tid):
        self.run.cli("thread", "focus", str(tid))
        self.run.wait(f"view-thread-{tid}")

    def main(self, scene=""):
        """Show the main Thread as `scene` plays it: one Thread per scene,
        titled as the prototype's, the one shown before parked so the
        sidebar holds one. States run grouped by scene, so a scene is
        played once."""
        self.sidebar()
        if self.shown is not None and self.shown != scene:
            # Parked under a title of its own, so the palette and the
            # board's recents do not list the main title eight times.
            # Renamed first: a parked Thread refuses a rename.
            gone = self.mains[self.shown]
            self.run.cli("thread", "rename", str(gone), SHELVED[self.parked % len(SHELVED)])
            self.run.cli("thread", "close", str(gone))
            self.parked += 1
            self.shown = None
            self.mains.pop(scene, None)  # parked before: played again
        if scene not in self.mains:
            hold = {"live": "working", "agents": "working", "approval": "blocked", "question": "blocked",
                    "ends": None}
            tid = self.start(MAIN_TITLE, scene=scene, focus=True)
            self.mains[scene] = tid
            self.pin(tid)
            if scene == "attach":
                self.focus(tid)
                self.run.click("composer-block")
                self.run.cli("window", "attach", self.run.root / "attach" / "sidebar-before.png",
                             self.run.root / "attach" / "tokens-audit.md")
                self.run.type(MAIN_PROMPT)
                self.run.key("enter")
                self.run.cli("agent", "wait", str(tid), "--timeout-ms", "60000")
            elif scene == "ends":
                self.focus(tid)
                self.prompt(tid, "Put every surface on one token set.", "working")
                time.sleep(2.5)
                self.run.click("composer-block")
                self.run.key("escape")
                self.run.cli("agent", "wait", str(tid), "--timeout-ms", "20000")
                self.prompt(tid, "Try again, and run the nav tests this time.", "done")
                time.sleep(1.0)
            else:
                self.prompt(tid, MAIN_PROMPT, hold.get(scene, "done"))
                if scene in ("live", "agents"):
                    self.held(f"release-{scene}")
        self.shown = scene
        tid = self.mains[scene]
        if self.run.find(f"view-thread-{tid}") is None:
            self.focus(tid)
        self.nav_top()
        self.strip(tid)
        return tid

    def strip(self, tid):
        """The shown Thread's panel strip as the prototype opens it
        (`open:['overview','changes']`): Changes beside Overview, Overview
        shown. Once per Thread, before a state acts; the panel is left as
        it was and the pointer off the tab it pressed."""
        if tid in self.strips:
            return
        self.strips.add(tid)
        if self.run.find("panel-tab-Changes") is None:
            was_open = self.run.find("panel") is not None
            self.run.key("cmd-shift-d")
            self.run.wait("panel-tab-Changes")
            self.run.click("panel-tab-Overview")
            if not was_open:
                self.run.key("alt-cmd-b")
                self.run.wait_motion(0.8)
        pointer_off_nav(self)

    # chrome

    def nav_top(self):
        """The sidebar list back at its top. After a Thread opens it can rest
        part of a row down, the top row clipped under the search head (two
        runs in three), so the keyboard cursor goes to the first row and
        lets go."""
        body, frame = self.run.find("nav-list-body"), self.run.find("nav-list")
        if body and frame and body["y"] < frame["y"] - 0.5:
            for key in ("cmd-shift-e", "home", "escape"):
                self.run.key(key)
                time.sleep(0.2)

    def chrome(self, panel=True, details=False):
        """The side panel open and the details card closed, as the prototype
        draws a thread, unless the state says otherwise. The panel's tab is
        the state's: `prepare` puts it back on Overview."""
        if (self.run.find("panel") is not None) != panel:
            # Windows reads ctrl-alt as AltGr, so the chord never lands there.
            if WINDOWS:
                self.run.click("panel-toggle")
            else:
                self.run.key("alt-cmd-b")
            self.run.wait_motion(0.8)  # opening the panel closes the details card as it goes
        if (self.run.find("details-card") is not None) != details:
            self.run.key("cmd-shift-b")
            self.run.wait_motion(0.5)

    def hover_row(self, title, back_to=None):
        """The pointer resting on a sidebar row, the main Thread still shown:
        a click moves the pointer there (and opens that Thread), then the
        main Thread is brought back by the CLI without moving it."""
        tid = self.threads[title]
        self.run.click(f"nav-thread-{tid}")
        shown = back_to or self.mains[self.shown]
        self.run.cli("thread", "focus", str(shown))
        self.run.wait(f"view-thread-{shown}")
        self.run.wait(f"nav-snooze-{tid}")
        return tid

    # seeding

    def seed(self):
        self.once("repo", lambda: seed_repo(self))
        self.once("projects", lambda: seed_projects(self))
        self.once("attachments", lambda: seed_attachments(self))
        self.once("parked", lambda: seed_parked(self))

    def sidebar(self):
        self.seed()
        self.once("sidebar", lambda: seed_sidebar(self))
        # The prototype's Factory has Tasks that need you from its first
        # Thread on: the dot on the sidebar's board icon.
        self.once("factory-shown", lambda: factory_seeded(self))


def windows_cli(cli):
    """A fake CLI as a batch file Windows can run."""
    if cli.name == "codex":
        return '@if "%~1"=="--version" (echo codex-cli 0.999.0& exit /b 0)\n@exit /b 1\n'
    return f'@"{sys.executable}" "{cli}" %*\n'


def git(repo, *args):
    """What git said, `args` run in `repo`."""
    return subprocess.run(["git", "-C", str(repo), "-c", "user.name=Look", "-c", "user.email=look@localhost",
                           *args], check=True, capture_output=True, text=True).stdout.strip()


def theme(greys, corners):
    """theme.rs as the prototype's Review shows it: the surface greys, then
    the corner sizes."""
    lines = ["pub mod surface {"] + [f"    {g}" for g in greys] + ["}", "pub mod radius {"]
    lines += [f"    {c}" for c in corners] + ["}"]
    return "\n".join(lines) + "\n"


def seed_repo(look):
    """A Rust tree on main, then feat/one-token-set: three commits ahead and
    some edits left uncommitted, so Changes and Review have content."""
    repo = look.run.repo
    old_greys = ["pub const BLOCK: u32 = 0x262626;", "pub const ENV_STRIP: u32 = 0x262626;"]
    old_corners = ["pub const TIGHT: f32 = 2.0;", "pub const COMPOSER: f32 = 16.0;"]
    new_greys = ["pub const SUNKEN: Token = surface(1);", "pub const FLOAT: Token = surface(3);"]
    new_corners = ["pub const CONTROL: f32 = 6.0;"]
    files = {
        "crates/ferrite-ui/src/theme.rs": theme(old_greys, old_corners),
        "crates/ferrite-ui/src/theme_tests.rs": "use super::theme;\n\n#[test]\nfn four_surfaces() {}\n",
        "crates/ferrite-ui/assets/themes/dark.json": "{\"ground\": \"#171717\"}\n",
        "docs/design/the-look.md": "# The look\n\nDark only. Flat grey ground, near-white text.\n",
        "Cargo.toml": "[workspace]\nmembers = [\"crates/*\"]\n",
        "README.md": "# Ferrite\n\nA desktop app that runs coding agents as Threads.\n",
    }
    for name in ("card", "shelf", "list", "chrome"):
        files[f"crates/ferrite-nav/src/{name}.rs"] = "use gpui::rgb;\n\n" + "".join(
            f"pub fn part_{n}() -> u32 {{ rgb(0x2a2a2a) }}\n" for n in range(12 if name == "card" else 6))
    for path in ("crates/ferrite-pane/src/composer.rs", "crates/ferrite-panel/src/tabs.rs"):
        files[path] = "use gpui::rgb;\n\n" + "".join(
            f"pub fn part_{n}() -> u32 {{ rgb(0x1e1e1e) }}\n" for n in range(10))
    for path, text in files.items():
        (repo / path).parent.mkdir(parents=True, exist_ok=True)
        (repo / path).write_text(text)
    # The picture the main turn's third Read reads (`turns.json`).
    picture("sidebar-before.png", repo / "docs/design/sidebar-before.png")
    git(repo, "add", "-A")
    git(repo, "commit", "-q", "-m", "The look before the token set")
    git(repo, "checkout", "-q", "-b", "feat/one-token-set")
    (repo / "crates/ferrite-ui/src/theme.rs").write_text(theme(new_greys, new_corners))
    git(repo, "commit", "-qam", "Fold nine surface greys into four")
    path = repo / "crates/ferrite-nav/src/card.rs"
    path.write_text(path.read_text().replace("rgb(0x2a2a2a)", "theme::surface::SURFACE"))
    git(repo, "commit", "-qam", "Nav reads the surface tokens")
    path = repo / "crates/ferrite-pane/src/composer.rs"
    path.write_text(path.read_text().replace("rgb(0x1e1e1e)", "theme::surface::FLOAT"))
    git(repo, "commit", "-qam", "Composer reads the float surface")
    path = repo / "crates/ferrite-panel/src/tabs.rs"
    path.write_text(path.read_text().replace("rgb(0x1e1e1e)", "theme::surface::SUNKEN").replace("part_9", "tab_strip"))
    if look.run.forge.served:
        git(repo, "remote", "add", "origin", f"{forge.REPOSITORY}.git")
        forge.HEAD_OIDS["feat/one-token-set"] = git(repo, "rev-parse", "feat/one-token-set")


def seed_projects(look):
    run = look.run
    run.cli("project", "rename", "1", "Ferrite")
    look.projects["Ferrite"] = run.repo
    for name in ("Storefront", "Infra", "Docs"):
        path = run.root / name.lower()
        path.mkdir(exist_ok=True)
        (path / "README.md").write_text(f"# {name}\n")
        git(path, "init", "-q", "-b", "main")
        git(path, "add", "-A")
        git(path, "commit", "-q", "-m", "seed")
        run.cli("project", "open", "--cwd", path, "--label", name)
        look.projects[name] = path


# The pictures the prototype attaches and reads, cut from a shot: (left,
# top, right, bottom) of `thread.jpg`. The prototype draws each as the same
# landscape picture, a sidebar beside lines: the shot's sidebar and its
# transcript, and its transcript and its panel.
PICTURES = {"sidebar-before.png": (0, 72, 1440, 972), "panel-after.png": (1440, 72, 2880, 972)}


def picture(name, out):
    """`name` of `PICTURES`, written to `out` as a PNG at most 900px."""
    from PIL import Image
    image = Image.open(SHOTS / "thread.jpg").crop(PICTURES[name])
    image.thumbnail((900, 900))
    image.save(out, "PNG")


def seed_attachments(look):
    folder = look.run.root / "attach"
    folder.mkdir(exist_ok=True)
    for name in PICTURES:
        picture(name, folder / name)
    (folder / "tokens-audit.md").write_text("# Token audit\n\n9 greys, 5 corners, 6 row heights.\n")
    (folder / "radius-notes.md").write_text("# Radius notes\n\n6 controls, 8 cards, 12 panes.\n")
    (folder / "board.fig").write_bytes(b"FIG\x00look")


# The prototype's Parked count, the filler under the four the empty board
# lists as recent (its `recent`), parked last, the newest on top. The main
# variants the scenes park after (`Look.main`) count on from it.
PARKED_SHELF = 37
PARKED = [("Nightly backup restores to a fresh box", "Infra"), ("Panel tabs keep their order", "Ferrite"),
          ("Remote links guide", "Docs"), ("Find marks native text", "Ferrite")]
FILLER = [("Tooltip delay on the rail", "Ferrite"), ("Coupon codes stack", "Storefront"),
          ("Disk alert for the build host", "Infra"), ("Keyboard shortcuts page", "Docs"),
          ("Drag a tab to a new window", "Ferrite"), ("Gift card balance check", "Storefront"),
          ("Postgres minor upgrade", "Infra"), ("Changelog for 0.15", "Docs"),
          ("Composer history on arrow up", "Ferrite"), ("Shipping rates by zone", "Storefront"),
          ("Rotate the CI runner image", "Infra"), ("Install guide for Linux", "Docs"),
          ("Settings search ranks exact words", "Ferrite"), ("Wishlist sync across devices", "Storefront"),
          ("Log retention to 30 days", "Infra"), ("Glossary of Ferrite words", "Docs"),
          ("Bell sound per Project", "Ferrite"), ("Refund emails show the total", "Storefront"),
          ("DNS for the docs preview", "Infra"), ("Screenshots for the README", "Docs"),
          ("Minimap click lands mid-turn", "Ferrite"), ("Product page image zoom", "Storefront"),
          ("Backup bucket lifecycle", "Infra"), ("FAQ on remote machines", "Docs"),
          ("Thread export as Markdown", "Ferrite"), ("Cart badge counts bundles", "Storefront"),
          ("Swap file on the build host", "Infra"), ("Typos in the quick start", "Docs"),
          ("Panel width kept per Thread", "Ferrite"), ("Address autocomplete", "Storefront"),
          ("Staging TLS on the new box", "Infra"), ("Docs nav keeps its scroll", "Docs"),
          ("Usage ring rounds to a whole percent", "Ferrite")]

# The prototype's list under the main Thread (`needs()` and `recent` in
# docs/design/look/prototype.html), bottom row first: a Thread lands on top
# as its turn ends. "rest": stopped mid-turn, so no finish waits to be seen
# and the row is unmarked (a headless window never has the operator's focus,
# so a finish it shows is never seen); "done": the green dot; "blocked": a
# Decision waits, the amber dot. Decisions lead the list, the oldest request
# first, so the question (the prototype's second row) is asked first.
SIDEBAR = [
    ("Release 0.16 checklist", "Ferrite", "Walk the 0.16 release checklist.", "rest"),
    ("Search page loads in one request", "Storefront", "Load search results in one request.", "rest"),
    ("Nightly backup restores to a fresh box", "Infra", "Make the nightly backup restore to a fresh box.", "rest"),
    ("Panel tabs keep their order", "Ferrite", "Keep panel tabs in the order they were opened.", "rest"),
    ("Remote links guide", "Docs", "Write the remote links guide.", "rest"),
    ("Find marks native text", "Ferrite", "Make find mark native text.", "rest"),
    ("Rotate the staging deploy keys", "Infra", "Rotate the staging deploy keys.", "done"),
    ("Server::serve sleeps until a client wakes it", "Ferrite", "Make Server::serve sleep until a client wakes it.",
     "blocked"),
    ("Checkout keeps the cart on a failed card", "Storefront", "Keep the cart when a card payment fails.", "blocked"),
]
# The row the prototype hovers for Snooze and Park, and its done one.
HOVERED = SIDEBAR[-2][0]
DONE_ROW = SIDEBAR[-3]
# The Working shelf, bottom row first, each turn held mid-step. The
# prototype's last, a failed build, works here: a failed Thread rests in
# the list.
WORKING = [("Windows build on DirectX 11", "Ferrite"), ("Titler runs once per Thread", "Docs"),
           ("Copy a Project to mac-studio", "Ferrite"), ("Review slot resizes with the seam", "Ferrite")]
SNOOZED = [("Lightbox closes on Escape", "Ferrite"), ("Toast timing for a finish", "Storefront")]


def seed_parked(look):
    filler = FILLER[len(FILLER) - max(PARKED_SHELF - len(PARKED) - look.parked, 0):]
    with ThreadPoolExecutor(4) as pool:
        list(pool.map(lambda entry: park(look, *entry), filler))
    for title, project in PARKED:
        # A second apart: the board orders its recents by when each was last
        # used, kept to the second.
        time.sleep(1.1)
        park(look, title, project)


def park(look, title, project):
    tid = look.start(title, project, prompt="Make find mark native text.")
    look.run.cli("thread", "close", str(tid))


def seed_row(look, title, project, prompt, how, focus=False):
    if how != "rest":
        return look.start(title, project, prompt=prompt, until="blocked" if how == "blocked" else "done")
    tid = look.start(title, project, scene="rest", focus=focus)
    (look.run.signals / "held-hold").unlink(missing_ok=True)
    look.prompt(tid, prompt, "working")
    # Long enough on the Working shelf that the list notes it arrive back
    # when it stops, so the rows keep the order they were seeded in.
    look.held("hold")
    look.run.cli("thread", "stop", str(tid))
    look.run.cli("agent", "wait", str(tid), "--timeout-ms", "20000")
    time.sleep(1.0)
    return tid


def seed_sidebar(look):
    bottom = seed_row(look, *SIDEBAR[0], focus=True)
    look.focus(bottom)
    # Snooze two from their rows' strip, as the user does, while each is
    # the top row and in view.
    for title, project in SNOOZED:
        tid = look.start(title, project, prompt="Make find mark native text.")
        look.hover_row(title, back_to=bottom)
        look.run.click(f"nav-snooze-{tid}")
        look.run.wait("context-menu")
        look.run.click("context-menu-row-0")
        time.sleep(0.4)
    for title, project in WORKING:
        look.start(title, project, prompt="Keep working until stopped.", until="working")
    for row in SIDEBAR[1:]:
        seed_row(look, *row)


# --- states

STATES = {}
# The states shown only as the app opens: each runs on an app of its own,
# launched with these variables.
OWN_RUN = {}


def state(sid, note="", panel=True, env=None):
    def register(fn):
        STATES[sid] = (fn, note, panel)
        if env is not None:
            OWN_RUN[sid] = env
        return fn
    return register


class Skip(Exception):
    """A state the app has no way to show."""


@state("board", "The empty board: no open Thread, the parked ones as recent.", panel=False)
def s_board(look):
    look.seed()
    run = look.run
    if run.find("empty-board") is None and (run.find("start-hero") or run.find("draft-empty")):
        palette(look, "Discard draft")
    run.wait("empty-board", seconds=3)


@state("launch", "The launch screen the app opens on, its art held at the prototype's shot (4s in).",
       panel=False, env={"FERRITE_HEADLESS_LAUNCH": "1", "FERRITE_ART_TIME": "4"})
def s_launch(look):
    look.run.wait("launch-enter", seconds=10)
    time.sleep(2.0)  # Enter fades in 1.2s after the screen shows, over 0.6s


@state("tokens", "The prototype's token sheet.", panel=False)
def s_tokens(look):
    raise Skip("a page of the design doc (the token swatches), not a screen of the app")


@state("map", "The prototype's feature map.", panel=False)
def s_map(look):
    raise Skip("a page of the design doc (where each feature lives), not a screen of the app")


@state("live", "A turn mid-way: streamed text, Read steps, Editing theme.rs live.")
def s_live(look):
    look.main("live")


@state("live-working", "Same as live (the prototype's live screen 6s in).")
def s_live_working(look):
    look.main("live")


@state("steer", "Typing while a turn runs: the Steer state of the Composer.", panel=True)
def s_steer(look):
    look.main("live")
    look.run.click("composer-block")
    look.run.type("then run the nav tests")


@state("live-finished", "The live turn after it finished.")
def s_live_finished(look):
    tid = look.main("live")
    look.run.signal("release-live")
    look.run.cli("agent", "wait", str(tid), "--timeout-ms", "30000")


@state("agents", "Three subagents: one working, two done.")
def s_agents(look):
    look.main("agents")
    if look.run.find("agent-row-toolu_look_audit") is None:
        look.run.click("agent-step-title")
        look.run.wait("agent-row-toolu_look_audit")
        # The pointer rests left of the column, so the row is not drawn
        # hovered.
        row = look.run.find("agent-step-title")
        look.run.click(x=row["x"] - 60, y=row["y"] + row["height"] / 2)
        time.sleep(0.4)


@state("agent", "A subagent's own view, opened from its row.")
def s_agent(look):
    s_agents(look)
    look.run.click("agent-row-toolu_look_audit")
    time.sleep(0.6)


@state("rich", "A rich answer: inline code, a code block, a table.")
def s_rich(look):
    look.main("rich")


@state("pop-message", "The answer's menu, from its ⋯.")
def s_pop_message(look):
    look.main("rich")
    look.run.click("answer-more")
    look.run.wait("answer-menu")


@state("attach", "A prompt sent with an image and a file, more staged in the Composer.")
def s_attach(look):
    look.main("attach")
    run = look.run
    if run.find("pending-attachment-tray") is None and run.find("composer-attachments") is None:
        run.click("composer-block")
        run.cli("window", "attach", run.root / "attach" / "panel-after.png", run.root / "attach" / "radius-notes.md",
                run.root / "attach" / "board.fig")
        time.sleep(0.5)


@state("lightbox", "The Composer's staged image opened in the lightbox.")
def s_lightbox(look):
    s_attach(look)
    look.run.click("tray-image-0")
    look.run.wait("lightbox")
    time.sleep(0.6)


@state("ends", "A stopped turn, then a turn whose session ended.")
def s_ends(look):
    look.main("ends")


@state("approval", "A permission Decision for git push, a prompt queued behind it.")
def s_approval(look):
    look.main("approval")
    queue_message(look)


@state("pop-allow", "The menu beside Allow once.")
def s_pop_allow(look):
    tid = look.main("approval")
    queue_message(look)
    run = look.run
    for serial in range(0, 10):
        if run.find(f"request-more-{tid}-{serial}"):
            run.click(f"request-more-{tid}-{serial}")
            run.wait("decision-allow-menu")
            return
    raise Refused("no request-more-<thread>-<serial> drawn")


@state("question", "An AskUserQuestion Decision, a prompt queued behind it, its first option picked.")
def s_question(look):
    look.main("question")
    queue_message(look)
    look.run.click("question-choice-0-0")


def queue_message(look):
    run = look.run
    if any("then run the nav tests" in line for line in (run.text("composer-block") or [])):
        return
    if run.find("queued-0") or run.find("queued-1"):
        return
    run.click("composer-block")
    run.type("then run the nav tests")
    run.key("enter")
    time.sleep(0.5)


@state("thread", "A finished turn: fold, answer, next steps.")
def s_thread(look):
    look.main("")


@state("thread-nopanel", "The finished turn with the side panel closed.", panel=False)
def s_thread_nopanel(look):
    look.main("")


@state("steps", "The finished turn with its fold and its step group opened.")
def s_steps(look):
    look.main("")
    open_steps(look)


def open_steps(look):
    """The prototype's steps screen: the fold open, its third group (the
    commands and edits) open, and in it the second call, theme.rs's edit.
    `window find` answers the last element drawn under a selector, so the
    summary found is the third group's. Step rows are CTL_SM (24) apart,
    the open list S1 (2) under its summary; the pointer then rests left of
    the column, so no row is drawn hovered."""
    run = look.run
    if run.find("tool-group-summary") is None:
        run.click("turn-fold")
        time.sleep(0.5)
    last = run.find("tool-group-summary")
    if last is None:
        raise Refused("no step group drawn")
    middle = last["y"] + last["height"] / 2
    if run.find("tool-group-members") is None:
        run.click(x=last["x"] + 40, y=middle)
        time.sleep(0.5)
        run.wait("tool-group-members")
        run.click(x=last["x"] + 300, y=middle + 12 + 2 + 24 + 12)
        time.sleep(0.5)
    run.click(x=last["x"] - 60, y=middle)
    time.sleep(0.4)


def transcript_key(look, key):
    """Home, End or PageUp reach the transcript from an empty Composer."""
    look.run.click("composer-block")
    look.run.key(key)
    time.sleep(0.6)


@state("scroll-end", "The opened steps scrolled to the top: the Scroll-to-end pill.")
def s_scroll_end(look):
    look.main("")
    open_steps(look)
    # The prototype opens the thoughts and the reads too: the third
    # summary's row, then the two above it, bottom up so none moves.
    last = look.run.find("tool-group-summary")
    middle = last["y"] + last["height"] / 2
    for above in (1, 2):
        look.run.click(x=last["x"] + 40, y=middle - above * 24)
        time.sleep(0.5)
    look.run.click(x=last["x"] - 60, y=middle)
    transcript_key(look, "home")
    look.run.wait("scroll-to-end")


@state("cite-pill", "Text selected in the answer: the Cite pill.")
def s_cite_pill(look):
    look.main("")
    box = look.run.find("transcript-answer")
    if box is None:
        raise Refused("no transcript-answer drawn")
    # The prototype's drag: 8 into the paragraph, from its left edge over
    # six tenths of its width.
    x, y = int(box["x"]), int(box["y"] + 8)
    to = int(box["x"] + 0.6 * box["width"])
    look.run.cli("window", "drag", "--from-x", x + 1, "--from-y", y, "--to-x", to, "--to-y", y)
    look.run.wait("selection-reply")
    time.sleep(0.3)


@state("cite-pop", "The Cite pill pressed: its comment popover.")
def s_cite_pop(look):
    s_cite_pill(look)
    look.run.click("selection-reply-quote")
    look.run.wait("cite-comment-field")


@state("menu-slash", "The / menu.")
def s_menu_slash(look):
    look.main("")
    look.run.click("composer-block")
    look.run.type("/")
    look.run.wait("composer-menu-drawer")


@state("menu-at", "The @ menu filtered by 'the'.")
def s_menu_at(look):
    look.main("")
    look.run.click("composer-block")
    look.run.type("@the")
    look.run.wait("composer-menu-drawer")
    time.sleep(0.8)


@state("menu-skill", "The $ menu.")
def s_menu_skill(look):
    look.main("")
    look.run.click("composer-block")
    look.run.type("$")
    look.run.wait("composer-menu-drawer")


@state("details", "The Thread details card, its Context group shown as the prototype's is.")
def s_details(look):
    look.main("")
    if look.run.find("details-card") is None:
        look.run.key("cmd-shift-b")
        look.run.wait("details-card")
    if look.run.find("details-context") is None:
        look.run.click("details-choose")
        look.run.wait("context-menu")
        pick_row(look, "context-menu", "Context window")
        time.sleep(0.3)
    if look.run.find("context-menu") is not None:
        look.run.key("escape")  # shuts the menu, not the card
        time.sleep(0.3)


@state("find", "Find in the transcript: 'token'.")
def s_find(look):
    look.main("")
    look.run.key("cmd-f")
    look.run.wait("find-bar")
    look.run.type("token")
    # The prototype's find is on the answer's match, the work folded over
    # the rest; a step back from the prompt's lands there without opening
    # the work.
    look.run.key("shift-enter")
    time.sleep(0.4)


def review_open(look):
    # A Thread of its own: the comment the review states leave stays on
    # its Composer, away from the main Thread's.
    look.main("review")
    palette(look, "Review branch")
    look.run.wait("review-lines")
    time.sleep(0.8)


@state("review", "Review beside the Thread: the branch's diff, a comment on its first added line.", panel=False)
def s_review(look):
    review_open(look)
    # The prototype's open file is theme.rs, the last of the four here
    # (card.rs, composer.rs, tabs.rs, theme.rs): card.rs folds, theme.rs
    # opens, and under its row come its first line, the two greys removed,
    # then the first added line.
    look.run.click("review-line-0")
    time.sleep(0.3)
    look.run.click("review-line-3")
    time.sleep(0.3)
    look.run.click("review-line-7")
    look.run.key("c")
    look.run.wait("review-comment-field")
    look.run.type("Name these by job, not by depth.")
    look.run.key("enter")
    look.run.wait("review-comment")
    look.run.click("composer-block")
    time.sleep(0.4)


@state("review-bases", "Review's base picker.", panel=False)
def s_review_bases(look):
    review_open(look)
    look.run.key("shift-b")
    look.run.wait("review-bases")


@state("review-comment", "A comment being written on a Review line.", panel=False)
def s_review_comment(look):
    review_open(look)
    look.run.key("c")
    look.run.wait("review-comment-field")


@state("draft", "A new Thread's draft: 'What should we build in Ferrite?'.", panel=False)
def s_draft(look):
    look.main("")
    look.run.key("cmd-n")
    look.run.wait("start-hero")


@state("factory", "The Factory board of a Project.", panel=False)
def s_factory(look):
    factory_board(look)


def factory_board(look):
    look.main("")
    palette(look, "Factory: Storefront")
    look.run.wait("factory-board")
    if look.run.find("factory-tab-board"):
        look.run.click("factory-tab-board")
        time.sleep(0.4)


for _sid, _press, _landmark, _note in (
        ("factory-coordinator", "factory-tab-coordinator", "coordinator-surface", "the Coordinator tab"),
        ("factory-workflows", "factory-tab-workflows", "workflows-head", "the Workflows tab: its plan, build, test, ship"),
        ("factory-archive", "factory-archive", "factory-archive-list", "the Archive"),
        ("factory-new-task", "factory-new-task", "new-task-card", "the New task sheet"),
        ("factory-task", "factory-card-t-5", "task-panel", "a Task that asks a question, opened")):
    def _factory_driver(press, landmark):
        def driver(look):
            factory_board(look)
            look.run.click(press)
            look.run.wait(landmark)
            time.sleep(0.4)
        return driver
    state(_sid, f"The Factory: {_note}.", panel=False)(_factory_driver(_press, _landmark))


@state("prs", "The Pull requests board.", panel=False)
def s_prs(look):
    prs_board(look)


def prs_board(look):
    if not look.run.forge.served:
        raise Refused("no forge to list pull requests from (forge.py)")
    look.main("")
    # The foot's button opens the shown Thread's own pull request once it
    # has one, so the board is reached by its command.
    palette(look, "Pull requests")
    look.run.wait("prs-board")
    look.run.wait(f"prs-row-{forge.PULL_REQUESTS[-1][0]}")
    time.sleep(0.4)


@state("prs-open", "The Pull requests board's open pull request: #566, the prototype's (its panel's Pull request tab).",
       panel=False)
def s_prs_open(look):
    prs_board(look)
    look.run.click(f"prs-row-{forge.OPEN_PR}")
    look.run.wait("pr-checks")
    time.sleep(0.6)


@state("settings", "Settings › Connections.", panel=False)
def s_settings(look):
    look.main("")
    look.run.key("cmd-,")
    look.run.wait("settings-card")
    look.run.click("settings-page-connections")
    time.sleep(0.4)


@state("palette", "The command palette.")
def s_palette(look):
    look.main("")
    look.run.key("cmd-k")
    look.run.wait("palette")


@state("pop-attach", "The + menu.")
def s_pop_attach(look):
    look.main("")
    look.run.click("composer-attach")
    look.run.wait("choice-menu")


@state("pop-mode", "The permission mode menu.")
def s_pop_mode(look):
    tid = look.main("")
    look.run.click(f"mode-picker-{tid}")
    look.run.wait("mode-menu")


@state("pop-model", "The model picker.")
def s_pop_model(look):
    tid = look.main("")
    look.run.click(f"model-picker-{tid}")
    look.run.wait("model-picker")


@state("pop-usage", "The usage ring's card.")
def s_pop_usage(look):
    look.main("")
    look.run.click("plan-usage-ring")
    look.run.wait("plan-usage-card")


@state("pop-title", "The Thread's menu under its title.")
def s_pop_title(look):
    look.main("")
    look.run.click("view-title")
    look.run.wait("context-menu")


@state("pop-snooze", "Snooze on a hovered sidebar row.")
def s_pop_snooze(look):
    look.main("")
    tid = look.hover_row(HOVERED)
    look.run.click(f"nav-snooze-{tid}")
    look.run.wait("context-menu")


@state("nav-hover-card", "The sidebar row's hover card.", panel=False)
def s_nav_hover_card(look):
    look.main("")
    look.hover_row(HOVERED)
    look.run.wait("nav-hover-card")
    time.sleep(0.6)


@state("ctx-thread", "A sidebar row's context menu (right press).", panel=False)
def s_ctx_thread(look):
    look.main("")
    look.run.click(f"nav-thread-{look.threads[HOVERED]}", right=True)
    look.run.wait("context-menu")


@state("ctx-thread-sub", "A sidebar row's context menu, Open in's submenu beside it.", panel=False)
def s_ctx_thread_sub(look):
    look.main("")
    look.run.click(f"nav-thread-{look.threads[HOVERED]}", right=True)
    look.run.wait("context-menu")
    look.run.key("down")  # the cursor on Open in, the first row
    look.run.key("right")
    look.run.wait("context-submenu")


@state("ctx-parked", "The Parked shelf header's context menu (right press).", panel=False)
def s_ctx_parked(look):
    look.main("")
    look.run.click("nav-shelf-parked", right=True)
    look.run.wait("context-menu")


@state("ctx-filter", "The sidebar's Filter menu.", panel=False)
def s_ctx_filter(look):
    look.main("")
    look.run.click("nav-filter")
    look.run.wait("context-menu")


@state("ctx-factory", "The sidebar's Factory menu.", panel=False)
def s_ctx_factory(look):
    look.main("")
    look.run.click("nav-factory")
    look.run.wait("context-menu")


@state("ctx-pane", "The transcript's context menu.", panel=False)
def s_ctx_pane(look):
    look.main("")
    look.run.click("turn-fold", right=True)
    look.run.wait("context-menu")


# The two rows the multi-select states pick.
PICKED = (SIDEBAR[-1][0], SIDEBAR[-2][0])


@state("nav-multiselect", "Two sidebar rows picked with ⌘-press.", panel=False)
def s_nav_multiselect(look):
    look.main("")
    for title in PICKED:
        look.run.click(f"nav-thread-{look.threads[title]}", command=True)
    pointer_off_nav(look)  # or the row's hover card covers the pick


@state("ctx-multiselect", "The context menu on two picked sidebar rows: Park (2).", panel=False)
def s_ctx_multiselect(look):
    look.main("")
    for title in PICKED:
        look.run.click(f"nav-thread-{look.threads[title]}", command=True)
    look.run.click(f"nav-thread-{look.threads[PICKED[-1]]}", right=True)
    look.run.wait("context-menu")


def pointer_off_nav(look):
    """The pointer off the sidebar's rows. There is no pointer move verb, so
    it is pressed on the empty stage above the Composer."""
    composer = look.run.find("composer-block")
    look.run.click(x=composer["x"] + 40, y=composer["y"] - 60)
    look.run.wait("nav-hover-card", gone=True)
    time.sleep(0.4)


@state("rename", "Renaming the title in place.", panel=False)
def s_rename(look):
    look.main("")
    look.run.click("view-title", double=True)
    look.run.wait("rename-field")


@state("rename-row", "Renaming a sidebar row's title in place, from its menu.", panel=False)
def s_rename_row(look):
    look.main("")
    look.run.click(f"nav-thread-{look.mains[look.shown]}", right=True)
    look.run.wait("context-menu")
    look.run.key("r")
    look.run.wait("rename-field")


@state("panel-tab-menu", "A side panel tab's menu (right press).")
def s_panel_tab_menu(look):
    look.main("")
    look.chrome(panel=True)
    look.run.click("panel-tab-Overview", right=True)
    look.run.wait("context-menu")


@state("pop-add", "The side panel's + menu.")
def s_pop_add(look):
    look.main("")
    look.chrome(panel=True)
    look.run.click("panel-plus")
    look.run.wait("context-menu")


@state("panel-maximized", "The side panel maximised.")
def s_panel_maximized(look):
    look.main("")
    look.chrome(panel=True)
    look.run.click("panel-maximize")
    time.sleep(0.6)


for _tab, _key, _note in (("tab-changes", "cmd-shift-d", "Changes"), ("tab-files", "cmd-shift-f", "Files")):
    def _make(key):
        def driver(look):
            look.main("")
            look.run.key(key)
            time.sleep(1.2)
            if key == "cmd-shift-f":  # the prototype's Files shows one file open beside the tree
                look.run.click("files-row-0")
                time.sleep(0.6)
                look.run.click("files-row-1")
                time.sleep(0.6)
                look.run.click("files-row-2")
                time.sleep(0.6)
                look.run.click("files-row-3")
                time.sleep(1.0)
        return driver
    state(_tab, f"The side panel's {_note} tab.")(_make(_key))


@state("tab-terminal", "The side panel's Terminal tab after the prototype's test run.")
def s_tab_terminal(look):
    # Its shell reads fixtures/zsh/.zshrc (ZDOTDIR): no user or host in the
    # prompt, and a `cargo nextest` that prints the prototype's summary.
    look.main("")
    look.run.key("cmd-j")
    time.sleep(1.5)
    look.run.type("cargo nextest run -p ferrite-ui")
    look.run.key("enter")
    time.sleep(1.0)


# The prototype's side chat: one quick question, answered.
SIDE_QUESTION = "Why three corners and not two?"
SIDE_ANSWER = "Controls, cards and panes nest inside each other, so each needs its own size."


@state("tab-side", "The side panel's Side chat tab, a quick question answered.")
def s_tab_side(look):
    # A scene of its own: the fork leaves a "forked into a new Thread" row
    # in the main transcript, which later states must not show.
    surface(look, "Side chat", scene="side")
    look.run.click("side-chat-composer")
    look.run.type(SIDE_QUESTION)
    look.run.key("enter")
    deadline = time.monotonic() + 30
    while SIDE_ANSWER not in " ".join(look.run.text("side-chat") or []):
        if time.monotonic() > deadline:
            raise Refused("the side chat's answer never came")
        time.sleep(0.3)
    pointer_off_nav(look)


@state("tab-background", "The side panel's Background tab: two commands running, two finished.")
def s_tab_background(look):
    side_thread(look, "Dev server", "Start the dev server.", until=None)
    look.run.wait("background-details", seconds=20)
    look.chrome(panel=True)
    look.run.click("panel-plus")
    look.run.wait("context-menu")
    pick_row(look, "context-menu", "Background")
    # The pick leaves the pointer over a Finished row.
    pointer_off_nav(look)


@state("tab-browser", "The side panel's Browser tab (CEF is off headless).")
def s_tab_browser(look):
    surface(look, "Browser")


@state("tab-pr", "The side panel's Pull request tab.")
def s_tab_pr(look):
    surface(look, "Pull request")
    if look.run.find("context-menu"):  # the row is greyed out and the menu stays
        raise Refused("Pull request is greyed out in the + menu: the branch has no pull request, and the run "
                      "has no GitHub remote or gh to find one")


def surface(look, name, scene=""):
    look.main(scene)
    look.chrome(panel=True)
    look.run.click("panel-plus")
    look.run.wait("context-menu")
    pick_row(look, "context-menu", name)
    time.sleep(1.0)


def pick_row(look, menu, label):
    lines = look.run.text(menu) or []
    for n in range(0, 20):
        row = look.run.text(f"{menu}-row-{n}")
        if row is None:
            break
        if any(label.lower() in line.lower() for line in row):
            look.run.click(f"{menu}-row-{n}")
            return
    raise Refused(f"no `{label}` row in {menu}: {lines}")


def palette(look, command):
    look.run.key("cmd-k")
    look.run.wait("palette")
    look.run.type(command)
    time.sleep(0.4)
    look.run.key("enter")
    time.sleep(0.5)


@state("plan-card", "The plan card of a Thread that made a plan (palette: Show plan).", panel=False)
def s_plan_card(look):
    side_thread(look, "Plan the corner sizes", "Plan the corner sizes, then fold them.")
    palette(look, "Show plan")
    look.run.wait("plan-card")


def side_thread(look, title, prompt, until="done", project="Ferrite"):
    """A Thread of its own for one state, shown."""
    look.sidebar()
    tid = look.threads.get(title) or look.start(title, project, focus=True, prompt=prompt, until=until)
    look.focus(tid)
    look.nav_top()
    look.strip(tid)
    return tid


@state("session-card", "The session controls card (palette: Background tasks).", panel=False)
def s_session_card(look):
    look.main("")
    palette(look, "Background tasks")
    look.run.wait("session-controls-card")


@state("shortcuts", "The keyboard shortcuts sheet.", panel=False)
def s_shortcuts(look):
    look.main("")
    look.run.key("cmd-/")
    look.run.wait("shortcuts-sheet")


@state("new-project", "The Project card creating a Project.", panel=False)
def s_new_project(look):
    look.main("")
    look.run.click("nav-add-project")
    look.run.wait("project-editor-card")


@state("import-picker", "The session import picker (palette: Import a session).", panel=False)
def s_import_picker(look):
    look.main("")
    palette(look, "Import a session")
    time.sleep(0.6)


@state("palette-empty", "The palette with nothing matching.", panel=False)
def s_palette_empty(look):
    look.main("")
    look.run.key("cmd-k")
    look.run.wait("palette")
    look.run.type("zzzz no such thing")
    look.run.wait("palette-empty")


for _page in ("new-threads", "permissions", "behaviour", "notifications", "server", "labs", "projects", "about"):
    def _page_driver(page):
        def driver(look):
            look.main("")
            look.run.key("cmd-,")
            look.run.wait("settings-card")
            look.run.click(f"settings-page-{page}")
            time.sleep(0.4)
        return driver
    state(f"settings-{_page}", f"Settings › {_page}.", panel=False)(_page_driver(_page))


def connections_add(look, mode="remote"):
    """Settings › Connections with its pairing dialog up, reaching by `mode`."""
    look.main("")
    look.run.key("cmd-,")
    look.run.wait("settings-card")
    look.run.click("settings-page-connections")
    look.run.click("connection-add")
    look.run.wait("connection-dialog")
    look.run.click(f"connection-mode-{mode}")
    # The pointer off the card it chose, onto the dialog's title.
    dialog = look.run.find("connection-dialog")
    look.run.click(x=dialog["x"] + 40, y=dialog["y"] + 20)
    time.sleep(0.4)


@state("settings-connection-add", "Settings › Connections › Add, by remote link.", panel=False)
def s_settings_connection_add(look):
    connections_add(look)


@state("settings-connection-add-ssh", "Settings › Connections › Add, by SSH.", panel=False)
def s_settings_connection_add_ssh(look):
    connections_add(look, "ssh")


@state("settings-project-remove", "Settings › Projects asking before it removes a Project.", panel=False)
def s_settings_project_remove(look):
    look.main("")
    look.run.key("cmd-,")
    look.run.wait("settings-card")
    look.run.click("settings-page-projects")
    look.run.click("project-remove-1")
    look.run.wait("project-confirm-1")
    time.sleep(0.4)


@state("project-editor", "The Project card editing a Project (palette: Edit project Ferrite).", panel=False)
def s_project_editor(look):
    look.main("")
    palette(look, "Edit project Ferrite")
    look.run.wait("project-editor-card")
    time.sleep(0.4)


@state("settings-connection-error", "The pairing dialog refusing an empty host.", panel=False)
def s_settings_connection_error(look):
    connections_add(look)
    look.run.click("connection-submit")
    look.run.wait("connection-error")
    time.sleep(0.4)


@state("toast", "A done toast: another Thread finished while this one is shown (sidebar folded).", panel=False)
def s_toast(look):
    look.main("")
    fold_sidebar(look)
    title, _, prompt, _ = DONE_ROW
    tid = look.threads[title]
    look.prompt(tid, prompt, "done")
    look.run.wait(f"toast-{tid}", seconds=6)


@state("toast-needs-you", "A needs-you toast: a Thread not shown asks permission (sidebar folded).",
       panel=False)
def s_toast_needs_you(look):
    look.main("")
    fold_sidebar(look)
    tid = look.start("Renew the staging certificate", "Infra", prompt="Rotate the staging certificates.",
                     until="blocked")
    look.run.wait(f"toast-{tid}", seconds=6)


def fold_sidebar(look):
    """A Thread's toast is drawn only with the sidebar folded: open, its
    row is the queue."""
    if look.run.find("nav-column"):
        look.run.key("cmd-b")
        time.sleep(0.5)


@state("plan-request", "A plan approval card.")
def s_plan_request(look):
    request_thread(look, "Plan the settings move", "Plan the move of settings and sheets onto the token set.")


@state("form-request", "An MCP form request card.")
def s_form_request(look):
    request_thread(look, "Open the corner issue", "Open an issue for the corner sizes.")


@state("link-request", "A browser-link request card.")
def s_link_request(look):
    request_thread(look, "Read the Linear issue", "Read the Linear issue for the token set.")


def request_thread(look, title, prompt):
    side_thread(look, title, prompt, until="blocked")
    look.run.wait("question-island")


@state("background-dialog", "Background work: a dev server running.", panel=False)
def s_background_dialog(look):
    # The background job keeps the Thread working, so the turn is not waited on.
    side_thread(look, "Dev server", "Start the dev server.", until=None)
    look.run.wait("background-details", seconds=20)
    look.run.click("background-details")
    look.run.wait("background-dialog")


@state("shelf-parked", "The sidebar's Parked shelf opened.")
def s_shelf_parked(look):
    look.main("")
    # The shelf sits below the fold of a full sidebar: reach it with the
    # sidebar's own keys (focus it, End, open, End).
    for key in ("cmd-shift-e", "end", "enter", "end"):
        look.run.key(key)
        time.sleep(0.4)
    look.run.wait("nav-shelf-parked")


@state("drop-files", "Files dragged over the window: the drop sheet.")
def s_drop_files(look):
    raise Skip("an external file drag cannot be made headless: `window drag` moves the window's own pointer "
               "and carries no paths (smallest change: a `window drop --hover <paths>` verb that sends "
               "FileDropEvent::Entered/Pending)")


@state("update-notice", "The nav foot's Restart to update notice.")
def s_update_notice(look):
    raise Skip("a development build never updates (ferrite_update::enabled is false when DEV); smallest change: "
               "a debug-only env var that puts ferrite_update's state at Ready { version }")


@state("parked-undo", "Park on a hovered row, the Undo notice up.")
def s_parked_undo(look):
    look.main("")
    tid = look.hover_row(HOVERED)
    look.run.click(f"nav-park-{tid}")
    look.run.wait("nav-undo-notice")


@state("ghost-text", "Suggest follow-up prompts on: the prediction in an empty Composer.")
def s_ghost_text(look):
    look.sidebar()
    if "ghost" not in look.mains:
        toggle_suggestions(look)
    look.main("ghost")
    look.run.click("composer-block")
    time.sleep(0.6)


def toggle_suggestions(look):
    """Settings › Suggest follow-up prompts, flipped."""
    run = look.run
    run.key("cmd-,")
    run.wait("settings-card")
    run.click("settings-page-behaviour")
    run.wait("settings-placeholder-suggestions")
    run.click("settings-placeholder-suggestions")
    time.sleep(0.4)
    run.key("escape")
    run.wait("settings-card", gone=True)


@state("allowance-warning", "The 5-hour allowance crossing the 80% warning.", panel=False)
def s_allowance_warning(look):
    look.main(look.shown or "")
    if "Usage check" not in look.threads:
        look.start("Usage check", "Ferrite", prompt="Check the usage.")
    time.sleep(1.0)


# The prototype's Workflow, its Steps the cards' chips. Each Step's
# instructions are what tells the fake agent (fixtures/turns.json) which
# Step a Worker is on.
FACTORY_STEPS = (
    ("plan", "Plan the change: what moves and what proves it."),
    ("build", "Build what the plan says."),
    ("test", "Run the tests and fix what fails."),
    ("ship", "Open the pull request and report its head."),
)


def seed_workflow(run, pid):
    """The Storefront's Workflow, plan → build → test → ship, saved: a
    shipped Task is Ready to approve."""
    wid = run.cli("workflow", "create", "--name", "Ship a change", "--project", pid)["workflow"]["id"]
    steps = [run.cli("workflow", "get", wid)["workflow"]["draft"]["steps"][0]["id"]]
    for _ in FACTORY_STEPS[1:]:
        steps.append(run.cli("step", "add", wid)["step"])
    for (name, instructions), step in zip(FACTORY_STEPS, steps):
        last = step == steps[-1]
        run.cli("step", "edit", wid, step, "--name", name, "--instructions", instructions,
                "--model", "opus", "--effort", "high", "--on-finished", "approval" if last else "next", "--on-unable", "human")
    run.cli("workflow", "save", wid)
    return wid, dict(zip(steps, (name for name, _ in FACTORY_STEPS)))


def factory_until(run, pid, done, what, seconds=150):
    """Wait until `done(tasks)` holds of the Project's Tasks, each as
    (status, Step name)."""
    deadline = time.time() + seconds
    while True:
        tasks = run.cli("task", "list", "--project", pid)["tasks"]
        board = {t["title"]: (t["status"], t.get("step")) for t in tasks}
        if done(board):
            return board
        if time.time() > deadline:
            raise Refused(f"the Factory never reached {what}: {board}")
        time.sleep(1.0)


def factory_seeded(look):
    """The Factory's Tasks, started with its board shown: a Task that needs
    you toasts only in passing, so no toast is left over every later
    state."""
    palette(look, "Factory: Storefront")
    look.run.wait("factory-board")
    seed_factory(look)


def seed_factory(look):
    """The prototype's board, run through the Storefront's Workflow two at
    work at once (Settings › Behaviour): the Tasks that ship, ask or give up
    go first and free their places; three of the shipped are approved; then
    two hold Working at their Steps and the last three wait in Queued, one
    of them sent on to build."""
    def build():
        run = look.run
        project = run.cli("project", "list")["projects"]
        pid = next(p["id"] for p in project if p["label"] == "Storefront")
        run.key("cmd-,")
        run.wait("settings-card")
        run.click("settings-page-behaviour")
        run.click("settings-factory-limit-0")
        run.key("escape")
        wid, names = seed_workflow(run, pid)
        started = {}

        def start(*titles):
            for title in titles:
                started[title] = run.cli("task", "start", title, "--project", pid, "--workflow", wid)["task"]["id"]

        def at(board, title, status, step):
            return board.get(title) is not None and board[title][0] == status and names.get(board[title][1]) == step

        start("Upgrade Postgres to 18", "Session import picker", "Allowance warning at 80%",
              "Mermaid diagrams draw on screen", "Which currency for refunds?", "Push to the release branch",
              "Checkout keeps the cart", "Toast timing for a finish")
        shipped = ("Session import picker", "Allowance warning at 80%", "Mermaid diagrams draw on screen",
                   "Checkout keeps the cart", "Toast timing for a finish")
        factory_until(run, pid, lambda board: all(at(board, t, "approval", "ship") for t in shipped)
                      and at(board, "Which currency for refunds?", "needs_human", "plan")
                      and at(board, "Push to the release branch", "needs_human", "ship")
                      and at(board, "Upgrade Postgres to 18", "needs_human", "build"), "its shipped and asking Tasks")
        for title in shipped[:3]:
            run.cli("task", "approve", started[title])
        # Unable to go on, it waits on you; stopped, it is the Stopped lane's.
        run.cli("task", "stop", started["Upgrade Postgres to 18"])
        start("Rate limit the sign-in route", "Lightbox closes on Escape")
        factory_until(run, pid, lambda board: at(board, "Rate limit the sign-in route", "working", "build")
                      and at(board, "Lightbox closes on Escape", "working", "test"), "two at work")
        start("Tax rounding in the invoice PDF", "Empty state for search", "Nav rail folds at 208px")
        run.cli("task", "redirect", started["Nav rail folds at 208px"], next(s for s, n in names.items() if n == "build"))
        factory_until(run, pid, lambda board: at(board, "Nav rail folds at 208px", "queued", "build")
                      and all(board[t][0] == "completed" for t in shipped[:3])
                      and board["Upgrade Postgres to 18"][0] == "stopped", "the prototype's board")
    look.once("factory", build)


# --- runner


def proto_ids():
    for path in (PROTO_STATES, HERE / "states.json"):
        if path.exists():
            data = json.loads(path.read_text())
            return [s["id"] for s in data.get("states", data if isinstance(data, list) else [])], path
    return [], None


def chosen(only):
    ids = list(STATES)
    if only:
        wanted = [s.strip() for s in only.split(",") if s.strip()]
        unknown = [s for s in wanted if s not in STATES]
        if unknown:
            raise SystemExit(f"unknown state ids: {', '.join(unknown)}; `scenes.py list` names them")
        ids = [s for s in ids if s in wanted]
    return ids


def each_state(args, act):
    run = Run(args.run or f"look{time.strftime('%H%M%S')}")
    look = Look(run)
    report = {"run": run.id, "states": {}}
    try:
        report["launch_seconds"] = round(run.launch(), 1)
        for sid in chosen(args.only):
            started = time.monotonic()
            try:
                fn, note, panel = STATES[sid]
                if sid in OWN_RUN:
                    alone = Run(f"{run.id}-{sid}", OWN_RUN[sid])
                    try:
                        alone.launch()
                        fn(Look(alone))
                        act(Look(alone), sid)
                    finally:
                        alone.stop()
                    report["states"][sid] = {"ok": True, "note": note}
                    continue
                prepare(look, sid, panel)
                fn(look)
                time.sleep(0.4)
                act(look, sid)
                report["states"][sid] = {"ok": True, "note": note}
            except Skip as why:
                report["states"][sid] = {"ok": False, "skip": True, "why": str(why)}
            except (Refused, KeyError, StopIteration) as why:
                report["states"][sid] = {"ok": False, "why": f"{type(why).__name__}: {why}"}
                try:  # what the window showed instead, for the report's reader
                    out = Path(args.out)
                    run.shot((out if args.command == "shoot" else out.parent) / "failed" / f"{sid}.png")
                except Refused:
                    pass
            finally:
                state = report["states"].setdefault(sid, {"ok": False, "why": "the harness failed here"})
                state["seconds"] = round(time.monotonic() - started, 1)
                print(f"{sid:20} {'ok' if state['ok'] else 'NOT REACHED'} {state.get('why', '')[:140]}",
                      file=sys.stderr)
                try:
                    if sid not in OWN_RUN:
                        settle(look, sid)
                except (Refused, KeyError) as why:
                    print(f"{sid:20} settle: {why}", file=sys.stderr)
    finally:
        if args.keep:
            print(f"kept: export FV_RUN={run.id}", file=sys.stderr)
        else:
            run.stop()
    return report


def prepare(look, sid, panel):
    """Every state starts from the shown Thread with no popup up: Escape
    closes popups and sheets; a running turn is never sent one with nothing
    up, since Escape there stops it."""
    run = look.run
    if not look.done:
        return
    if sid in ("board", "launch"):
        return
    for _ in range(3):
        up = [s for s in ("context-menu", "palette", "settings-card", "lightbox", "find-bar", "mode-menu",
                          "model-picker", "plan-usage-card", "choice-menu", "answer-menu", "decision-allow-menu",
                          "composer-menu-drawer", "shortcuts-sheet", "project-editor-card", "plan-card",
                          "session-controls-card", "background-dialog", "rename-field", "cite-comment-field",
                          "selection-reply", "review-comment-field", "review-base-picker", "review", "new-task-card",
                          "task-panel", "factory-board", "prs-board") if run.find(s)]
        if not up:
            break
        run.key("escape")
        time.sleep(0.3)
    look.nav_top()
    # Only when another tab shows: the pointer left on the tab draws its ×.
    if run.find("panel-tab-Overview") and not run.find("panel-environment-head"):
        run.click("panel-tab-Overview", check=False)
    # Text a state typed and left (a menu's trigger, a steer), unless it
    # waits queued behind a Decision. The placeholder's own words (it names
    # / and $, and a lone / keeps it as "Type to filter") do not count.
    if run.find("decision-actions"):
        return
    text = " ".join(run.text("composer-block") or [])
    for hint in run.text("prompt-placeholder") or []:
        text = text.replace(hint, "")
    if any(word in text for word in ("/", "@the", "$", "then run")):
        run.click("composer-block")
        run.key("cmd-a", "backspace")


def settle(look, sid):
    """Undo what a state leaves that the next would show."""
    if sid in ("steps", "scroll-end"):  # the fold closed again, the transcript at its tail
        look.run.click("turn-fold", check=False)
        transcript_key(look, "end")
    if sid == "panel-maximized" and look.run.find("panel-restore"):
        look.run.click("panel-restore")
    if sid.startswith("toast") and look.run.find("nav-column") is None:
        look.run.key("cmd-b")  # the sidebar back, folded for the toast
    if sid.startswith("tab-") and look.run.find("panel-tab-Overview"):  # the next tab opens beside Overview and Changes
        close_other_tabs(look, sid)
        look.strips.discard(look.mains.get(look.shown))  # Changes went with the others
    if sid == "ctx-multiselect":
        look.run.key("escape")
    if sid in ("nav-multiselect", "ctx-multiselect"):  # each row pressed again leaves the pick
        for title in PICKED:
            look.run.click(f"nav-thread-{look.threads[title]}", command=True, check=False)
    if sid == "parked-undo":  # the row that slid under the pointer shows its hover card
        pointer_off_nav(look)
    if sid == "ghost-text":
        toggle_suggestions(look)
    if sid == "shelf-parked":  # the shelf folded on its last row, the list back at its top
        for key in ("cmd-shift-e", "end", "left", "home", "escape"):
            look.run.key(key)
            time.sleep(0.3)


# The panel tab a tab state opens, where its selector is fixed.
OWN_TAB = {"tab-changes": "Changes", "tab-files": "Files", "tab-terminal": "Terminal-1",
           "tab-background": "Background", "tab-browser": "Browser"}


def close_other_tabs(look, sid):
    """Only Overview left in the panel's strip. The Background tab's narrow
    panel scrolls Overview out of the strip; then the state's own tab is
    closed instead."""
    try:
        look.run.click("panel-tab-Overview", right=True)
        label = "Close others"
    except Refused as why:
        if "out of sight" not in str(why) or sid not in OWN_TAB:
            raise
        look.run.click(f"panel-tab-{OWN_TAB[sid]}", right=True)
        label = "Close"  # the menu's first row
    look.run.wait("context-menu")
    pick_row(look, "context-menu", label)


def cmd_shoot(args):
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)

    def act(look, sid):
        fn, note, panel = STATES[sid]
        if sid not in ("board",) and sid not in OWN_RUN:
            look.chrome(panel=panel, details=(sid == "details"))
            reopen(look, sid)
        look.run.shot(out / f"{sid}.png")

    report = each_state(args, act)
    finish_report(out / "report.json", report)


def reopen(look, sid):
    """Opening the panel or details card can close a popup the state opened:
    run the state again when its landmark is gone."""
    landmark = {"pop-attach": "choice-menu", "pop-mode": "mode-menu", "pop-model": "model-picker",
                "pop-allow": "decision-allow-menu", "pop-snooze": "context-menu", "lightbox": "lightbox",
                "pop-usage": "plan-usage-card", "pop-title": "context-menu", "pop-message": "answer-menu",
                "menu-slash": "composer-menu-drawer", "menu-at": "composer-menu-drawer",
                "menu-skill": "composer-menu-drawer", "palette": "palette", "find": "find-bar",
                "cite-pill": "selection-reply", "cite-pop": "cite-comment-field"}.get(sid)
    if landmark and look.run.find(landmark) is None:
        STATES[sid][0](look)
        time.sleep(0.4)


def cmd_bounds(args):
    result = {}

    def act(look, sid):
        fn, note, panel = STATES[sid]
        if sid not in OWN_RUN:
            look.chrome(panel=panel, details=(sid == "details"))
            reopen(look, sid)
        names = LANDMARKS + [f"nav-thread-{tid}" for tid in look.threads.values()] + args.also
        with ThreadPoolExecutor(8) as pool:  # each find is a CLI process; they only read
            boxes = dict(zip(names, pool.map(look.run.find, names)))
        result[sid] = {name: {k: box[k] for k in ("x", "y", "width", "height")}
                       for name, box in boxes.items() if box}

    report = each_state(args, act)
    drawn = sorted({name for found in result.values() for name in found})
    Path(args.out).parent.mkdir(parents=True, exist_ok=True)
    Path(args.out).write_text(json.dumps({
        "window": [1440, 900], "unit": "window points",
        "selectors": drawn, "never_drawn": [name for name in LANDMARKS if name not in drawn],
        "states": result, "report": report["states"]}, indent=1) + "\n")


def finish_report(path, report):
    """DIR/report.json, merged with the one already there, so a rerun of a
    few states with --only keeps the rest."""
    if path.exists():
        states = json.loads(path.read_text()).get("states", {})
        report["states"] = {**states, **report["states"]}
        report["states"] = {sid: report["states"][sid] for sid in STATES if sid in report["states"]}
    ids, source = proto_ids()
    report["prototype_states"] = str(source) if source else None
    report["prototype_ids_not_driven"] = [i for i in ids if i not in STATES]
    report["reached"] = [s for s, r in report["states"].items() if r["ok"]]
    report["not_reached"] = {s: r.get("why") for s, r in report["states"].items() if not r["ok"]}
    path.write_text(json.dumps(report, indent=1) + "\n")
    print(f"{len(report['reached'])} reached, {len(report['not_reached'])} not; {path}", file=sys.stderr)


# --- motion

MOTIONS = {}


def motion(name, note):
    def register(fn):
        MOTIONS[name] = (fn, note)
        return fn
    return register


@motion("stream", "Streamed text arriving (the fake streams 4 characters every 33ms).")
def m_stream(look):
    tid = look.start("Stream", focus=True)
    look.focus(tid)
    return lambda: look.prompt(tid, "Stream a long answer slowly.", "working")


@motion("prompt", "A prompt bubble arriving.")
def m_prompt(look):
    tid = look.start("Prompt", focus=True)
    look.focus(tid)
    look.run.click("composer-block")
    look.run.type("Make find mark native text.")
    return lambda: look.run.key("enter")


@motion("chevron", "A step group's chevron turning as it opens (the fold's own never turns).")
def m_chevron(look):
    tid = look.start("Chevron", focus=True, prompt=MAIN_PROMPT)
    look.focus(tid)
    look.run.click("turn-fold")
    look.run.wait("tool-group-summary")
    time.sleep(float(look.run.env.get("FERRITE_MOTION_SCALE", "1")) * 0.5)
    group = look.run.find("tool-group-summary")
    return lambda: look.run.click(x=group["x"] + 40, y=group["y"] + group["height"] / 2)


@motion("fold", "A turn's end: its work folds away under Worked for.")
def m_fold(look):
    look.main("live")
    return lambda: look.run.signal("release-live")


@motion("menu", "The + menu opening.")
def m_menu(look):
    tid = look.start("Menu", focus=True, prompt="Make find mark native text.")
    look.focus(tid)
    return lambda: look.run.click("composer-attach")


@motion("hover", "The pointer coming to rest on the Composer's + (an icon button's hover blend).")
def m_hover(look):
    tid = look.start("Hover", focus=True, prompt="Make find mark native text.")
    look.focus(tid)
    look.run.wait("composer-attach")
    return lambda: look.run.cli("window", "drag", "--from-selector", "composer-block",
                                "--to-selector", "composer-attach")


@motion("slash", "The / menu rising in.")
def m_slash(look):
    tid = look.start("Slash", focus=True, prompt="Make find mark native text.")
    look.focus(tid)
    look.run.click("composer-block")
    return lambda: look.run.type("/")


@motion("rowhover", "The pointer coming to rest on a sidebar row (a row's hover blend).")
def m_rowhover(look):
    other = look.start("Hover target", prompt="Make find mark native text.")
    tid = look.start("Row hover", focus=True, prompt="Make find mark native text.")
    look.focus(tid)
    look.run.wait(f"nav-thread-{other}")
    # The slowed clock slows the list's own moves too: let them land.
    look.run.wait_motion(0.4)
    return lambda: look.run.cli("window", "drag", "--from-selector", "composer-block",
                                "--to-selector", f"nav-thread-{other}")


@motion("popover", "The model picker opening.")
def m_popover(look):
    tid = look.start("Popover", focus=True, prompt="Make find mark native text.")
    look.focus(tid)
    return lambda: look.run.click(f"model-picker-{tid}")


@motion("popover-close", "The model picker closing on esc.")
def m_popover_close(look):
    tid = look.start("Popover", focus=True, prompt="Make find mark native text.")
    look.focus(tid)
    look.run.click(f"model-picker-{tid}")
    look.run.wait("model-picker")
    time.sleep(10)  # its entrance, slowed by the scale, has played out
    return lambda: look.run.key("escape")


@motion("dialog", "The Settings sheet opening.")
def m_dialog(look):
    tid = look.start("Dialog", focus=True, prompt="Make find mark native text.")
    look.focus(tid)
    return lambda: look.run.key("cmd-,")


@motion("chips", "Attachment chips arriving in the Composer.")
def m_chips(look):
    tid = look.start("Chips", focus=True, prompt="Make find mark native text.")
    look.focus(tid)
    look.run.click("composer-block")
    folder = look.run.root / "attach"
    return lambda: look.run.cli("window", "attach", folder / "panel-after.png", folder / "radius-notes.md")


def staged_image(look, title):
    """A Thread with panel-after.png staged in its Composer, as the prototype's lightbox opens from."""
    tid = look.start(title, focus=True, prompt="Make find mark native text.")
    look.focus(tid)
    look.run.click("composer-block")
    look.run.cli("window", "attach", look.run.root / "attach" / "panel-after.png")
    look.run.wait("tray-image-0")


@motion("lightbox", "The lightbox flying out of its thumbnail.")
def m_lightbox(look):
    staged_image(look, "Lightbox")
    return lambda: look.run.click("tray-image-0")


@motion("lightbox-close", "The lightbox flying back into its thumbnail.")
def m_lightbox_close(look):
    staged_image(look, "Lightbox")
    look.run.click("tray-image-0")
    look.run.wait("lightbox")
    time.sleep(20)  # its flight out, slowed by the scale, has played out
    return lambda: look.run.key("escape")


@motion("tab", "A side panel tab switch, Overview to Changes.")
def m_tab(look):
    look.main("")
    look.chrome(panel=True)
    look.run.key("cmd-shift-d")
    look.run.wait("panel-tab-Changes")
    look.run.click("panel-tab-Overview")
    time.sleep(0.6)
    return lambda: look.run.click("panel-tab-Changes")


@motion("panel-close", "The side panel closing (alt-cmd-b).")
def m_panel_close(look):
    look.main("")
    look.chrome(panel=True)
    return lambda: look.run.key("alt-cmd-b")


@motion("panel-open", "The side panel opening (alt-cmd-b).")
def m_panel_open(look):
    look.main("")
    look.chrome(panel=False)
    return lambda: look.run.key("alt-cmd-b")


@motion("maximize", "The side panel maximised from its button.")
def m_maximize(look):
    look.main("")
    look.chrome(panel=True)
    look.run.wait("panel-maximize")
    return lambda: look.run.click("panel-maximize")


@motion("card-in", "A permission request card arriving at the transcript's foot.")
def m_card_in(look):
    tid = look.start(MAIN_TITLE, scene="approval", focus=True)
    look.focus(tid)
    return lambda: look.prompt(tid, MAIN_PROMPT, None)


@motion("pick", "A question's first option picked.")
def m_pick(look):
    look.main("question")
    look.run.wait("question-choice-0-0")
    return lambda: look.run.click("question-choice-0-0")


def cmd_record(args):
    """A burst of window shots around one motion, with FERRITE_MOTION_SCALE
    slowing every animation spec so the shots land between its ends."""
    out = Path(args.out) / args.motion
    out.mkdir(parents=True, exist_ok=True)
    run = Run(args.run or f"lookrec{time.strftime('%H%M%S')}",
              {"FERRITE_MOTION_SCALE": str(args.scale), "FERRITE_REDUCE_MOTION": "0"})
    look = Look(run)
    frames = []
    try:
        run.launch()
        look.seed()
        start = MOTIONS[args.motion][0](look)
        time.sleep(0.5)
        t0 = time.monotonic()
        start()
        for n in range(args.frames):
            path = out / f"{n:04d}.png"
            run.shot(path)
            frames.append({"frame": n, "t": round(time.monotonic() - t0, 3), "path": path.name})
    finally:
        run.stop()
    spans = [b["t"] - a["t"] for a, b in zip(frames, frames[1:])]
    rate = len(spans) / sum(spans) if spans else 0
    meta = {"motion": args.motion, "note": MOTIONS[args.motion][1], "scale": args.scale,
            "frames": frames, "capture_fps": round(rate, 2), "motion_fps": round(rate * args.scale, 1)}
    (out / "frames.json").write_text(json.dumps(meta, indent=1) + "\n")
    concat = out / "concat.txt"
    with open(concat, "w") as f:
        for a, b in zip(frames, frames[1:] + [None]):
            f.write(f"file '{a['path']}'\nduration {((b['t'] - a['t']) if b else 0.04) / args.scale:.4f}\n")
    ffmpeg = shutil.which("ffmpeg") or "/opt/homebrew/bin/ffmpeg"
    if Path(ffmpeg).exists() and frames:
        subprocess.run([ffmpeg, "-loglevel", "error", "-y", "-f", "concat", "-safe", "0", "-i", str(concat),
                        "-vf", "scale=1440:900,fps=60", "-pix_fmt", "yuv420p", str(out / f"{args.motion}.mp4")],
                       cwd=out, check=False)
    print(json.dumps({k: meta[k] for k in ("motion", "scale", "capture_fps", "motion_fps")}))


# ---


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    sub.add_parser("list")
    for name in ("shoot", "bounds"):
        p = sub.add_parser(name)
        p.add_argument("--out", required=True)
        p.add_argument("--only")
        p.add_argument("--keep", action="store_true", help="leave the fv run up")
        p.add_argument("--run", help="the fv run id (default look<time>)")
        if name == "bounds":
            p.add_argument("--also", type=lambda names: names.split(","), default=[],
                           help="more selectors to measure: a surface's rows, say")
    p = sub.add_parser("record")
    p.add_argument("--out", required=True)
    p.add_argument("--motion", required=True, choices=sorted(MOTIONS))
    p.add_argument("--scale", type=float, default=20.0)
    p.add_argument("--frames", type=int, default=30)
    p.add_argument("--run")
    args = parser.parse_args(argv)
    if args.command == "list":
        for sid, (_, note, _) in STATES.items():
            print(f"{sid:20} {note}")
        print()
        for name, (_, note) in MOTIONS.items():
            print(f"record {name:13} {note}")
        return 0
    {"shoot": cmd_shoot, "bounds": cmd_bounds, "record": cmd_record}[args.command](args)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
