import contextlib
import io
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from ci_scope import RULES, Package, changed_paths, changes_cef_gate, check_boundaries, main, select, workspace


ROOT = Path(__file__).resolve().parents[1]


class SelectionTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.packages = workspace(ROOT)
        cls.vendored = sorted(name for name, package in cls.packages.items() if package.run == "vendored")
        cls.ferrite = sorted(name for name, package in cls.packages.items() if package.run == "packages")

    def test_every_workspace_member_selects_its_tests(self):
        for name, package in self.packages.items():
            with self.subTest(package=name):
                result = select(self.packages, [f"{package.directory}/src/lib.rs"])
                self.assertIn(name, result[package.run])
                self.assertEqual(set(result["decisions"]), set(self.packages))

    def test_app_change_does_not_select_dependencies(self):
        self.assertEqual(select(self.packages, ["crates/ferrite/src/lib.rs"])["packages"], ["ferrite"])

    def test_terminal_selects_reverse_dependencies_only(self):
        self.assertEqual(select(self.packages, ["crates/ferrite-terminal/src/lib.rs"])["packages"],
                         ["ferrite", "ferrite-cockpit", "ferrite-terminal", "ferrite-tools"])

    def test_focus_notify_is_tested_with_its_consumers(self):
        self.assertEqual(select(self.packages, ["crates/ferrite-focus-notify/src/lib.rs"])["packages"],
                         ["ferrite", "ferrite-cockpit", "ferrite-focus-notify"])

    def test_frame_selects_cockpit_dev_dependency(self):
        self.assertEqual(select(self.packages, ["crates/ferrite-frame/src/lib.rs"])["packages"],
                         ["ferrite", "ferrite-cockpit", "ferrite-frame", "ferrite-settings"])

    def test_review_selects_the_window_that_lays_it_out(self):
        self.assertEqual(select(self.packages, ["crates/ferrite-review/src/lib.rs"])["packages"],
                         ["ferrite", "ferrite-cockpit", "ferrite-review"])

    def test_factory_selects_the_window_that_makes_its_views(self):
        self.assertEqual(select(self.packages, ["crates/ferrite-factory/src/archive.rs"])["packages"],
                         ["ferrite", "ferrite-cockpit", "ferrite-factory"])

    def test_tools_select_the_window_that_makes_them(self):
        self.assertEqual(select(self.packages, ["crates/ferrite-tools/src/remote_files.rs"])["packages"],
                         ["ferrite", "ferrite-cockpit", "ferrite-tools"])

    def test_nav_selects_the_window_that_makes_it(self):
        self.assertEqual(select(self.packages, ["crates/ferrite-nav/src/empty_board.rs"])["packages"],
                         ["ferrite", "ferrite-cockpit", "ferrite-nav"])

    def test_settings_selects_the_window_that_makes_its_views(self):
        self.assertEqual(select(self.packages, ["crates/ferrite-settings/src/folder_browser.rs"])["packages"],
                         ["ferrite", "ferrite-cockpit", "ferrite-settings"])

    def test_prs_selects_the_window_that_makes_its_views(self):
        self.assertEqual(select(self.packages, ["crates/ferrite-prs/src/side_chat.rs"])["packages"],
                         ["ferrite", "ferrite-cockpit", "ferrite-prs"])

    def test_core_selects_transitive_consumers(self):
        result = select(self.packages, ["crates/ferrite-core/src/browser.rs"])
        self.assertIn("ferrite-terminal", result["packages"])
        self.assertIn("ferrite-frame", result["packages"])
        self.assertNotIn("ferrite-focus-notify", result["packages"])
        self.assertNotIn("ferrite-reviewr", result["packages"])
        self.assertTrue(result["browser"])

    def test_engine_selects_the_server_the_app_and_the_tests_that_run_it(self):
        result = select(self.packages, ["crates/ferrite-engine/src/engine.rs"])["packages"]
        self.assertEqual(result, ["ferrite", "ferrite-client", "ferrite-cockpit", "ferrite-engine", "ferrite-factory",
                                  "ferrite-frame", "ferrite-nav", "ferrite-pane", "ferrite-prs", "ferrite-review",
                                  "ferrite-server", "ferrite-settings", "ferrite-tools"])

    def test_server_selects_the_app_and_the_tests_that_run_it(self):
        self.assertEqual(select(self.packages, ["crates/ferrite-server/src/calls.rs"])["packages"],
                         ["ferrite", "ferrite-cockpit", "ferrite-server"])

    def test_browser_inputs_missing_from_old_filter_select_browser(self):
        paths = ["Cargo.lock", "crates/ferrite-pane/Cargo.toml", "crates/ferrite-cockpit/Cargo.toml",
                 "crates/ferrite-server/src/browser.rs", "vendor/gpui-base/src/lib.rs"]
        for path in paths:
            with self.subTest(path=path):
                self.assertTrue(select(self.packages, [path])["browser"])

    def test_shared_and_unknown_inputs_fail_closed(self):
        paths = ["Cargo.lock", "Cargo.toml", "rust-toolchain.toml", "vendor/new-package/src/lib.rs", ".cargo/config.toml",
                 ".config/nextest.toml", ".github/workflows/ci.yml", "scripts/ci_scope.py", ".github/actions/setup/action.yml",
                 "resources/icon.ico", "assets/logo.png", ".gitattributes", "new-build-input", "crates/removed/src/lib.rs"]
        for path in paths:
            with self.subTest(path=path):
                result = select(self.packages, [path])
                self.assertEqual(result["packages"], self.ferrite)
                self.assertEqual(result["vendored"], self.vendored)
                self.assertTrue(result["checks"])
        # An input no rule knows may be one only the packaged run reads.
        for path in [".github/actions/setup/action.yml", "resources/icon.ico", "assets/logo.png", ".gitattributes",
                     "new-build-input", "crates/removed/src/lib.rs", "packaging/Ferrite.entitlements"]:
            with self.subTest(path=path):
                self.assertTrue(select(self.packages, [path])["browser"])

    def test_scripts_no_check_here_runs_select_nothing(self):
        # The scope job runs its own tests on every event; other workflows
        # and the release run the rest, or only people do.
        paths = ["scripts/test_ci_scope.py", "scripts/test_check_raw_presses.py", "scripts/test_check_tangle.py",
                 "scripts/test_check_crate_graph.py", "scripts/test_junit_summary.py", "scripts/test_quarantine.py",
                 "scripts/install-app.sh",
                 "scripts/package-agent-browser.py", "scripts/package-windows.ps1", "scripts/package-server.sh",
                 "scripts/tests/package-server.sh", "scripts/patches/agent-browser-0.41.2-ferrite.patch",
                 "scripts/probe-native-codex-queue.py", "scripts/warm-main.sh", "scripts/wsl-machine.ps1",
                 "scripts/git-hooks/post-commit", "scripts/bench/edit-loop.sh", "scripts/core-sides.json"]
        for path in paths:
            with self.subTest(path=path):
                result = select(self.packages, [path], macos=True)
                self.assertFalse(result["checks"])
                self.assertFalse(result["macos"])
                self.assertEqual(result["packages"] + result["vendored"], [])

    def test_what_every_test_run_reads_selects_every_package(self):
        for path in [".config/quarantine.toml", "scripts/quarantine.py", "scripts/junit_summary.py"]:
            with self.subTest(path=path):
                result = select(self.packages, [path])
                self.assertEqual(result["packages"], self.ferrite)
                self.assertEqual(result["vendored"], self.vendored)
                self.assertTrue(result["checks"])
                self.assertTrue(result["macos"])

    def test_what_only_the_windows_checks_job_runs_never_selects_macos(self):
        # No step names the tangle's baseline: check_tangle.py reads it.
        for path in ["scripts/check_tangle.py", "scripts/tangle.json", "scripts/check_crate_graph.py",
                     "scripts/check_look_census.py", "scripts/look-census.json", "scripts/stage-windows.ps1",
                     "scripts/copy-chromium-windows.ps1", "scripts/tests/windows-stage.ps1",
                     "scripts/test_warm_worktree.py", "scripts/warm-worktree-windows.sh"]:
            with self.subTest(path=path):
                result = select(self.packages, [path], macos=True)
                self.assertTrue(result["checks"])
                self.assertFalse(result["macos"])
                self.assertEqual(result["packages"] + result["vendored"], [])

    def test_reasons_name_the_members_a_change_selects_through(self):
        # A baseline lowered beside the code is not why its packages run.
        result = select(self.packages, ["crates/ferrite-ui/src/lib.rs", "scripts/tangle.json"])
        self.assertEqual(result["reasons"], ["Windows checks input: scripts/tangle.json", "changed member: ferrite-ui"])

    def test_an_input_of_the_checks_both_platforms_run_selects_both_and_no_tests(self):
        for path in ["scripts/typecheck.sh", "scripts/check_raw_presses.py", "scripts/raw-presses.json"]:
            with self.subTest(path=path):
                result = select(self.packages, [path])
                self.assertTrue(result["checks"])
                self.assertTrue(result["macos"])
                self.assertEqual(result["packages"] + result["vendored"], [])

    def test_every_script_the_macos_job_runs_selects_it_on_a_pr(self):
        workflow = (ROOT / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        job = re.search(r"^  macos-work:\n(.*?)^  [\w-]+:\n", workflow, re.MULTILINE | re.DOTALL)[1]
        named = {path.rstrip(".") for path in re.findall(r"scripts/[\w./-]+", job)}
        self.assertIn("scripts/check_raw_presses.py", named)
        for path in sorted(named):
            with self.subTest(path=path):
                self.assertTrue(select(self.packages, [path])["macos"])

    def test_every_script_this_workflow_runs_has_its_own_rule(self):
        # The scripts/ rule selects nothing, so a script a new check runs
        # must say what it selects.
        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        named = {path.rstrip(".") for path in re.findall(r"scripts/[\w./-]+", workflow)}
        self.assertIn("scripts/check_raw_presses.py", named)
        for path in sorted(named):
            with self.subTest(path=path):
                self.assertIn(path, {pattern for pattern, _ in RULES})

    def test_other_workflows_select_nothing_here(self):
        for path in [".github/workflows/release.yml", ".github/workflows/browser-controller.yml",
                     ".github/workflows/browser-window.yml"]:
            with self.subTest(path=path):
                self.assertFalse(select(self.packages, [path], macos=True)["checks"])
        self.assertTrue(select(self.packages, [".github/workflows/browser-window.yml"])["browser"])

    def test_vendored_tests_run_only_for_vendored_code_and_what_builds_it(self):
        for path in ["vendor/gpui-pre/src/window.rs", "Cargo.toml", "Cargo.lock", ".cargo/config.toml",
                     ".config/nextest.toml", ".github/workflows/ci.yml", "scripts/ci_scope.py"]:
            with self.subTest(path=path):
                self.assertEqual(select(self.packages, [path])["vendored"], self.vendored)
        for path in ["crates/ferrite-core/src/lib.rs", "scripts/install-app.sh", "scripts/raw-presses.json",
                     ".github/workflows/browser-window.yml", "skills/ferrite/SKILL.md", "CONTEXT.md"]:
            with self.subTest(path=path):
                self.assertEqual(select(self.packages, [path])["vendored"], [])

    def test_a_file_a_member_embeds_selects_it(self):
        # The `ferrite skill` text, an engine fixture ferrite-core's tests
        # read, the README gpui-base's markdown test renders, and the test
        # programs' temporary folder, a module of every test program.
        for path, reader in [("skills/ferrite/SKILL.md", "ferrite-engine"),
                             ("crates/ferrite-engine/tests/fixtures/claude-report-findings-2.1.318.jsonl", "ferrite-core"),
                             ("README.md", "gpui-base"),
                             ("crates/ferrite-core/src/test_temp.rs", "ferrite-focus-notify")]:
            with self.subTest(path=path):
                result = select(self.packages, [path], macos=True)
                self.assertIn(reader, result["packages"] + result["vendored"])
        self.assertFalse(select(self.packages, ["skills/verify-ferrite/SKILL.md"])["checks"])

    def test_vendored_crates_are_tested_together(self):
        # Their run names gpui-pre-macos's test-support feature, which Cargo
        # refuses unless gpui-pre-macos is selected. A file a vendored crate
        # reads is vendored code: its dependants reach it through crates.io.
        result = select(self.packages, ["README.md"])
        self.assertEqual(result["vendored"], self.vendored)
        self.assertEqual(result["packages"], self.ferrite)
        for name, package in self.packages.items():
            with self.subTest(package=name):
                self.assertIn(select(self.packages, [f"{package.directory}/src/lib.rs"])["vendored"], ([], self.vendored))

    def test_macos_runs_for_what_a_push_to_main_changed(self):
        path = ["crates/ferrite-server/src/calls.rs"]
        crate = select(self.packages, path, macos=True)
        self.assertTrue(crate["macos"])
        self.assertEqual(crate["packages"], ["ferrite", "ferrite-cockpit", "ferrite-server"])
        self.assertEqual(crate["vendored"], [])
        self.assertEqual(select(self.packages, path), crate | {"macos": False})

    def test_what_a_pr_runs_by_the_kind_of_its_change(self):
        crate = "crates/ferrite-server/src/calls.rs"
        for kind, paths, given, runs in [
            ("documentation", ["docs/audit.md", "CONTEXT.md"], {}, []),
            ("a script no check runs", ["scripts/install-app.sh"], {}, []),
            ("a guard's script", ["scripts/check_tangle.py"], {}, ["checks"]),
            ("a check's script", ["scripts/typecheck.sh"], {}, ["checks", "macos"]),
            ("ordinary code", [crate], {}, ["checks", "packages"]),
            ("Mac-specific code", [crate], {"macos_code": frozenset([crate])}, ["checks", "macos", "packages"]),
            ("vendored code", ["vendor/taffy/src/lib.rs"], {}, ["checks", "packages", "vendored"]),
            ("vendored Mac code", ["vendor/gpui-pre-macos/src/window.rs"], {}, ["checks", "macos", "packages", "vendored"]),
            ("full-ci", ["docs/audit.md"], {"full": True}, ["checks", "macos", "packages", "vendored"]),
        ]:
            with self.subTest(kind):
                result = select(self.packages, paths, **given)
                self.assertEqual([part for part in ("checks", "macos", "packages", "vendored") if result[part]], runs)

    def test_linux_tests_every_selected_crate_that_draws_nothing(self):
        # The runner has no window system's libraries. A Session's tests
        # script a CLI through a Unix shell, which Windows leaves out.
        drawing_nothing = ["ferrite-client", "ferrite-core", "ferrite-engine", "ferrite-focus-notify", "ferrite-reviewr",
                           "ferrite-server"]
        for path, crates in [
            ("crates/ferrite-engine/src/providers/oneshot.rs", ["ferrite-client", "ferrite-engine", "ferrite-server"]),
            ("crates/ferrite-client/src/lib.rs", ["ferrite-client", "ferrite-server"]),
            ("crates/ferrite-server/src/calls.rs", ["ferrite-server"]),
            ("crates/ferrite-ui/src/lib.rs", []),
            ("crates/ferrite/src/lib.rs", []),
            ("scripts/typecheck.sh", []),
            ("docs/audit.md", []),
            ("Cargo.lock", drawing_nothing),
            (".github/workflows/ci.yml", drawing_nothing),
        ]:
            with self.subTest(path=path):
                self.assertEqual(select(self.packages, [path])["linux"], crates)
        self.assertEqual(select(self.packages, [], full=True)["linux"], drawing_nothing)

    def test_a_crate_that_comes_to_draw_leaves_the_linux_tests(self):
        # Through another crate too, and for its tests alone.
        packages = dict(self.packages, helper=Package("crates/helper", frozenset({"gpui-kit"})),
                        user=Package("crates/user", frozenset({"helper"})))
        self.assertEqual(select(packages, ["crates/helper/src/lib.rs"])["linux"], [])

    def test_what_only_macos_tests_selects_macos_on_a_pr(self):
        # The vendored crates of Apple's platform, what the macOS job itself
        # reads, what the Mac build is made from, and files that no Windows test reads.
        for path in ["vendor/gpui-pre-macos/src/window.rs", "vendor/gpui-pre-apple/build.rs", ".cargo/config.toml",
                     ".config/nextest.toml", ".github/workflows/ci.yml", "scripts/ci_scope.py", "scripts/macos_only.py",
                     "Cargo.toml", "Cargo.lock", "vendor/gpui-base/Cargo.toml", "vendor/gpui-pre/build.rs",
                     "new-build-input", "crates/ferrite-core/src/machine/bootstrap.sh", "crates/ferrite-ui/src/art/art.metal",
                     "crates/ferrite/Ferrite.entitlements", "crates/ferrite-pane/src/view.mm",
                     "crates/ferrite-core/src/open.applescript", "crates/ferrite/build.rs", "scripts/bench/harness/build.rs"]:
            with self.subTest(path=path):
                self.assertTrue(select(self.packages, [path])["macos"])
        for path in ["vendor/gpui-base/src/lib.rs", "vendor/gpui-pre-windows/src/window.rs", "vendor/README.md", "README.md"]:
            with self.subTest(path=path):
                self.assertFalse(select(self.packages, [path])["macos"])
        self.assertTrue(select(self.packages, ["Cargo.lock"], vendored_builds=False)["macos"])
        self.assertFalse(select(self.packages, ["Cargo.toml"], vendored_builds=False)["macos"])

    def test_linux_tests_the_vendored_crates_of_no_one_platform(self):
        crates = ["gpui-base", "gpui-component", "gpui-pre", "gpui-pre-platform", "taffy"]
        for path in ["vendor/taffy/src/lib.rs", "vendor/gpui-pre-macos/src/window.rs", "Cargo.lock"]:
            with self.subTest(path=path):
                self.assertEqual(select(self.packages, [path])["linux_vendored"], crates)
        self.assertEqual(select(self.packages, ["crates/ferrite-ui/src/lib.rs"])["linux_vendored"], [])

    def test_packaged_browser_runs_for_what_only_it_sees_whole(self):
        paths = ["crates/ferrite-cockpit/src/cockpit/browser/controls.rs", "crates/ferrite-cockpit/src/cockpit/browser_smoke.rs",
                 "crates/ferrite-core/src/browser_annotations.rs", "crates/ferrite-pane/src/visual/engine.rs",
                 "crates/ferrite-pane/src/annotation_editor.rs", "crates/ferrite/src/lib.rs", "crates/ferrite-ui/Cargo.toml",
                 "Cargo.lock", "vendor/gpui-pre/src/window.rs", "scripts/install-app.sh", "scripts/probe-browser-window.py",
                 "scripts/patches/agent-browser-0.41.2-ferrite.patch", ".github/workflows/browser-window.yml",
                 # Each can break the macOS pass alone.
                 "crates/ferrite/assets/app-icon.png", "Cargo.toml", "crates/ferrite-pane/src/visual/web/cef/input.rs",
                 "crates/ferrite-pane/src/visual/web/cef/handlers.rs", "crates/ferrite-pane/src/visual/browser_control/native.rs",
                 "crates/ferrite-pane/src/visual/web/cef/profile.rs", "scripts/browser_resources.py",
                 "vendor/gpui-base/src/macos_accessibility.rs"]
        for path in paths:
            with self.subTest(path=path):
                self.assertTrue(select(self.packages, [path])["browser"])

    def test_other_changes_leave_the_packaged_browser_to_main(self):
        # These still run the checks, so ci.yml checks the CEF builds.
        paths = ["crates/ferrite-cockpit/src/cockpit.rs", "crates/ferrite-cockpit/src/cockpit/decisions.rs",
                 "crates/ferrite-server/src/lib.rs", "crates/ferrite-ui/src/lib.rs", "scripts/raw-presses.json",
                 ".github/workflows/ci.yml", ".config/nextest.toml"]
        for path in paths:
            with self.subTest(path=path):
                result = select(self.packages, [path])
                self.assertTrue(result["checks"])
                self.assertFalse(result["browser"])

    def test_full_ci_selects_macos_and_the_label_selects_the_packaged_browser(self):
        path = ["crates/ferrite-ui/src/lib.rs"]
        full = select(self.packages, path, full=True)
        self.assertEqual(full["packages"], self.ferrite)
        self.assertTrue(full["macos"])
        self.assertFalse(full["browser"])
        self.assertTrue(select(self.packages, path, browser=True)["browser"])

    def test_vendored_crates_are_members_kept_out_of_package_runs(self):
        self.assertEqual(
            self.vendored,
            ["gpui-base", "gpui-component", "gpui-pre", "gpui-pre-apple", "gpui-pre-macos", "gpui-pre-platform",
             "gpui-pre-windows", "taffy"],
        )
        self.assertFalse(set(self.vendored) & set(self.ferrite))

    def test_vendored_source_selects_every_package(self):
        # Ferrite reaches the vendored crates through crates.io gpui-kit, not a workspace edge.
        result = select(self.packages, ["vendor/gpui-pre/src/window.rs"])
        self.assertEqual(result["packages"], self.ferrite)
        self.assertEqual(result["vendored"], self.vendored)

    def test_crate_change_does_not_select_vendored_tests(self):
        result = select(self.packages, ["crates/ferrite-ui/src/lib.rs"])
        self.assertEqual(result["vendored"], [])
        self.assertIn("ferrite-ui", result["packages"])

    def test_documentation_only_explicitly_skips_checks(self):
        result = select(self.packages, ["CONTEXT.md", "AGENTS.md", "docs/audit.md", "docs/image.png", "skills/verify-ferrite/SKILL.md"],
                        macos=True)
        self.assertFalse(result["checks"])
        self.assertFalse(result["browser"])
        self.assertFalse(result["macos"])
        self.assertEqual(result["packages"], [])
        self.assertEqual(result["vendored"], [])
        self.assertFalse(any(result["decisions"].values()))
        self.assertEqual(result["reasons"], ["nothing this workflow checks changed"])

    def test_markdown_inside_packages_and_vendor_is_not_assumed_documentation(self):
        for path in ["crates/ferrite-engine/tests/fixtures/message.md", "vendor/gpui-base/README.md"]:
            with self.subTest(path=path):
                self.assertTrue(select(self.packages, [path])["checks"])

    def test_empty_diff_and_explicit_full_cannot_skip(self):
        for paths, full in [([], False), (["README.md"], True)]:
            with self.subTest(paths=paths, full=full):
                result = select(self.packages, paths, full)
                self.assertEqual(result["packages"], self.ferrite)
                self.assertEqual(result["vendored"], self.vendored)
        self.assertTrue(select(self.packages, [])["browser"])

    def test_new_member_receives_a_decision_without_selector_changes(self):
        packages = dict(self.packages, helper=Package("crates/helper", frozenset()))
        result = select(packages, ["crates/helper/src/lib.rs"])
        self.assertEqual(result["packages"], ["helper"])
        self.assertFalse(result["browser"])
        self.assertTrue(result["decisions"]["helper"])


class WorkspaceCase(unittest.TestCase):
    """A small workspace in its own repository, and what the selector says of it."""

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        (self.root / "Cargo.toml").write_text('''[workspace]
members = ["crates/*"]
[workspace.dependencies]
renamed = { package = "gpui-kit", version = "1" }
''')
        self.write_package("ferrite-core")
        self.write_package("ferrite-engine")
        self.write_package("ferrite-frame")
        self.write_package("ferrite-cockpit")

    def write_package(self, name, dependencies="", folder="crates"):
        directory = self.root / folder / name
        directory.mkdir(parents=True, exist_ok=True)
        (directory / "Cargo.toml").write_text(f'[package]\nname = "{name}"\nversion = "0.1.0"\n{dependencies}')

    def scope(self, *args):
        output = self.root / "outputs"
        output.unlink(missing_ok=True)
        with patch.object(sys, "argv", ["ci_scope.py", "--root", str(self.root), *args, "--github-output", str(output)]), \
                contextlib.redirect_stdout(io.StringIO()):
            main()
        return dict(line.split("=", 1) for line in output.read_text().splitlines())

    EVERYTHING = "ferrite-cockpit ferrite-core ferrite-engine ferrite-frame"

    def git(self, *args):
        return subprocess.run(["git", *args], cwd=self.root, check=True, capture_output=True, text=True).stdout.strip()

    def commit(self, message):
        if not (self.root / ".git").exists():
            self.git("init", "-q")
            self.git("config", "user.email", "ci-scope@example.invalid")
            self.git("config", "user.name", "CI scope test")
        self.git("add", ".")
        self.git("-c", "commit.gpgsign=false", "commit", "--allow-empty", "-qm", message)
        return self.git("rev-parse", "HEAD")


class ManifestTests(WorkspaceCase):
    def test_real_workspace_obeys_boundaries(self):
        check_boundaries(workspace(ROOT))

    def test_gpui_alias_target_optional_and_build_edges_are_forbidden(self):
        for table in ["dependencies", "dev-dependencies", "build-dependencies", "target.'cfg(windows)'.dependencies"]:
            with self.subTest(table=table):
                self.write_package("ferrite-core", f'[{table}]\nrenamed = {{ workspace = true, optional = true }}\n')
                with self.assertRaisesRegex(ValueError, "ferrite-core -> gpui-kit"):
                    check_boundaries(workspace(self.root))

    def test_transitive_core_gpui_edge_is_forbidden(self):
        self.write_package("ferrite-core", '[dependencies]\nhelper = { path = "../helper" }\n')
        self.write_package("helper", '[dependencies]\nui = { package = "gpui-base", version = "1" }\n')
        with self.assertRaisesRegex(ValueError, "ferrite-core -> helper -> gpui-base"):
            select(workspace(self.root), ["README.md"])

    def test_implicit_path_member_fails_closed_then_checks_boundary_when_registered(self):
        for table in ["dependencies", "dev-dependencies", "build-dependencies", "target.'cfg(windows)'.dependencies"]:
            for inherited in [False, True]:
                with self.subTest(table=table, inherited=inherited):
                    manifest = '''[workspace]
members = ["crates/ferrite-core", "crates/ferrite-engine", "crates/ferrite-frame", "crates/ferrite-cockpit"]
[workspace.dependencies]
renamed = { package = "helper", path = "crates/helper" }
'''
                    (self.root / "Cargo.toml").write_text(manifest)
                    value = "workspace = true" if inherited else 'package = "helper", path = "../helper"'
                    self.write_package("ferrite-core", f'[{table}]\nrenamed = {{ {value} }}\n')
                    self.write_package("helper", '[dependencies]\nui = { package = "gpui-base", version = "1" }\n')
                    with self.assertRaisesRegex(ValueError, r"Untracked in-tree path dependency: ferrite-core -> renamed \(crates/helper\).*workspace.members"):
                        select(workspace(self.root), ["README.md"])
                    (self.root / "Cargo.toml").write_text(manifest.replace('"crates/ferrite-core",', '"crates/helper", "crates/ferrite-core",'))
                    with self.assertRaisesRegex(ValueError, "ferrite-core -> helper -> gpui-base"):
                        select(workspace(self.root), ["README.md"])
                    self.write_package("helper")
                    self.assertEqual(select(workspace(self.root), ["crates/helper/src/lib.rs"])["packages"],
                                     ["ferrite-core", "helper"])

    def test_excluded_path_dependency_cannot_bypass_boundary_checks(self):
        (self.root / "Cargo.toml").write_text('[workspace]\nmembers = ["crates/*"]\nexclude = ["crates/helper"]\n')
        self.write_package("ferrite-core", '[dependencies]\nhelper = { path = "../helper" }\n')
        self.write_package("helper", '[dependencies]\ngpui = "1"\n')
        with self.assertRaisesRegex(ValueError, "Untracked in-tree path dependency.*workspace.exclude"):
            select(workspace(self.root), ["README.md"])

    def test_transitive_feature_crate_cockpit_edges_are_forbidden(self):
        self.write_package("helper", '[dev-dependencies]\nwindow = { package = "ferrite-cockpit", path = "../ferrite-cockpit" }\n')
        for source in ["ferrite-frame", "ferrite-review", "ferrite-factory", "ferrite-tools", "ferrite-nav",
                       "ferrite-settings", "ferrite-prs"]:
            with self.subTest(source=source):
                self.write_package(source, '[dependencies]\nhelper = { path = "../helper" }\n')
                with self.assertRaisesRegex(ValueError, f"{source} -> helper -> ferrite-cockpit"):
                    check_boundaries(workspace(self.root))
                self.write_package(source)

    def test_window_chain_takes_the_server_only_for_its_tests(self):
        self.write_package("ferrite-server")
        self.write_package("ferrite-cockpit", '[dev-dependencies]\nferrite-server = { path = "../ferrite-server" }\n')
        check_boundaries(workspace(self.root))
        for table in ["dependencies", "build-dependencies", "target.'cfg(windows)'.dependencies"]:
            with self.subTest(table=table):
                self.write_package("ferrite-pane", f'[{table}]\nhelper = {{ path = "../helper" }}\n')
                self.write_package("helper", '[dependencies]\nserver = { package = "ferrite-server", path = "../ferrite-server", optional = true }\n')
                with self.assertRaisesRegex(ValueError, "ferrite-pane -> helper -> ferrite-server"):
                    check_boundaries(workspace(self.root))

    def test_window_crates_link_the_engine_only_behind_a_feature(self):
        engine = 'ferrite-engine = { path = "../ferrite-engine"'
        self.write_package("ferrite-client", f'[features]\ntest-support = ["dep:ferrite-engine"]\n'
                                             f'[dependencies]\n{engine}, optional = true }}\n'
                                             f'[dev-dependencies]\n{engine} }}\n')
        self.write_package("ferrite-cockpit", '[features]\ndemo = ["ferrite-client/test-support"]\n'
                                              '[dependencies]\nferrite-client = { path = "../ferrite-client" }\n')
        check_boundaries(workspace(self.root))
        for features, dependency in [("", f"{engine} }}"), ("default = []", f"{engine}, optional = false }}"),
                                     ('default = ["ferrite-engine"]', f"{engine}, optional = true }}"),
                                     ('cef = ["ferrite-engine/x"]', f"{engine}, optional = true }}")]:
            with self.subTest(features=features, dependency=dependency):
                self.write_package("ferrite-client", f"[features]\n{features}\n[dependencies]\n{dependency}\n")
                with self.assertRaisesRegex(ValueError, "ferrite-client -> ferrite-engine"):
                    check_boundaries(workspace(self.root))

    def test_a_window_crate_turning_on_a_feature_that_links_the_engine_is_forbidden(self):
        self.write_package("ferrite-client", '[features]\ntest-support = ["dep:ferrite-engine"]\n'
                                             '[dependencies]\nferrite-engine = { path = "../ferrite-engine", optional = true }\n')
        for table in ["dependencies", "build-dependencies", "target.'cfg(windows)'.dependencies"]:
            with self.subTest(table=table):
                self.write_package("ferrite-pane", f'[{table}]\nhelper = {{ path = "../helper", features = ["fixture"] }}\n')
                self.write_package("helper", '[features]\nfixture = ["client/test-support"]\n[dependencies]\n'
                                             'client = { package = "ferrite-client", path = "../ferrite-client" }\n')
                with self.assertRaisesRegex(ValueError, "ferrite-pane -> helper -> ferrite-client -> ferrite-engine"):
                    check_boundaries(workspace(self.root))

    def test_engine_builds_without_gpui(self):
        self.write_package("ferrite-engine", '[dev-dependencies]\nhelper = { path = "../helper" }\n')
        self.write_package("helper", '[dependencies]\nui = { package = "gpui-base", version = "1" }\n')
        with self.assertRaisesRegex(ValueError, "ferrite-engine -> helper -> gpui-base"):
            check_boundaries(workspace(self.root))

    def test_server_builds_without_gpui(self):
        self.write_package("ferrite-server", '[dependencies]\nhelper = { path = "../helper" }\n')
        self.write_package("helper", '[dependencies]\nui = { package = "gpui-base", version = "1" }\n')
        with self.assertRaisesRegex(ValueError, "ferrite-server -> helper -> gpui-base"):
            check_boundaries(workspace(self.root))

    def test_cycles_terminate_and_preserve_reverse_closure(self):
        self.write_package("a", '[dependencies]\nb = { path = "../b" }\n')
        self.write_package("b", '[dependencies]\na = { path = "../a" }\n')
        self.assertEqual(select(workspace(self.root), ["crates/a/src/lib.rs"])["packages"], ["a", "b"])

    def test_missing_member_fails_instead_of_skipping(self):
        (self.root / "Cargo.toml").write_text('[workspace]\nmembers = ["crates/missing"]\n')
        with self.assertRaisesRegex(ValueError, "does not exist"):
            workspace(self.root)

    def test_github_output_matches_cli_decisions(self):
        output = self.root / "outputs"
        stdout = io.StringIO()
        with patch.object(sys, "argv", ["ci_scope.py", "--root", str(self.root), "--github-output", str(output)]), contextlib.redirect_stdout(stdout):
            main()
        result = json.loads(stdout.getvalue())
        self.assertEqual(result["packages"], ["ferrite-cockpit", "ferrite-core", "ferrite-engine", "ferrite-frame"])
        self.assertEqual(output.read_text(), "browser=true\nchecks=true\nmacos=true\npackages=ferrite-cockpit "
                         "ferrite-core ferrite-engine ferrite-frame\nlinux=ferrite-cockpit "
                         "ferrite-core ferrite-engine ferrite-frame\nvendored=\nlinux_vendored=\n")

    def test_a_member_in_no_class_fails(self):
        (self.root / "Cargo.toml").write_text('[workspace]\nmembers = ["crates/*", "tools/helper"]\n')
        (self.root / "tools/helper").mkdir(parents=True)
        (self.root / "tools/helper/Cargo.toml").write_text('[package]\nname = "helper"\nversion = "0.1.0"\n')
        with self.assertRaisesRegex(ValueError, r"in no class: helper \(tools/helper\)"):
            workspace(self.root)

    def test_a_file_embedded_from_outside_its_folder_selects_the_member(self):
        source = self.root / "crates/ferrite-core/src/lib.rs"
        source.parent.mkdir()
        source.write_text('const SKILL: &str = include_str!("../../../skills/core/SKILL.md");\n'
                          'const ICON: &[u8] = include_bytes!(concat!("../../ferrite-engine/icons/", "x.svg"));\n'
                          'const OWN: &str = include_str!("../README.md");\n'
                          '#[cfg(test)]\n#[path = "../../ferrite-engine/src/shared.rs"]\nmod shared;\n')
        packages = workspace(self.root)
        self.assertEqual(packages["ferrite-core"].embeds,
                         ("crates/ferrite-engine/icons", "crates/ferrite-engine/src/shared.rs", "skills/core/SKILL.md"))
        for path in ["skills/core/SKILL.md", "crates/ferrite-engine/icons/x.svg", "crates/ferrite-engine/src/shared.rs"]:
            with self.subTest(path=path):
                self.assertIn("ferrite-core", select(packages, [path])["packages"])
        self.assertFalse(select(packages, ["skills/other/SKILL.md"])["checks"])

    def test_a_push_checks_everything_since_the_newest_commit_whose_run_succeeded(self):
        frame = self.root / "crates/ferrite-frame/src/lib.rs"
        frame.parent.mkdir()
        frame.write_text("fn frame() {}\n")
        checked = self.commit("base")
        frame.write_text("fn frame() { draw(); }\n")
        self.commit("change the frame; its run was cancelled")
        (self.root / "README.md").write_text("Ferrite\n")
        head = self.commit("document")
        # Newest first; the head's own run and commits this clone lacks are passed over.
        outputs = self.scope("--checked", head, "1234567890abcdef1234567890abcdef12345678", checked, "--macos")
        self.assertEqual(outputs["packages"], "ferrite-frame")
        self.assertEqual(outputs["macos"], "true")

    def test_a_push_with_no_checked_commit_it_descends_from_checks_everything(self):
        base = self.commit("base")
        self.git("checkout", "-q", "--orphan", "rewritten")
        self.commit("rewritten history")
        # A first push, an unknown commit, and one a forced push left behind.
        for checked in [[], ["0" * 40], ["1234567890abcdef1234567890abcdef12345678"], [base]]:
            with self.subTest(checked=checked):
                outputs = self.scope("--checked", *checked, "--macos")
                self.assertEqual(outputs["packages"], self.EVERYTHING)
                self.assertEqual(outputs["macos"], "true")

    def test_a_base_with_no_common_history_checks_everything(self):
        base = self.commit("base")
        self.git("checkout", "-q", "--orphan", "unrelated")
        self.commit("unrelated history")
        for revision in [base, "0" * 40]:
            with self.subTest(base=revision):
                self.assertEqual(self.scope("--base", revision)["packages"], self.EVERYTHING)

    def test_invalid_boundary_writes_no_skip_outputs(self):
        self.write_package("ferrite-core", '[dependencies]\ngpui = "1"\n')
        output = self.root / "outputs"
        with patch.object(sys, "argv", ["ci_scope.py", "--root", str(self.root), "--github-output", str(output)]):
            with self.assertRaisesRegex(ValueError, "Forbidden dependency"):
                main()
        self.assertFalse(output.exists())

    def test_renamed_source_to_docs_keeps_deleted_source_in_diff(self):
        source = self.root / "crates/ferrite-core/source.rs"
        source.write_text("fixture")
        base = self.commit("base")
        (self.root / "docs").mkdir()
        source.rename(self.root / "docs/source.md")
        self.commit("rename")
        paths = changed_paths(self.root, base, "HEAD")
        self.assertIn("crates/ferrite-core/source.rs", paths)
        self.assertTrue(select(workspace(self.root), paths)["checks"])

    def test_a_changed_cef_gate_selects_the_packaged_browser(self):
        source = self.root / "crates/ferrite-cockpit/src/lib.rs"
        source.parent.mkdir()
        source.write_text('fn quit() {}\n#[cfg(feature = "cef")]\nfn shutdown() {}\n')
        base = self.commit("base")
        source.write_text('fn quit() { save(); }\n#[cfg(feature = "cef")]\nfn shutdown() {}\n')
        edited = self.commit("edit beside the gate")
        self.assertFalse(changes_cef_gate(self.root, base, edited))
        source.write_text('fn quit() { save(); }\n#[cfg(feature = "cef")]\nfn shutdown() {}\n#[cfg(feature = "browser-smoke")]\nfn probe() {}\n')
        self.commit("add gated code")
        self.assertTrue(changes_cef_gate(self.root, edited, "HEAD"))
        output = self.root / "outputs"
        with patch.object(sys, "argv", ["ci_scope.py", "--root", str(self.root), "--base", edited, "--github-output", str(output)]), \
                contextlib.redirect_stdout(io.StringIO()):
            main()
        self.assertIn("browser=true\n", output.read_text())


class MacosCodeTests(WorkspaceCase):
    """Whether a PR's edit needs macOS: only where no other job of the PR builds the edited code."""

    LIB = "crates/ferrite-core/src/lib.rs"
    # A crate that draws, whose tests Linux does not run.
    DRAWS = "crates/ferrite-frame/src/lib.rs"

    def setUp(self):
        super().setUp()
        self.write_package("ferrite-frame", '[dependencies]\ngpui-kit = "1"\n')

    def write(self, path, text):
        file = self.root / path
        file.parent.mkdir(parents=True, exist_ok=True)
        file.write_text(text)

    def edits(self, before, after, path=LIB):
        """Whether a PR that turns `before` into `after` runs macOS."""
        self.write(path, before)
        base = self.commit("base")
        self.write(path, after)
        self.commit("edit")
        outputs = self.scope("--base", base)
        self.assertEqual(outputs["checks"], "true")
        self.assertNotEqual(outputs["packages"], "")
        return outputs["macos"] == "true"

    def test_an_edit_needs_macos_only_in_code_no_other_job_builds(self):
        gated = "#[cfg(target_os = \"macos\")]\nfn hold() {\n    a();\n}\n"
        self.assertTrue(self.edits(gated, gated.replace("a()", "b()")))
        self.assertTrue(self.edits(gated, gated.replace("    a();\n", "")))
        self.assertFalse(self.edits(gated, gated + "fn next() {}\n"))
        self.assertFalse(self.edits("fn next() {}\n" + gated, gated))

    def test_unix_code_needs_macos_only_in_a_crate_linux_does_not_test(self):
        gated = "#[cfg(unix)]\nfn hold() {\n    a();\n}\n"
        edited = gated.replace("a()", "b()")
        self.assertFalse(self.edits(gated, edited))
        self.assertTrue(self.edits(gated, edited, self.DRAWS))
        # A file a crate that draws takes from one that does not.
        self.write(self.DRAWS, '#[path = "../../ferrite-core/src/shared.rs"]\nmod shared;\n')
        self.assertTrue(self.edits(gated, edited, "crates/ferrite-core/src/shared.rs"))

    def test_linux_code_needs_no_macos_and_a_gate_that_moves_code_from_it_does(self):
        linux, unix = "#[cfg(target_os = \"linux\")]\nfn hold() {}\n", "#[cfg(unix)]\nfn hold() {}\n"
        self.assertFalse(self.edits(linux, linux.replace("{}", "{ a() }")))
        self.assertTrue(self.edits(linux, unix))
        self.assertTrue(self.edits(unix, linux))

    def test_a_vendored_edit_needs_macos_only_in_code_no_other_job_builds(self):
        gated = "#[cfg(target_os = \"macos\")]\nfn hold() {\n    a();\n}\n"
        self.write_package("base", folder="vendor")
        manifest = self.root / "Cargo.toml"
        manifest.write_text(manifest.read_text().replace('"crates/*"', '"crates/*", "vendor/*"'))
        path = "vendor/base/src/lib.rs"
        self.assertTrue(self.edits(gated, gated.replace("a()", "b()"), path))
        self.assertFalse(self.edits(gated, gated + "fn next() {}\n", path))
        unix = gated.replace('target_os = "macos"', "unix")
        self.assertFalse(self.edits(unix, unix.replace("a()", "b()"), path))

    def test_a_gate_added_or_removed_needs_macos_in_a_crate_linux_does_not_test(self):
        # `#[cfg(windows)]` over an item takes it from macOS's build, and from Linux's.
        plain = "const KEEP: usize = 1;\nfn hold() {}\n"
        for gate in ["#[cfg(windows)]\n", "#[cfg(unix)]\n"]:
            with self.subTest(gate=gate):
                self.assertTrue(self.edits(plain, gate + plain, self.DRAWS))
                self.assertTrue(self.edits(gate + plain, plain, self.DRAWS))
                self.assertFalse(self.edits(plain, gate + plain))
                self.assertFalse(self.edits(gate + plain, plain))

    def test_a_dependency_or_feature_change_in_a_member_needs_macos(self):
        # A plain table counts too: a crate or a feature may be the Mac build's alone.
        for table, before, after in [
            ("dependencies", 'keyring = { version = "3", features = ["apple-native"] }', 'keyring = { version = "3" }'),
            ("dev-dependencies", 'nix = "0.31.2"', 'nix = "0.31.3"'),
            ("build-dependencies", 'cc = "1.0"', 'cc = "1.1"'),
            ("features", "default = []", 'default = ["keychain"]\nkeychain = []'),
            ("target.aarch64-apple-darwin.dependencies", "", 'block2 = "0.6"'),
            ("target.\"cfg(target_os = 'macos')\".dependencies", 'block2 = "0.6"', 'block2 = "0.7"'),
            ("target.'cfg(unix)'.dependencies", 'libc = "0.2"', ""),
        ]:
            with self.subTest(table=table):
                manifest = f'[package]\nname = "ferrite-core"\nversion = "0.1.0"\n[{table}]\n'
                self.assertTrue(self.edits(manifest + before, manifest + after, "crates/ferrite-core/Cargo.toml"))

    def test_macos_code_in_a_new_or_a_removed_file_needs_macos(self):
        source = self.root / "crates/ferrite-core/src/power.rs"
        self.write(self.LIB, "")
        base = self.commit("base")
        self.write("crates/ferrite-core/src/power.rs", "#[cfg(target_os = \"macos\")]\nfn sleep() {}\n")
        added = self.commit("add")
        self.assertEqual(self.scope("--base", base)["macos"], "true")
        source.unlink()
        self.commit("remove")
        self.assertEqual(self.scope("--base", added)["macos"], "true")

    def test_a_file_only_such_code_reads_needs_macos(self):
        read = "fn hold() { let icon = include_bytes!(\"../assets/icon.png\"); }\n"
        mac, unix = "#[cfg(target_os = \"macos\")]\n", "#[cfg(unix)]\n"
        for crate, source, needed in [
            (self.LIB, mac + read, True),
            (self.LIB, unix + read, False),
            (self.DRAWS, unix + read, True),
            (self.DRAWS, read, False),
            (self.DRAWS, unix + read + read, False),
            # A comment reads nothing.
            (self.DRAWS, "// Draws icon.png.\n" + unix + read, True),
            # By its name without the ending, as a test names a recording.
            (self.DRAWS, unix + "fn hold() { replay(\"icon\"); }\n", True),
            (self.DRAWS, unix + "fn hold() { replay(\"other-icon.png\"); }\n", False),
            # Nothing says who reads it.
            (self.DRAWS, unix + "fn hold() {}\n", False),
        ]:
            with self.subTest(crate=crate, source=source):
                self.write(crate, source)
                self.assertEqual(self.edits("old", "new", crate.replace("src/lib.rs", "assets/icon.png")), needed)

    def test_a_file_read_by_a_gated_module_needs_macos_when_it_is_removed_too(self):
        self.write(self.LIB, "#[cfg(target_os = \"macos\")]\nmod icons;\n")
        self.write("crates/ferrite-core/src/icons.rs", "const ICON: &[u8] = include_bytes!(\"../assets/icon.png\");\n")
        self.write("crates/ferrite-core/assets/icon.png", "old")
        base = self.commit("base")
        (self.root / "crates/ferrite-core/assets/icon.png").unlink()
        self.commit("remove")
        self.assertEqual(self.scope("--base", base)["macos"], "true")

    def test_the_reason_names_the_file(self):
        self.write(self.LIB, "#[cfg(target_os = \"macos\")]\nfn hold() {}\n")
        base = self.commit("base")
        self.write(self.LIB, "#[cfg(target_os = \"macos\")]\nfn hold() { save(); }\n")
        self.commit("edit")
        out = io.StringIO()
        with patch.object(sys, "argv", ["ci_scope.py", "--root", str(self.root), "--base", base]), contextlib.redirect_stdout(out):
            main()
        self.assertIn(f"macOS: no other job builds it or what reads it: {self.LIB}", json.loads(out.getvalue())["reasons"])


LOCK = """version = 4

[[package]]
name = "gpui-pre"
version = "0.3.3"
dependencies = ["image", "notify 8.0.0"]

[[package]]
name = "ferrite-core"
version = "0.1.0"
dependencies = ["notify 9.0.0", "serde"]

[[package]]
name = "image"
version = "0.25.1"
source = "registry"
checksum = "aa"
dependencies = ["png"]

[[package]]
name = "png"
version = "0.18.0"
source = "registry"
checksum = "bb"

[[package]]
name = "notify"
version = "8.0.0"
source = "registry"
checksum = "cc"

[[package]]
name = "notify"
version = "9.0.0"
source = "registry"
checksum = "dd"

[[package]]
name = "serde"
version = "1.0.0"
source = "registry"
checksum = "ee"
"""


class DependencyChangeTests(WorkspaceCase):
    """What a changed Cargo.lock or root Cargo.toml selects, by what each build takes from it."""

    def setUp(self):
        super().setUp()
        self.manifest = self.root / "Cargo.toml"
        self.manifest.write_text('''[workspace]
members = ["crates/*", "vendor/*"]
[profile.dev.package.gpui-pre]
opt-level = 2
''')
        self.write_package("gpui-pre", '[dependencies]\nimage = "0.25"\nnotify = "8"\n', "vendor")
        self.write_package("ferrite-core", '[dependencies]\nnotify = "9"\nserde = "1"\n')
        self.lock = self.root / "Cargo.lock"
        self.lock.write_text(LOCK)

    def after(self, path, old, new):
        """What a change of `old` to `new` in `path` selects."""
        base = self.commit("base")
        self.assertIn(old, path.read_text())
        path.write_text(path.read_text().replace(old, new))
        self.commit("change")
        return self.scope("--base", base)

    def test_a_lock_change_no_vendored_crate_uses_leaves_the_vendored_tests_out(self):
        outputs = self.after(self.lock, 'version = "1.0.0"\nsource = "registry"\nchecksum = "ee"',
                             'version = "1.0.1"\nsource = "registry"\nchecksum = "ff"')
        self.assertEqual(outputs["vendored"], "")
        self.assertEqual(outputs["packages"], self.EVERYTHING)
        self.assertEqual(outputs["checks"], "true")
        # The Mac build may be the only one that has the crate.
        self.assertEqual(outputs["macos"], "true")

    def test_a_dependency_added_to_a_ferrite_crate_leaves_the_vendored_tests_out(self):
        self.assertEqual(self.after(self.lock, '["notify 9.0.0", "serde"]', '["image", "notify 9.0.0", "serde"]')["vendored"], "")

    def test_a_lock_change_below_a_vendored_crate_selects_the_vendored_tests(self):
        for what, old, new in [
            ("a new version of what a dependency needs", 'version = "0.18.0"', 'version = "0.18.1"'),
            ("new contents", 'checksum = "bb"', 'checksum = "b2"'),
            ("another source", 'version = "0.18.0"\nsource = "registry"', 'version = "0.18.0"\nsource = "git"'),
            ("a new dependency", '["image", "notify 8.0.0"]', '["image", "notify 8.0.0", "serde"]'),
            ("another version already in the tree", '["image", "notify 8.0.0"]', '["image", "notify 9.0.0"]'),
        ]:
            with self.subTest(what):
                self.lock.write_text(LOCK)
                self.assertEqual(self.after(self.lock, old, new)["vendored"], "gpui-pre")

    def test_an_entry_only_spelled_otherwise_leaves_the_vendored_tests_out(self):
        # Cargo drops the version from a name once one version is left.
        nine = '[[package]]\nname = "notify"\nversion = "9.0.0"\nsource = "registry"\nchecksum = "dd"\n'
        self.lock.write_text(LOCK)
        base = self.commit("base")
        self.lock.write_text(LOCK.replace(nine, "").replace('"notify 9.0.0", ', "").replace("notify 8.0.0", "notify"))
        self.commit("one version left")
        self.assertEqual(self.scope("--base", base)["vendored"], "")

    def test_a_git_source_is_found_by_its_name_without_the_commit(self):
        # Cargo leaves the commit out where a dependency names its source.
        git = '\n[[package]]\nname = "png"\nversion = "0.18.0"\nsource = "git+https://example.invalid/png#aa11"\n'
        self.lock.write_text(LOCK.replace('["png"]', '["png 0.18.0 (git+https://example.invalid/png)"]') + git)
        self.assertEqual(self.after(self.lock, "#aa11", "#bb22")["vendored"], "gpui-pre")

    def test_a_root_manifest_comment_leaves_the_vendored_tests_out(self):
        outputs = self.after(self.manifest, "[workspace]", "# Why.\n[workspace]")
        self.assertEqual(outputs["vendored"], "")
        self.assertEqual(outputs["packages"], self.EVERYTHING)

    def test_a_root_manifest_setting_selects_the_vendored_tests(self):
        self.assertEqual(self.after(self.manifest, "opt-level = 2", "opt-level = 1")["vendored"], "gpui-pre")

    def test_a_lock_with_nothing_to_compare_selects_the_vendored_tests(self):
        self.lock.unlink()
        base = self.commit("no lock")
        self.lock.write_text(LOCK)
        self.commit("add the lock")
        self.assertEqual(self.scope("--base", base)["vendored"], "gpui-pre")

    def test_another_input_beside_the_lock_still_selects_the_vendored_tests(self):
        source = self.root / "vendor/gpui-pre/src/lib.rs"
        source.parent.mkdir()
        source.write_text("fn paint() {}\n")
        workflow = self.root / ".github/workflows/ci.yml"
        workflow.parent.mkdir(parents=True)
        workflow.write_text("name: CI\n")
        for path in [source, workflow]:
            with self.subTest(path=path.name):
                self.lock.write_text(LOCK)
                base = self.commit("base")
                self.lock.write_text(LOCK.replace('checksum = "ee"', 'checksum = "ff"'))
                path.write_text(path.read_text() + "\n")
                self.commit("change both")
                self.assertEqual(self.scope("--base", base)["vendored"], "gpui-pre")

    def test_full_ci_selects_the_vendored_tests_whatever_changed(self):
        base = self.commit("base")
        self.lock.write_text(LOCK.replace('checksum = "ee"', 'checksum = "ff"'))
        self.commit("change")
        self.assertEqual(self.scope("--base", base, "--full")["vendored"], "gpui-pre")
        self.assertEqual(self.scope()["vendored"], "gpui-pre")


if __name__ == "__main__":
    unittest.main()
