"""Drive one ACP agent (`agy acp`, `grok agent stdio`) through one turn
and record both directions.

  CAPTURE_BIN=agy CAPTURE_ARGS=acp CAPTURE_CWD=/tmp/agy-cap \
  CAPTURE_OUT=agy-turn-1.5.23 python3 capture_acp.py "the prompt"

writes CAPTURE_OUT.jsonl (what the agent wrote) and CAPTURE_OUT.host.jsonl
(what was sent to it). Every `session/request_permission` is answered with
its `allow_once` option. The request ids are the ones AcpSession uses: 1 for
initialize, 2 for session/new, 3 for the prompt. CAPTURE_CWD and HOME are
written as /workspace and /home/operator, and agy's account tier as
"redacted".
"""

import json
import os
import subprocess
import sys

BIN = os.environ["CAPTURE_BIN"]
ARGS = os.environ.get("CAPTURE_ARGS", "").split()
CWD = os.path.realpath(os.environ["CAPTURE_CWD"])
OUT = os.environ["CAPTURE_OUT"]
HOME = os.path.expanduser("~")


def redact(line):
    message = json.loads(line)
    if isinstance(message.get("result"), dict):
        tier = message["result"].get("_meta", {}).get("antigravity", {})
        if isinstance(tier.get("tier"), dict):
            tier["tier"] = {"name": "redacted"}
            line = json.dumps(message) + "\n"
    return line.replace(CWD, "/workspace").replace(HOME, "/home/operator")


agent = subprocess.Popen(
    [BIN, *ARGS],
    cwd=CWD,
    stdin=subprocess.PIPE,
    stdout=subprocess.PIPE,
    stderr=subprocess.DEVNULL,
    text=True,
)
said = open(f"{OUT}.jsonl", "w")
sent = open(f"{OUT}.host.jsonl", "w")


def send(message):
    line = json.dumps(message)
    sent.write(redact(line) + "\n")
    agent.stdin.write(line + "\n")
    agent.stdin.flush()


def until(rpc_id):
    """Read the agent until the response to `rpc_id`, answering permissions."""
    for line in agent.stdout:
        said.write(redact(line))
        message = json.loads(line)
        if message.get("method") == "session/request_permission":
            option = next(o for o in message["params"]["options"] if o["kind"] == "allow_once")
            send({"jsonrpc": "2.0", "id": message["id"],
                  "result": {"outcome": {"outcome": "selected", "optionId": option["optionId"]}}})
        if message.get("id") == rpc_id and "method" not in message:
            if "error" in message:
                sys.exit(f"{rpc_id}: {message['error']}")
            return message["result"]
    sys.exit("the agent closed")


send({"jsonrpc": "2.0", "id": 1, "method": "initialize",
      "params": {"protocolVersion": 1, "clientCapabilities": {}}})
until(1)
send({"jsonrpc": "2.0", "id": 2, "method": "session/new", "params": {"cwd": CWD, "mcpServers": []}})
session = until(2)["sessionId"]
send({"jsonrpc": "2.0", "id": 3, "method": "session/prompt",
      "params": {"sessionId": session, "prompt": [{"type": "text", "text": sys.argv[1]}]}})
until(3)
agent.terminate()
