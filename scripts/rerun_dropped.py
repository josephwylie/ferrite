#!/usr/bin/env python3
"""Rerun a run's failed jobs once when it failed only because GitHub dropped a job.

GitHub cancels a job that waits too long for a runner, and the summary jobs
that need it then fail the run. .github/workflows/rerun-dropped.yml runs this
as each run ends. Ask about any run with:

    python3 scripts/rerun_dropped.py <run id>

Add --rerun to rerun its failed jobs when the answer is yes.
"""

import argparse
import json
import subprocess


def verdict(run: dict, jobs: list[dict], runs: list[dict]) -> tuple[bool, str]:
    """Whether to rerun `run`, and why. `jobs` are its attempt's jobs and
    `runs` its workflow's runs for the same branch and event, all as GitHub's
    API gives them."""
    if run["run_attempt"] != 1:
        return False, "it was rerun already"
    if run["conclusion"] != "failure":
        return False, f"its conclusion is {run['conclusion']}, not failure"
    dropped = [job for job in jobs if job["conclusion"] == "cancelled" and not job["steps"]]
    if not dropped:
        return False, "no job was dropped"
    # A summary job starts once the jobs it needs have ended. A failed job
    # that started before a job was dropped failed by itself.
    first = min(job["completed_at"] for job in dropped)
    failed = [job["name"] for job in jobs if job not in dropped
              and job["conclusion"] not in ("success", "skipped") and job["started_at"] < first]
    if failed:
        return False, f"it also failed by itself: {', '.join(failed)}"
    # A rerun joins its concurrency group again, so it would cancel a newer
    # push's run. A label the workflow ignores starts a run that is skipped.
    if any(other["run_number"] > run["run_number"] and other["conclusion"] != "skipped" for other in runs):
        return False, "a newer run replaced it"
    return True, f"GitHub dropped {', '.join(job['name'] for job in dropped)}"


def api(path: str, *args: str, method: str = "GET") -> dict:
    result = subprocess.run(["gh", "api", "-X", method, f"repos/{{owner}}/{{repo}}/actions/{path}", *args],
                            check=True, stdout=subprocess.PIPE)
    return json.loads(result.stdout or "{}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("run", type=int)
    parser.add_argument("--rerun", action="store_true")
    args = parser.parse_args()
    run = api(f"runs/{args.run}")
    jobs = api(f"runs/{args.run}/attempts/{run['run_attempt']}/jobs", "-f", "per_page=100")["jobs"]
    runs = api(f"workflows/{run['workflow_id']}/runs", "-f", f"branch={run['head_branch']}",
               "-f", f"event={run['event']}")["workflow_runs"]
    rerun, reason = verdict(run, jobs, runs)
    print(f"{'Rerun' if rerun else 'No rerun'}: {reason}.")
    if rerun and args.rerun:
        api(f"runs/{args.run}/rerun-failed-jobs", method="POST")


if __name__ == "__main__":
    main()
