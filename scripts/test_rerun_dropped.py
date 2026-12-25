import json
from pathlib import Path
import re
import unittest

from rerun_dropped import verdict

ROOT = Path(__file__).resolve().parents[1]
# Real runs by id, as GitHub's API gave them, less the fields nothing here
# reads. `runs` holds what else had run for the branch when the run ended.
RUNS = json.loads((ROOT / "scripts/tests/dropped-runs.json").read_text(encoding="utf-8"))


class VerdictTests(unittest.TestCase):
    def reruns(self, run: str, reason: str) -> None:
        rerun, why = verdict(**RUNS[run])
        self.assertTrue(rerun, why)
        self.assertIn(reason, why)

    def leaves(self, run: str, reason: str) -> None:
        rerun, why = verdict(**RUNS[run])
        self.assertFalse(rerun, why)
        self.assertIn(reason, why)

    def test_a_run_with_a_dropped_job_is_rerun(self):
        self.reruns("51760981547", "macOS checks and tests")
        self.reruns("51733868247", "macos-latest")

    def test_a_run_with_several_dropped_jobs_is_rerun(self):
        self.reruns("51110442624", "macOS vendored tests, macOS checks, macOS tests")

    def test_a_second_attempt_that_was_dropped_too_is_left(self):
        self.leaves("51695726642", "rerun already")

    def test_a_run_whose_own_checks_failed_is_left(self):
        self.leaves("51733868494", "no job was dropped")

    def test_a_dropped_job_beside_one_that_failed_by_itself_is_left(self):
        self.leaves("51338981383", "windows-latest")
        self.leaves("50943889129", "macOS checks")

    def test_a_cancelled_run_is_left(self):
        self.leaves("51242507937", "cancelled")
        self.leaves("51242508094", "cancelled")

    def test_a_run_a_newer_push_replaced_is_left(self):
        self.leaves("51393195775", "newer run")

    def test_a_run_an_ignored_label_started_replaces_nothing(self):
        dropped = RUNS["51760981547"]
        label = {"id": 1, "run_number": dropped["run"]["run_number"] + 1, "conclusion": "skipped"}
        self.assertTrue(verdict(dropped["run"], dropped["jobs"], [*dropped["runs"], label])[0])

    def test_the_workflow_watches_workflows_that_exist(self):
        workflows = ROOT / ".github/workflows"
        watched = re.search(r"workflows: \[(.+)\]", (workflows / "rerun-dropped.yml").read_text(encoding="utf-8"))
        names = {re.search(r"^name: (.+)$", path.read_text(encoding="utf-8"), re.M).group(1)
                 for path in workflows.glob("*.yml")}
        self.assertLessEqual(set(watched.group(1).split(", ")), names)


if __name__ == "__main__":
    unittest.main()
