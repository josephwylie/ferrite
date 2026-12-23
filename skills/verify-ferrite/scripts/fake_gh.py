#!/usr/bin/env python3
"""A `gh` that changes nothing on GitHub: it writes down how it was called and
answers from a folder, so a run can press Merge, Close or Approve.

    fake_gh.py install <dir> [--pr OWNER/REPO#N]   put `gh` in <dir>/bin
    PATH=<dir>/bin:$PATH FERRITE_GH=<dir>/bin/gh fv launch
                                                   the run's `gh` is this one
    fake_gh.py set <dir> KEY=JSON ...              change the pull request
    fake_gh.py refuse <dir> VERB "words"           fail VERB with these words
    fake_gh.py calls <dir>                         every call, one JSON a line

`<dir>/pr.json` is the pull request, in GitHub's GraphQL names. A write the
fake takes changes it, so the next read shows it. A VERB is `merge`, `close`,
`reopen`, `ready`, `review`, `comment`, `log`, a mutation's name, or `read`
for every read; no words end it.

`install --real <gh>` answers reads with that `gh` instead, for a public pull
request. Writes still stop here, always.
"""

import json
import os
import subprocess
import sys
import time
from pathlib import Path

NODES = {"nodes": [], "pageInfo": {"hasNextPage": False, "hasPreviousPage": False}}


def fresh(repository, number):
    return {
        "number": number,
        "title": "Rows keep their height",
        "url": f"https://github.com/{repository}/pull/{number}",
        "body": "Live rows reserve their status line.",
        "isDraft": False,
        "state": "OPEN",
        "mergeable": "MERGEABLE",
        "mergeStateStatus": "CLEAN",
        "baseRefName": "main",
        "headRefName": "fix/rows",
        "headRefOid": "a" * 40,
        "isCrossRepository": False,
        "author": {"login": "ada", "avatarUrl": None},
        "updatedAt": "2026-12-22T10:00:00Z",
        "changedFiles": 3,
        "additions": 42,
        "deletions": 12,
        "viewerDidAuthor": False,
        "autoMergeRequest": None,
        "isInMergeQueue": False,
        "checks": [{"__typename": "CheckRun", "name": "test", "status": "COMPLETED", "conclusion": "SUCCESS"}],
        "reviews": NODES,
        "comments": NODES,
        "reviewThreads": NODES,
        "repository": {
            "mergeCommitAllowed": False,
            "squashMergeAllowed": True,
            "rebaseMergeAllowed": True,
            "autoMergeAllowed": False,
            "viewerDefaultMergeMethod": "SQUASH",
        },
    }


class Folder:
    def __init__(self, path):
        self.path = Path(path)

    def read(self, name, default):
        file = self.path / name
        return json.loads(file.read_text("utf-8")) if file.exists() else default

    def write(self, name, value):
        file = self.path / name
        fresh = file.with_suffix(f".{os.getpid()}")
        fresh.write_text(json.dumps(value, indent=1), "utf-8")
        fresh.replace(file)

    def note(self, args):
        with open(self.path / "calls.jsonl", "a", encoding="utf-8") as calls:
            calls.write(json.dumps(args) + "\n")


def verb(args):
    """What a call would write, or `None` for a read."""
    if args[:1] == ["pr"]:
        return None if args[1:2] in (["view"], ["list"], ["checks"], ["diff"]) else args[1]
    if args[:2] == ["run", "view"]:
        return "log"
    if args[:2] == ["api", "graphql"]:
        query = next((arg for arg in args if arg.startswith("query=")), "")
        if not query.startswith("query=mutation"):
            return None
        return query.split("{", 1)[1].split("(", 1)[0].strip()
    if args[:1] == ["api"]:
        writes = ("-X", "--method", "-f", "-F", "--field", "--raw-field", "--input")
        return "api" if any(arg.split("=")[0] in writes for arg in args) else None
    return args[0] if args else "gh"


def field(args, name):
    prefix = f"{name}="
    return next((arg[len(prefix):] for arg in args if arg.startswith(prefix)), "")


def take(pr, act, args):
    """The pull request once GitHub has done `act`."""
    if act == "merge":
        if "--disable-auto" in args:
            pr["autoMergeRequest"] = None
        elif "--auto" in args:
            method = next(way for way in ("squash", "rebase", "merge") if f"--{way}" in args)
            pr["autoMergeRequest"] = {"mergeMethod": method.upper()}
        else:
            pr["state"] = "MERGED"
    elif act == "close":
        pr["state"] = "CLOSED"
    elif act == "reopen":
        pr["state"] = "OPEN"
    elif act == "ready":
        pr["isDraft"] = "--undo" in args
    elif act in ("review", "comment"):
        body = field(args, "--body")
        said = {"id": f"said-{time.time_ns()}", "author": {"login": "you"}, "body": body}
        now = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
        if act == "comment":
            pr["comments"] = {**pr["comments"], "nodes": pr["comments"]["nodes"] + [{**said, "createdAt": now}]}
        else:
            states = {"--approve": "APPROVED", "--request-changes": "CHANGES_REQUESTED"}
            state = next((state for flag, state in states.items() if flag in args), "COMMENTED")
            node = {**said, "state": state, "submittedAt": now}
            pr["reviews"] = {**pr["reviews"], "nodes": pr["reviews"]["nodes"] + [node]}
    else:
        for thread in pr["reviewThreads"]["nodes"]:
            if thread["id"] != field(args, "thread"):
                continue
            if act == "addPullRequestReviewThreadReply":
                now = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
                reply = {"id": f"said-{time.time_ns()}", "author": {"login": "you"}, "createdAt": now}
                thread["comments"]["nodes"].append({**reply, "body": field(args, "body")})
            else:
                thread["isResolved"] = act == "resolveReviewThread"
                thread["viewerCanResolve"] = not thread["isResolved"]
                thread["viewerCanUnresolve"] = thread["isResolved"]


def answer(folder, args):
    pr = folder.read("pr.json", None)
    if args[:2] == ["pr", "view"]:
        pr["statusCheckRollup"] = pr["checks"]
        return pr
    asked = f"{field(args, 'o')}/{field(args, 'n')}"
    if f"/{asked}/pull/" not in pr["url"]:
        # Another repository's pull request of the same number.
        pr["title"] = f"A stranger's, in {asked}"
        pr["url"] = f"https://github.com/{asked}/pull/{pr['number']}"
    checks = {"contexts": {"nodes": pr["checks"], "pageInfo": NODES["pageInfo"]}}
    pr["commits"] = {"nodes": [{"commit": {"statusCheckRollup": checks}}]}
    return {"data": {"repository": {**pr["repository"], "pullRequest": pr}}}


def gh(folder, args):
    act = verb(args)
    folder.note(args)
    settings = folder.read("settings.json", {})
    time.sleep(settings.get("slow", 0))
    real = settings.get("real")
    refusal = settings.get("refuse", {}).get(act or "read")
    if act and real:
        refusal = "this gh writes nothing"
    if refusal and (act != "log" or not real):
        print(refusal, file=sys.stderr)
        return 1
    if act is None or (act == "log" and real):
        if real:
            env = {**os.environ, **settings["env"]}
            return subprocess.run([real, *args], env=env, stdin=subprocess.DEVNULL).returncode
        print(json.dumps(answer(folder, args)))
        return 0
    if act == "log":
        print(settings.get("log", "test\tRun tests\t2026-12-22T10:00:00Z error: rows moved"))
        return 0
    pr = folder.read("pr.json", None)
    take(pr, act, args)
    folder.write("pr.json", pr)
    if args[0] == "api":
        print("{}")
    return 0


def install(folder, options):
    folder.path.mkdir(parents=True, exist_ok=True)
    (folder.path / "bin").mkdir(exist_ok=True)
    repository, number = "example/rows", 48
    settings = {}
    while options:
        option, value, *options = options
        if option == "--pr":
            repository, number = value.split("#")
        elif option == "--real":
            kept = {name: os.environ[name] for name in ("HOME", "USERPROFILE", "APPDATA") if name in os.environ}
            settings = {"real": value, "env": kept}
    folder.write("pr.json", fresh(repository, int(number)))
    folder.write("settings.json", settings)
    call = [sys.executable, os.path.abspath(__file__), "gh", str(folder.path.resolve())]
    program = folder.path / "bin" / "gh"
    if os.name != "nt":
        program.write_text("#!/bin/sh\nexec " + " ".join(f"'{part}'" for part in call) + ' "$@"\n')
        program.chmod(0o755)
        return
    # Windows starts only an .exe by its bare name.
    source = folder.path / "gh.rs"
    source.write_text(
        "fn main() {\n"
        f"    let call = {json.dumps(call)};\n"
        "    let status = std::process::Command::new(call[0]).args(&call[1..])"
        ".args(std::env::args_os().skip(1)).status().unwrap();\n"
        "    std::process::exit(status.code().unwrap_or(1));\n"
        "}\n",
        "utf-8",
    )
    subprocess.run(["rustc", "-o", f"{program}.exe", str(source)], check=True)


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    command, path, *rest = sys.argv[1:]
    folder = Folder(path)
    if command == "gh":
        sys.exit(gh(folder, rest))
    if command == "install":
        install(folder, rest)
    elif command == "set":
        pr = folder.read("pr.json", None)
        pr.update((key, json.loads(value)) for key, value in (change.split("=", 1) for change in rest))
        folder.write("pr.json", pr)
    elif command == "refuse":
        settings = folder.read("settings.json", {})
        settings.setdefault("refuse", {})[rest[0]] = rest[1]
        folder.write("settings.json", settings)
    elif command == "calls":
        calls = folder.path / "calls.jsonl"
        print(calls.read_text("utf-8") if calls.exists() else "", end="")
    else:
        sys.exit(__doc__)


main()
