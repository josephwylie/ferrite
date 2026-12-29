"""Each test makes a repo, gives its main checkout a build, and adds a worktree
whose post-checkout hook is this checkout's warm script, as git runs it."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

SCRIPT = Path(__file__).with_name("warm-worktree-windows.sh" if sys.platform == "win32" else "warm-worktree.sh")
HOUR = 3600


def git(where: Path, *args: str) -> None:
    subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", *args], cwd=where, check=True, capture_output=True)


def stamp(path: Path, when: float) -> None:
    os.utime(path, (when, when))


class WarmWorktreeTests(unittest.TestCase):
    def setUp(self):
        held = tempfile.TemporaryDirectory()
        self.addCleanup(held.cleanup)
        self.main = Path(held.name).resolve() / "main"
        self.source = self.main / "src/lib.rs"
        self.source.parent.mkdir(parents=True)
        self.source.write_text("")
        (self.main / "Cargo.toml").write_text('[package]\nname = "a"\nversion = "0.0.0"\nedition = "2021"\n')
        (self.main / ".gitignore").write_text("target\n")
        git(self.main, "init", "-q")
        git(self.main, "add", ".")
        git(self.main, "commit", "-qm", "a")
        hook = self.main / ".git/hooks/post-checkout"
        hook.parent.mkdir(exist_ok=True)
        hook.write_text(f'#!/bin/sh\nexec "{SCRIPT.as_posix()}"\n', newline="\n")
        hook.chmod(0o755)
        (self.main / "target/debug").mkdir(parents=True)

    def worktree(self) -> Path:
        made = self.main.with_name("worktree")
        if shutil.which("rustup"):
            unset = ["rustup", "override", "unset", "--path", str(made)]
            self.addCleanup(subprocess.run, unset, capture_output=True)
        git(self.main, "worktree", "add", str(made))
        self.assertTrue((made / "target/debug/.warmed").exists())
        return made

    def test_a_checkout_leaves_the_file_times_the_build_was_made_from(self):
        built_from = time.time() - HOUR
        stamp(self.source, built_from)
        made = self.worktree()
        git(made, "checkout", "src")
        self.assertAlmostEqual((made / "src/lib.rs").stat().st_mtime, built_from, delta=1)

    @unittest.skipUnless(sys.platform == "win32", "elsewhere the copy is one clone of the build")
    def test_a_unit_built_during_the_copy_is_dropped_for_each_system(self):
        for profile in ["debug", "aarch64-apple-darwin/debug"]:
            for unit, built in [("before", time.time() - HOUR), ("during", time.time() + HOUR)]:
                fingerprint = self.main / "target" / profile / "build/a" / unit / "fingerprint/lib-a"
                fingerprint.parent.mkdir(parents=True)
                fingerprint.write_text("")
                stamp(fingerprint, built)
        target = self.worktree() / "target"
        kept = {unit.relative_to(target).as_posix() for unit in target.glob("**/build/a/*")}
        self.assertEqual(kept, {"debug/build/a/before", "aarch64-apple-darwin/debug/build/a/before"})

    @unittest.skipUnless(sys.platform == "win32", "elsewhere the copy is one clone of the build")
    def test_incremental_state_stays_behind_for_each_system(self):
        for profile in ["debug", "aarch64-apple-darwin/debug"]:
            for built in ["incremental/a-1/s-1/dep-graph.bin", ".fingerprint/a-1/lib-a"]:
                made = self.main / "target" / profile / built
                made.parent.mkdir(parents=True)
                made.write_text("")
        target = self.worktree() / "target"
        self.assertEqual(list(target.glob("**/incremental")), [])
        self.assertEqual(len(list(target.glob("**/.fingerprint/a-1/lib-a"))), 2)


if __name__ == "__main__":
    unittest.main()
