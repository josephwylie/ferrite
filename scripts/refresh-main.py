#!/usr/bin/env python3
"""refresh-main.py — bring the main checkout's build up to date once `main`
has moved there, so a new worktree starts from a current one
(scripts/warm-worktree-windows.sh copies it). Windows only: on macOS
scripts/install-app.sh does it.

The git hooks run it after every merge, commit and checkout, in any worktree
(scripts/git-hooks/refresh-build). When the main checkout is on `main` at a
commit it has not built, scripts/warm-main.sh starts there in the background,
and git goes on. It runs below normal priority, on a quarter of the
cores.

One refresh runs at a time. It holds `target/.refresh.lock`, which Windows
lets go of when it ends, however it ends. `main` moving meanwhile starts no
second one: the first builds again until it has built what is checked out.
`target/.refreshed` is the commit last tried, so a commit that does not build
is tried once, and a refresh that was cut short is tried again. What it
printed is in `target/refresh.log`.
"""

import msvcrt
import os
from pathlib import Path
import shutil
import subprocess
import sys

BACKGROUND = subprocess.CREATE_NO_WINDOW | subprocess.BELOW_NORMAL_PRIORITY_CLASS
# A hook's git names its own worktree in the environment.
ENVIRONMENT = {name: value for name, value in os.environ.items() if not name.startswith("GIT_")}


def git(*args, cwd=None):
    asked = subprocess.run(["git", *args], cwd=cwd, env=ENVIRONMENT, capture_output=True, text=True)
    return asked.stdout.strip()


def unbuilt(main):
    """The commit `main` is at there, unless it was tried or another branch is checked out."""
    if git("symbolic-ref", "--short", "HEAD", cwd=main) != "main":
        return None
    head = git("rev-parse", "HEAD", cwd=main)
    tried = main / "target" / ".refreshed"
    return None if tried.exists() and tried.read_text() == head else head


def start(main):
    command = [sys.executable, str(Path(__file__).resolve()), "--run"]
    quiet = dict.fromkeys(("stdin", "stdout", "stderr"), subprocess.DEVNULL)
    try:
        # Out of the job of the tool that ran git, which may end with its command.
        flags = BACKGROUND | subprocess.CREATE_BREAKAWAY_FROM_JOB
        subprocess.Popen(command, cwd=main, env=ENVIRONMENT, creationflags=flags, **quiet)
    except PermissionError:
        subprocess.Popen(command, cwd=main, env=ENVIRONMENT, creationflags=BACKGROUND, **quiet)


def run(main):
    target = main / "target"
    target.mkdir(exist_ok=True)
    jobs = {"CARGO_BUILD_JOBS": str(max(1, os.cpu_count() // 4))}
    # Asked again once the lock is let go: a hook that found it held started nothing.
    while unbuilt(main):
        with open(target / ".refresh.lock", "w") as lock:
            try:
                msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
            except OSError:
                return
            head = unbuilt(main)
            if head is None:
                return
            with open(target / "refresh.log", "w") as log:
                subprocess.run(
                    [shutil.which("bash"), "scripts/warm-main.sh"],
                    cwd=main, env=ENVIRONMENT | jobs, stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                    creationflags=BACKGROUND,
                )
            (target / ".refreshed").write_text(head)


def main():
    checkout = Path(git("worktree", "list", "--porcelain").splitlines()[0].removeprefix("worktree "))
    if "--run" in sys.argv:
        run(checkout)
    elif unbuilt(checkout):
        start(checkout)


if __name__ == "__main__":
    main()
