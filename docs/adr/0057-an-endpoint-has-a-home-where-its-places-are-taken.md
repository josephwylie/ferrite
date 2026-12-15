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
its server runs on wherever Ferrite can tell (`Endpoint::home`, a
`ServerId` stamped when it is connected, never typed). The home is part
of the
record and of `Record::rank`, so the account set still merges
commutatively, associatively and idempotently, which its property tests
check with homes among the states.

How the home hosts it stays on the home (`Hosting`): how many Sessions
it takes at once (`slots`), and its power, a start command and,
optionally, a stop command with the idle minutes after which it runs;
or, since ADR 0058, no command at all, Ferrite unloading its models
after the idle minutes (`Power::Unload`).
With no slots given, the home counts places against as many as the
server says it serves at once, as its kind reports it (`total_slots`
in llama.cpp's `GET /props`; ADR 0058), asked each time an add, a change or a refresh hears what it
serves, never failing it, and kept beside the
hosting as what the server said (`Reported`, with the context window
its models report alike). A server that says nothing takes any number,
as before. The home tells a window what the server said apart from what
was typed: Settings shows it in the rows a typed value takes, and a
change never saves it as typed.
No stop without a start, no idle minutes without a stop, and no command
beside an unload. A command is a
non-empty line run as a Settings command is (`cmd /d /c` or `sh -c`,
`user_commands::shell`). Like any command a computer runs (ADR 0050), it
is the home's own: kept beside the record in the home Server's accounts
file, listed by its `held_accounts`, and never in a `put`, never merged,
never sent to another Server.

A window's `accounts connect` carries the hosting, and only adds: a
name already held is refused. The window first asks each connected
machine that keeps Endpoints whose the address is (`accounts whose`),
which needs neither the key nor the server: its Server answers from the
computer's own addresses alone (`Address::whose`). The host, or each
address its name resolves to there, is that computer's when a socket
binds to it, which only a computer's own address takes; loopback and
the unspecified address are every computer's. So the window asks no
machine of an address that is loopback or unspecified by its look, and
a machine silent for 5 s claims nothing. The machine whose own
address it is, the first in the nav's order should two say so, is asked
to keep it, and only it: if its server does not answer there, it
refuses in words that name it, and nothing is kept elsewhere. Only when
no machine calls the address its own, a loopback address or a third
computer's, does the window walk: this computer first, then each
connected machine in the nav's order; it moves on only when one says it
did not reach the address (`unreached`): no connection made, whether
refused, unrouted or out of time. A server that took the connection
and then failed, or was slow, refuses, and any refusal ends the walk in
words, so its key goes nowhere else. The one that reaches it keeps it
and is its home (`Cockpit::connect_endpoint`). A Server from before
`whose` answers `unsupported` and claims no address. The operator never
picks a computer, and the key goes only to the computers asked to keep
it.

A change is its own step, `accounts edit`, sent to the home
(`Cockpit::edit_endpoint`): it replaces the record and its hosting
whole, asked again as a new one is, and a blank key keeps the key. It
keeps the home, whatever address it gives: an Endpoint whose home is
not the computer its server runs on, as one added before `whose` could
be, is set right by removing it and adding it again. One the change
gives a start command may be off: unreached, it keeps the models it
listed, which a Session's start checks anyway. An add has no such
leave: what it serves is read as it is kept. It is
stamped later than the record it replaces, whatever the
home's clock says, and so is a removal. `refresh` and `remove` go to the home too. Another
Server refuses a change of an Endpoint homed elsewhere in words, and a
sync from another Server never changes an Endpoint homed here; a
removal synced still removes it, hosting and all.

### Place

A Session on an Endpoint first takes a **place** at its home, before
its CLI starts (`spawner::Places`, which the Server implements as it
implements `Credentials`). Taking one waits in line, oldest first, while
every slot is held; then, holding one, if the server does not answer
`GET /v1/models` and it has a start command, runs it once for all who
wait and asks again each second for at most 10 minutes. It never runs
a start command beside itself still running, though one an edit put in
its place runs; nor while a Session on the server is up: a busy server
that does not answer is asked at most three times, then the new place
is refused as busy, and the server is still taken for up. Every wait, the idle span and
each long poll read a monotonic clock, so a clock that jumps moves none
of them. Then the start
asks, through the address its CLI will use, whether the server serves
the model (ADR 0056). The Session owns its place for its life and gives
it back when it ends.

- **Ferrite runs the commands and never owns the server.** The start
  command runs detached from the Server (outside its Job Object on
  Windows, in a session of its own elsewhere), its output written to
  `<settings>/endpoints/<name>.log`, so a Server restart or update does
  not end a model mid-turn. It runs in the home directory with no
  console window; its log is begun anew at each start and, within a
  minute of the server answering, cut to its last 64 KiB. Ready means the server answers, not that the
  command ended. A command that ends non-zero first is refused with the
  last line it wrote: "gpu did not start on josephpc: `qwen4 start`
  ended with 1: <its last line>. Nothing ran." One still silent after 10
  minutes: "gpu did not answer on josephpc within 10 minutes of `qwen4
  start`. Nothing ran." Without power, a server that does not answer is
  refused as ADR 0056 refuses it, naming the computer.
- **Rest.** When the last place is given back and there is a stop
  command, a pass of the pump runs it, in the home directory as the
  start runs, once the idle minutes pass with no place taken, with a
  deadline of two minutes. A server Ferrite unloads is rested the same
  way, by an unload in place of the command (ADR 0058). A park that
  gives back the last place rests it at once (ADR 0058). A server that never came up is never
  stopped, nor is one removed or whose stop command an edit took
  away: nothing idles it. A place asked for during
  a stop waits for it to end and wakes the server again.
- **Wanted.** A holder is told when another waits in line. A settled
  Session holding a place rests its span, as a Thread's does, and ends;
  one whose place is wanted ends at once: a Thread's
  (`Thread::outlived_use`), a finished managed Subagent's, and one
  hosted for another computer, all by one rule
  (`SessionLifecycle::rested`); its next prompt resumes it as any rested
  Thread is. A Thread gives back a wanted place between turns though
  Subagents the Engine runs for it work on, since one may wait in line
  for that very place: each runs on a Session of its own, and its wake
  resumes the Thread. A slot is held for whole turns, never for an idle
  span while others wait.
- **The wait shows where "Starting" shows.** A start's `ThreadState`
  carries `waiting`: for a place, with how many are ahead, or for its
  server to start. Escape stops the start as it stops any: the place or
  the spot in line is given back, here or at the home.
- Places, the line and whether the server is up live in the home
  Server's memory alone.

### From another computer

A Session on another computer holds its place over Peers. Its Server
names a holder, its own id and a secret no other computer can guess,
and asks the home `endpoint.hold`, long-polled as
`subagent.host_poll` is: each answer comes once the holder's spot moves
(waiting with how many are ahead, waking, held and whether wanted, or
lost), or after 25 s as it stands. Each ask has a deadline 10 s past
that: one unanswered by then counts as not heard. While its Session
lives it asks again, telling the home the spot it last heard, so the
home answers only once it moves; the home lets go of a holder it has
not heard from in 60 s. The asker counts its place lost when the home
says so, at once when it refuses in a way no ask changes (an expired
pairing, a Server too old, another Server answering), and otherwise
once the home has not answered for those 60 s, an ask past its
deadline among them: the home has let it go.
`endpoint.release` gives the place back. After the home's Server
restarts it holds no places: a holder that asks again gets its place
back if a slot is free, and is otherwise told it lost it, which ends
its Session at its next rest. A start whose home is not reached is
refused in words: "gpu lives on another computer, which this one is not
linked to. Nothing ran.", "gpu lives on josephpc, which did not answer:
<why>. Nothing ran.", and, for a Server from before places, "Update
Ferrite on josephpc to run gpu from here. Nothing ran.", which a home
that does not know the method earns.

### Carried

Where the address is the home's loopback and the Session runs on
another computer, the home **carries** the CLI's connections. The
Session's place holds a listener on its own computer's `127.0.0.1`, at
a port the system picks, for its life; the CLI's base URL is the
address with that port. It carries at most 16 connections at once and
waits to accept more; when the place is given back it closes, and every
connection it carries ends. Each connection is one stream to the home over
the transport the two Servers already have, raw bytes both ways until
either side ends (`machine::endpoint_dial`):

- over ssh, `ferrited endpoint-bridge <name>` on the home, beside
  `api-bridge`, copies stdio to the server, and ends when either does;
- over a paired link, the gateway's `/v1/endpoint/<name>` route carries
  WebSocket Binary frames both ways. Its writes are awaited, so a slow
  reader slows the sender and is never closed for it; pings every 20 s
  keep a silent stream under the link's idle drop; carried streams count
  against a limit of 64 of their own, apart from what windows and API
  calls share. The caller's end is a Text frame, `end-of-upload`, which
  ends the connection, as it ends every route. Each ends within 200 ms
  of its paired session being revoked, though it waits to write to a
  client that stopped reading, and one whose session goes mid-stream
  gives its slot back.

The CLI closing its connection, as it does when its Session ends, ends
the connection at the home too: an HTTP client that closes is gone, so a
server silent mid-prefill holds nothing for it.

The home resolves the name from its own records (`endpoint.address`)
and carries only to an Endpoint it is home to, at a loopback address. No
caller names a host or a port. A network address is never carried:
every computer dials it.

A Session on an Endpoint starts its CLI with `API_TIMEOUT_MS` of one
hour unless the Server's own environment or the Session's sets it: a long prompt on a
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
  its successor does not hold; its freeze refuses as well, so one
  hosted for another computer ends at the restart. A restart waits
  while a start is in line.
- **The home must be up.** A Session on another computer starts only
  while the home's Server answers. A home that stops answering mid-turn
  ends nothing at once; its place is lost once the home has gone
  unanswered 60 s, or at the home's restart, and its Session ends at its
  next rest.
- **Carried bytes are not HTTP.** A client that half-closes its
  connection and waits for the answer is ended at its half-close. No
  HTTP client the CLI uses does.

## What is not proven

- A carried stream over real ssh to a real `ferrited endpoint-bridge`.
  The tests run the real binary on stdio and the gateway route in
  process.
- The real `claude` CLI on a carried base URL. The tests send a request
  shaped as the CLI's, key and all, through the listener to a stub.
- A start command outliving the Server through a Job Object breakaway
  on Windows in production.
- The gateway route behind the real edge.
- On Windows, cutting the start log while the detached command still
  writes to it through the handle it inherited: the test cuts one this
  process appends to.
- That no console window opens for a start or stop command.
- That a socket binds only to a computer's own address on Linux. On
  Windows, 2026-12-15, a UDP socket bound to the computer's own
  Tailscale and LAN addresses, loopback and the unspecified address,
  and was refused (10049) for a neighbour's Tailscale address, a public
  one, broadcast, multicast and documentation IPv6. On a Mac the same
  day it bound the Mac's own LAN and Tailscale addresses, loopback and
  `0.0.0.0`, and was refused (`EADDRNOTAVAIL`, 49) for another
  computer's Tailscale address and a public one. Linux is known to be
  wrong two ways. One set to `ip_nonlocal_bind` would call every
  address its own. A Debian or Ubuntu host whose `/etc/hosts` maps its
  own short hostname to `127.0.1.1` resolves that name to loopback: its
  own computer calls a server added by that name every computer's, and
  the add falls back to the first that reaches it. Added by its IP
  address, it is not.
- A server's own slots and context window against a live server: the
  tests read the answers the operator's one-slot llama.cpp server gave,
  served by a stub. A llama.cpp server with several slots splits its
  context among them, which none of its names was seen to report.
