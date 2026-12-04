"""Stand in for an ACP agent by replaying what one wrote (a capture_acp.py
`.jsonl`) in step with its client: a response waits for the request with
its id, and a request the agent made waits for the client's answer.

  replay_acp.py FIXTURE HEARD

appends every line the client sent to HEARD.
"""

import json
import sys

fixture = [json.loads(line) for line in open(sys.argv[1]) if line.strip()]
heard = open(sys.argv[2], "a")


sent = []


def until(wanted):
    """Wait for a line the client sent, earlier or from now on."""
    if any(wanted(message) for message in sent):
        return
    for line in sys.stdin:
        heard.write(line)
        heard.flush()
        sent.append(json.loads(line))
        if wanted(sent[-1]):
            return
    sys.exit(0)


for message in fixture:
    answers = "id" in message and "method" not in message
    if answers:
        until(lambda sent: sent.get("id") == message["id"] and "method" in sent)
    print(json.dumps(message), flush=True)
    if "id" in message and "method" in message:
        until(lambda sent: sent.get("id") == message["id"] and "method" not in sent)
until(lambda _: False)
