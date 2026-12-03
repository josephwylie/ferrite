"""The forge a look run reads: GitHub's API, answered on a Unix socket.

Ferrite runs the host's own `gh` (the common bins come before PATH, so no
stand-in on PATH can take its place). The run gives that `gh` a config of its
own (GH_CONFIG_DIR) whose `http_unix_socket` sends every request, unencrypted,
to the socket served here, and a token of its own (GH_TOKEN), so the
operator's login is never read and nothing leaves the machine. The list
answers with the prototype's pull requests; anything else finds none.

Python on Windows serves no Unix socket, so there the forge is not served
(`Forge.served`) and the run's repo never gets the GitHub origin that would
send `gh` to the network.
"""

import json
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


def answer(method, path, body):
    if method == "GET":
        return {"login": LOGIN} if path.rstrip("/").endswith("/user") else {}
    query = json.loads(body or b"{}").get("query", "")
    if "pullRequests(first:" in query:
        nodes = [node(*row) for row in PULL_REQUESTS] if "states:[OPEN]" in query else []
        return {"data": {"repository": {"pullRequests": {"pageInfo": {"hasNextPage": False}, "nodes": nodes}}}}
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
