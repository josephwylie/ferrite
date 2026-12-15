---
status: accepted
date: 2026-12-15
---

# An Endpoint has a home, where its places are taken

ADR 0056 held a self-hosted model server as an account of Claude, the
same on every linked computer. Three things it cut stood between the
operator and using one from anywhere: a server listening only on its
own computer's loopback served that computer alone; nothing started a
server that was down or stopped one left idle; and nothing kept more
Sessions off a server than it has slots, so a second Thread queued
inside the server for the whole of another's turn, or ran it out of
memory. The operator wants a Thread on any computer to run on such a
server with nothing to set up, the server started when needed and
stopped when idle, and no more Sessions on it than it has slots.
Nothing ever falls back to another account.

## Decision

### Home

An Endpoint has a **home**: the computer whose Server added it, the one
that proved it could reach the address (`Endpoint::home`, a `ServerId`
stamped when it is connected, never typed). The home is part of the
record and of `Record::rank`, so the account set still merges
commutatively, associatively and idempotently, which its property tests
check with homes among the states.

How the home hosts it stays on the home (`Hosting`): how many Sessions
it takes at once (`slots`), and its power, a start command and,
optionally, a stop command with the idle minutes after which it runs.
No stop without a start, no idle minutes without a stop. A command is a
non-empty line run as a Settings command is (`cmd /d /c` or `sh -c`,
`user_commands::shell`). Like any command a computer runs (ADR 0050), it
is the home's own: kept beside the record in the home Server's accounts
file, listed by its `held_accounts`, and never in a `put`, never merged,
never sent to another Server.

A window's `accounts connect` carries the hosting. The window asks this
computer first, then each connected machine that keeps Endpoints in the
nav's order; the first that answers keeps it and is its home
(`Cockpit::connect_endpoint`). The operator never picks a computer. A
change is the same step sent to the home (`Cockpit::edit_endpoint`): it
replaces the record and its hosting, asked again as a new one is, and a
blank key keeps the key. `refresh` and `remove` go to the home too.
Another Server refuses a change of an Endpoint homed elsewhere in words.

### Place

A Session on an Endpoint first takes a **place** at its home, before
its CLI starts (`spawner::Places`, which the Server implements as it
implements `Credentials`). Taking one waits in line, oldest first, while
every slot is held; then, holding one, if the server does not answer
`GET /v1/models` and it has a start command, runs it once for all who
wait and asks again each second for at most 10 minutes; then the start
asks, through the address its CLI will use, whether the server serves
the model (ADR 0056). The Session owns its place for its life and gives
it back when it ends.

- **Ferrite runs the commands and never owns the server.** The start
  command runs detached from the Server (outside its Job Object on
  Windows, in a session of its own elsewhere), its output written to
  `<settings>/endpoints/<name>.log`, so a Server restart or update does
  not end a model mid-turn. Ready means the server answers, not that the
  command ended. A command that ends non-zero first is refused with the
  last line it wrote: "gpu did not start on josephpc: `qwen4 start`
  ended with 1: <its last line>. Nothing ran." One still silent after 10
  minutes: "gpu did not answer on josephpc within 10 minutes of `qwen4
  start`. Nothing ran." Without power, a server that does not answer is
  refused as ADR 0056 refuses it, naming the computer.
- **Rest.** When the last place is given back and there is a stop
  command, a pass of the pump runs it once the idle minutes pass with no
  place taken, with a deadline of two minutes. A place asked for during
  a stop waits for it to end and wakes the server again.
- **Wanted.** A holder is told when another waits in line. A settled
  Session whose place is wanted ends at once (`Thread::outlived_use`),
  where any other rests its span; its next prompt resumes it as any
  rested Thread is. A slot is held for whole turns, never for an idle
  span while others wait.
- **The wait shows where "Starting" shows.** A start's `ThreadState`
  carries `waiting`: for a place, with how many are ahead, or for its
  server to start. Escape stops the start as it stops any: the place or
  the spot in line is given back, here or at the home.
- Places, the line and whether the server is up live in the home
  Server's memory alone.

### From another computer

A Session on another computer holds its place over Peers. Its Server
names a holder and asks the home `endpoint.hold`, long-polled as
`subagent.host_poll` is: each answer comes once the holder's spot moves
(waiting with how many are ahead, waking, held and whether wanted, or
lost), or after 25 s as it stands. While its Session lives it asks
again; the home lets go of a holder it has not heard from in 60 s.
`endpoint.release` gives the place back. After the home's Server
restarts it holds no places: a holder that asks again gets its place
back if a slot is free, and is otherwise told it lost it, which ends
its Session at its next rest. A start whose home is not reached is
refused in words: "gpu lives on another computer, which this one is not
linked to. Nothing ran.", "gpu lives on josephpc, which did not answer:
<why>. Nothing ran.", and, for a Server from before places, "Update
Ferrite on josephpc to run gpu from here. Nothing ran."

### Carried

Where the address is the home's loopback and the Session runs on
another computer, the home **carries** the CLI's connections. The
Session's place holds a listener on its own computer's `127.0.0.1`, at
a port the system picks, for its life; the CLI's base URL is the
address with that port. Each connection is one stream to the home over
the transport the two Servers already have, raw bytes both ways until
either side ends (`machine::endpoint_dial`):

- over ssh, `ferrited endpoint-bridge <name>` on the home, beside
  `api-bridge`, copies stdio to the server;
- over a paired link, the gateway's `/v1/endpoint/<name>` route carries
  WebSocket Binary frames both ways. Its writes are awaited, so a slow
  reader slows the sender and is never closed for it; pings every 20 s
  keep a silent stream under the link's idle drop; carried streams count
  against a limit of 64 of their own, apart from what windows and API
  calls share.

The home resolves the name from its own records (`endpoint.address`)
and carries only to an Endpoint it is home to, at a loopback address. No
caller names a host or a port. A network address is never carried:
every computer dials it.

A Session on an Endpoint starts its CLI with `API_TIMEOUT_MS` of one
hour unless the Server's own environment sets it: a long prompt on a
small GPU is silent for minutes before its first token.

## Cut

- Carrying a network address through the home: TLS names the real host,
  and such an address is meant to be dialled.
- Ferrite owning the server's process, or stopping one it has no stop
  command for.
- A place per turn inside a living Session.
- Counting the Subagents a CLI runs inside its own Session: the server's
  own queue takes them.
- Reading HTTP on the carried path: bytes only, and no secret in the
  listener's path.
- A ready deadline the operator sets, modes of one server, and fairness
  beyond oldest first.

## Tradeoffs

- **A Session on a place is not handed over.** A Server restart ends it
  and its next prompt resumes it: the place is the old Server's, which
  its successor does not hold. A restart waits while a start is in line.
- **The home must be up.** A Session on another computer starts only
  while the home's Server answers. A home that stops answering mid-turn
  ends nothing at once; its place is lost at the home's restart, and its
  Session ends at its next rest.
- **The start log grows.** The start command's log is written anew each
  start; only the tail read for a refusal is bounded.

## What is not proven

- A carried stream over real ssh to a real `ferrited endpoint-bridge`.
  The tests run the real binary on stdio and the gateway route in
  process.
- The real `claude` CLI on a carried base URL. The tests send a request
  shaped as the CLI's, key and all, through the listener to a stub.
- A start command outliving the Server through a Job Object breakaway
  on Windows in production.
- The gateway route behind the real edge.
