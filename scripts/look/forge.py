"""The forge a look run reads: GitHub's API, answered on a Unix socket.

Ferrite runs the host's own `gh` (the common bins come before PATH, so no
stand-in on PATH can take its place). The run gives that `gh` a config of its
own (GH_CONFIG_DIR) whose `http_unix_socket` sends every request, unencrypted,
to the socket served here, and a token of its own (GH_TOKEN), so the
operator's login is never read and nothing leaves the machine. The list
answers with the prototype's pull requests, and #566 reads whole as the
prototype's open pull request, the one on the run repo's
feat/one-token-set; anything else finds none.

Python on Windows serves no Unix socket, so there the forge is not served
(`Forge.served`) and the run's repo never gets the GitHub origin that would
send `gh` to the network.
"""

import json
import re
import shutil
import socketserver
import threading
from datetime import datetime, timedelta, timezone
from http.server import BaseHTTPRequestHandler
from pathlib import Path

LOGIN = "josephwylie"
REPOSITORY = "https://github.com/look/ferrite"

# The prototype's list (prototype.html, prsPane): number, title, head branch,
# minutes since it last changed, its head commit's checks rolled up.
PULL_REQUESTS = [
    (567, "Review slot resizes with the seam", "feat/review-seam", 12, "PENDING"),
    (566, "One token set for every surface", "feat/one-token-set", 0, "PENDING"),
    (560, "Server::serve sleeps until a client wakes it", "perf/serve-sleep", 4, "SUCCESS"),
    (558, "Find marks native text", "fix/find-native", 12, None),
    (549, "Windows build on DirectX 11", "fix/dx11-build", 40, "FAILURE"),
]


def env(folder):
    """What the run's processes need to read the forge from `folder`."""
    return {"GH_CONFIG_DIR": str(folder), "GH_TOKEN": "look-fixture", "GH_NO_UPDATE_NOTIFIER": "1",
            "GH_PROMPT_DISABLED": "1"}


def node(number, title, head, minutes, checks):
    updated = datetime.now(timezone.utc) - timedelta(minutes=minutes, seconds=10)
    rollup = {"state": checks} if checks else None
    return {"number": number, "title": title, "url": f"{REPOSITORY}/pull/{number}", "state": "OPEN",
            "isDraft": False, "headRefName": head, "baseRefName": "main",
            "updatedAt": updated.strftime("%Y-%m-%dT%H:%M:%SZ"), "author": {"login": LOGIN},
            "commits": {"nodes": [{"commit": {"statusCheckRollup": rollup}}]}}


def ago(minutes):
    return (datetime.now(timezone.utc) - timedelta(minutes=minutes)).strftime("%Y-%m-%dT%H:%M:%SZ")


# The prototype's open pull request (prototype.html, the panel's `pr`
# tab): its checks all pass, one review comment.
OPEN_PR = 566
# The commit each head branch stands on in the run's repo (scenes.py's
# seed_repo): a pull request on it reads as pushed and in step.
HEAD_OIDS = {}
CHECKS = ("build", "nextest", "clippy", "fmt", "census", "tangle", "look")


def rollup():
    """#566's head commit's checks, every one passed."""
    checks = [{"__typename": "CheckRun", "name": name, "status": "COMPLETED", "conclusion": "SUCCESS",
               "detailsUrl": f"{REPOSITORY}/actions/runs/{n}"} for n, name in enumerate(CHECKS)]
    return {"nodes": [{"commit": {"statusCheckRollup": {"contexts": {
        "pageInfo": {"hasNextPage": False, "endCursor": None}, "nodes": checks}}}}]}


def detail(number):
    """Pull request `number` read whole; the prototype draws only #566."""
    row = next((row for row in PULL_REQUESTS if row[0] == number), None)
    if row is None or number != OPEN_PR:
        return None
    _, title, head, minutes, _ = row
    thread = {"id": "t1", "isResolved": False, "isOutdated": False, "path": "crates/ferrite-pane/src/tabs.rs",
              "startLine": None, "line": 3, "originalStartLine": None, "originalLine": 3, "diffSide": "RIGHT",
              "comments": {"pageInfo": {"hasNextPage": False, "endCursor": None},
                           "nodes": [{"id": "c1", "author": {"login": "review-bot"},
                                      "body": "Unused import in panel/tabs.rs", "createdAt": ago(5),
                                      "diffHunk": "@@ -1,3 +1,3 @@\n use gpui::rgb;"}]}}
    return {"number": number, "title": title, "url": f"{REPOSITORY}/pull/{number}",
            "body": "Nav, panel, transcript and composer read from one token set.", "isDraft": False,
            "state": "OPEN", "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN", "baseRefName": "main",
            "headRefName": head, "headRefOid": HEAD_OIDS.get(head, ""), "isCrossRepository": False,
            "author": {"login": LOGIN, "avatarUrl": None}, "updatedAt": ago(minutes), "changedFiles": 9,
            "additions": 212, "deletions": 340,
            "commits": rollup(), "reviews": {"pageInfo": {"hasPreviousPage": False}, "nodes": []},
            "comments": {"pageInfo": {"hasPreviousPage": False}, "nodes": []},
            "reviewThreads": {"pageInfo": {"hasPreviousPage": False}, "nodes": [thread]}}


def branches(query, variables):
    """Each branch's pull requests (an alias per branch and lifecycle,
    `pullRequests(headRefName:$bN, states:[...])`): the open #566 for its
    head, nothing finished, nothing for another branch."""
    found = {}
    for alias, name, states in re.findall(r"(\w+):pullRequests\(headRefName:\$(\w+), states:\[([A-Z,]+)\]", query):
        found[alias] = {"nodes": [
            {"number": number, "state": "OPEN", "headRefOid": HEAD_OIDS.get(head, ""), "headRefName": head,
             "createdAt": ago(minutes), "closedAt": None, "isCrossRepository": False,
             "headRepository": {"nameWithOwner": REPOSITORY.removeprefix("https://github.com/")}}
            for number, _, head, minutes, _ in PULL_REQUESTS
            if number == OPEN_PR and head == variables.get(name) and states == "OPEN"]}
    return {"data": {"repository": found}}


def branch(head):
    """`gh pr view`'s question (`PullRequestForBranch`): the open #566 on
    its head, nothing on another branch."""
    nodes = [{"id": f"PR_{number}", "number": number, "title": title, "url": f"{REPOSITORY}/pull/{number}",
              "state": "OPEN", "isDraft": False, "mergeable": "MERGEABLE", "baseRefName": "main",
              "headRefName": head, "isCrossRepository": False, "statusCheckRollup": rollup(),
              "headRepositoryOwner": {"id": "U_look", "login": "look"}}
             for number, title, pr_head, _, _ in PULL_REQUESTS if number == OPEN_PR and pr_head == head]
    return {"data": {"repository": {"pullRequests": {"nodes": nodes}, "defaultBranchRef": {"name": "main"}}}}


def answer(method, path, body):
    if method == "GET":
        return {"login": LOGIN} if path.rstrip("/").endswith("/user") else {}
    asked = json.loads(body or b"{}")
    query = asked.get("query", "")
    variables = asked.get("variables") or {}
    if "query PullRequestForBranch(" in query:
        return branch(variables.get("headRefName"))
    if "pullRequests(headRefName:" in query:
        return branches(query, variables)
    if "pullRequests(first:" in query:
        nodes = [node(*row) for row in PULL_REQUESTS] if "states:[OPEN]" in query else []
        return {"data": {"repository": {"pullRequests": {"pageInfo": {"hasNextPage": False}, "nodes": nodes}}}}
    asked = re.search(r"pullRequest\(number:(\d+)\)", query)
    if asked:
        return {"data": {"repository": {"pullRequest": detail(int(asked.group(1)))}}}
    return {"data": {"repository": {}}}


class Handler(BaseHTTPRequestHandler):
    def reply(self):
        length = int(self.headers.get("Content-Length") or 0)
        out = json.dumps(answer(self.command, self.path, self.rfile.read(length))).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(out)))
        self.end_headers()
        self.wfile.write(out)

    do_GET = do_POST = reply

    def address_string(self):
        return "look"

    def log_message(self, *_):
        pass


if hasattr(socketserver, "UnixStreamServer"):
    class Server(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
        daemon_threads = True


class Forge:
    """The socket and the config pointing `gh` at it, from `start` to `stop`."""

    def __init__(self, folder):
        self.folder = Path(folder)
        self.server = None

    def start(self):
        shutil.rmtree(self.folder, ignore_errors=True)
        self.folder.mkdir(parents=True)
        socket = self.folder / "gh.sock"
        (self.folder / "config.yml").write_text(f"http_unix_socket: {socket}\ntelemetry: disabled\n")
        (self.folder / "hosts.yml").write_text(
            f"github.com:\n    user: {LOGIN}\n    oauth_token: look-fixture\n    git_protocol: https\n")
        if "Server" in globals():
            self.server = Server(str(socket), Handler)
            threading.Thread(target=self.server.serve_forever, daemon=True).start()

    @property
    def served(self):
        return self.server is not None

    def stop(self):
        if self.server:
            self.server.shutdown()
            self.server.server_close()
            self.server = None
        shutil.rmtree(self.folder, ignore_errors=True)
