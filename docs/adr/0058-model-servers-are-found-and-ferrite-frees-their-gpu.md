---
status: accepted
date: 2026-12-15
---

# Model servers are found, and Ferrite frees their GPU

Adding a self-hosted model server (ADR 0056, ADR 0057) took eight typed
fields: a name, an address, a key, a context window, slots, a start
command, a stop command and idle minutes. The operator wants one press
instead: Ferrite finds the model servers running on each of their
computers, they press Add, and one switch, "Free the GPU when idle",
stands in for the commands.

## Decision

### Kind

A server's **kind** (`endpoint::Kind`) is which of the model servers
Ferrite knows it is: PolyStrata, llama.cpp, Ollama or LM Studio. One
table, `providers::endpoint::kinds`, holds a row per kind, and nothing
else in Ferrite tells kinds apart. Each row says:

- **How it is told** from the others, by `GET`s with no key that change
  nothing. PolyStrata: `/health` says `"service":"strata"`. llama.cpp:
  its answers carry `Server: llama.cpp`, read on `/health`, which it
  answers even while it loads. Ollama: `/` answers "Ollama is running".
  LM Studio: `/api/v1/models` lists `models`, each with a `key`.
  PolyStrata answers llama.cpp's own asks (`/props`, `/slots`), so it is
  told first, by what only it says.
- **Where it reports** its context window and slots. PolyStrata:
  `/health` `max_context`, `/props` `total_slots`. llama.cpp: `/props`
  `default_generation_settings.n_ctx` and `total_slots`. LM Studio: the
  first loaded instance's `config.context_length` and `config.parallel`
  in `/api/v1/models`. Ollama reports neither for the server as a whole,
  so neither is read.
- **How it unloads** its models, or that it does not. PolyStrata: `POST
  /unload` with `Content-Type: application/json` and the key. llama.cpp:
  `POST /models/unload {"model": X}` for each model its `GET /models`
  lists as loaded, which only a router serving many models has; a
  server of one model lists it with no status, and has no unload.
  Ollama: `POST /api/generate {"model": X, "keep_alive": 0}` for each
  model `/api/ps` lists. LM Studio: none, since whether it loads a model
  again at its next request depends on a setting Ferrite cannot read.

An add, a change and a refresh keep the kind in `Reported` beside the
context window and slots, and the home tells windows of it as it tells
them of those. Slots and a context window are now read as the kind
reports them, so a server of no known kind reports none; a context
window its models report alike still wins. On the wire a kind is a
snake-case name, and one a later build names reads as no kind, never as
a refused message.

### Finding

`providers::endpoint::found::find` lists the TCP ports this computer
listens on at loopback or at every address: `GetExtendedTcpTable` on
Windows, `/proc/net/tcp` and `tcp6` on Linux, `lsof -nP -iTCP
-sTCP:LISTEN` on macOS (`netstat` prints nothing there when a program
that is not Apple's own runs it; measured on macOS 27). It then asks every port at once, the lowest 256 alone, each on a
thread of its own, at `127.0.0.1`, or `[::1]` for
one listening on IPv6 alone, `GET /v1/models` with no key: 300 ms to
connect, 1 s for each ask, 3 s for the whole find. A port that lists
models is found, with its kind, its models and what its kind reports. A
port that refuses for want of a key (401 or 403) is found only when its
kind tells itself with none, then `keyed`, with no models. Anything
else is no model server and is dropped. A found server says whether
Ferrite can unload it (`unloads`), as far as it tells with no key: a
llama.cpp that keys `/models` is not known to unload until it is added
with its key.

Finding runs only when asked. A window's `accounts find`, which needs
no key, asks a Server for what its computer has, and it answers
`servers_found` off the pump. `Cockpit::find_endpoints` asks every
connected machine that keeps Endpoints at once and answers with every
server found, each tagged by its machine, this computer's first, within
the 5 s the `whose` walk gives each machine. A silent machine, or a
Server from before finding, which answers `unsupported`, found none.

### Adding where it was found

`connect_endpoint` takes the machine to add on. Given one, only that
machine is asked to keep the server, which makes it the home, and no
machine is asked whose the address is: a found server's address is its
own computer's loopback.

### Freeing the GPU

How a server is rested is now a sum (`endpoint::Power`): Ferrite unloads
its models once it has been unused for its idle minutes, with no command
at all (`Power::Unload`); or the operator's commands, as before
(`Power::Commands`). A server Ferrite unloads loads its models again at
its next request, so nothing starts it, and one that does not answer is
refused as a server with no start command is. On the wire `hosting`
gains `unloads`, and a window that sends it beside a start or stop
command is refused in words. A Server from before it reads the idle
minutes alone and refuses them as needing a stop command.

The home keeps `Power::Unload` only for a server whose kind unloads,
asked with its key as it is kept; any other is refused with what to give
instead. Places rest it through `Host::unload` where they run the stop
command, with the Endpoint's own key and the kind its home kept. After
a rest nothing is known of the server, as after a stop, so it is
unloaded once for each use: not again while nobody uses it, however
long.

The home says in `Reported` whether it can unload a server (`unloads`,
asked with its key as it is kept), so a window knows whether to offer
the switch, and keeps `Power::Unload` on that alone. On the wire it is
left out while false.

### When the GPU is freed

Places know where each server stands toward its rest. After every pump
pass the Server compares it with what it last told and, on a change
only, tells every window in `held_accounts`: each held Endpoint gains
`resting`, in use, due at a moment (`at_ms`, the home's wall clock), or
rested. It sends the moment, never a countdown; a window reads it on
its own clock and counts down itself. A server whose hosting rests
nothing has no `resting`, held or not; one changed, or removed and added
again, since it was rested is no longer told rested. A state a later
build names reads as unknown.

### When a Thread is parked

The operator parks a Thread to be done with it for now, and expects its
model out of GPU memory then, not after the idle minutes. A place given
back says why (`endpoint::GivenBack`): parked, or ended any other way.
`Engine::park` ends the Thread's Sessions with `Session::end(Parked)`,
each of its managed Subagents' too: on a one-slot server a Subagent may
hold the only place while Main gave its own back between turns. A Claude
Session ends its CLI, then gives its place back with that reason.
Under the line's lock the home rests the server at once when the reason
is a park, the park gave back a place the holder still held, nobody holds
or waits for a place on it, it answered, and its hosting rests it. A
holder on another computer let go already, after a restart of the home or
silent too long, held none: its park rests nothing, as another may have
used the server since. A park that leaves the server unused while a wake
runs for another place, given up since, is remembered on the line: the
server is rested as that wake settles up and unused, unless a place was
taken meanwhile. It rests through the same path the idle minutes take:
told due now while the unload or stop command runs, then rested; rested
once while nobody uses it; a place asked for meanwhile waits and wakes
it again. Windows are told it as any rest, so the card goes from `In
use` to `Freeing the GPU…` (`Stopping…`) and `GPU freed` (`Stopped`)
with no new state. A Session that settled, ended on its own, gave up its
wait or went silent gives its place back as before, and the server
waits its idle minutes. No setting turns this off.

From another computer the reason travels in `endpoint.release` as
`why: "parked"`, left out for any other reason. A home from before it
ignores the field and a holder from before it sends none, so either way
the server waits its idle minutes. A reason a later build names reads
as ended.

### In Settings

A server whose home can unload it has "Free the GPU when idle" on its
card, `after N min` beside it, in place of the command rows: one flip
changes its hosting through the same change Edit sends, on with 10
idle minutes and its slots kept, off with nothing to rest it. Under it
the card says where it stands: `In use`, `Frees the GPU in 6 min` and
then `GPU freed`, or `Stops in 6 min` and `Stopped` for commands;
nothing while it is unknown. Edit has the same switch and its idle
minutes; the commands stay under Options and are not drawn or sent
while it is on.

Add first lists the servers found on every computer, a row each:
`qwen4 · devbox`, the name it will be added as and its computer, over
what it said of itself (`PolyStrata · 131,072 tokens · 1 slot`,
`Ollama · 3 models`). A name is its one model's id up to its first `-`,
`_`, `:` or `/`, else its kind's, else `server`; one taken takes the
computer's name after it, then `-2`, `-3`. Its Add adds it on its own
computer with no key, freed after 10 idle minutes when it unloads. One
held on that computer at that address shows Added; one that needs a key
opens the typed form filled in and bound to its computer. Under the
list "On a computer without Ferrite…" unfolds the typed form, open
already when nothing was found.

## Cut

- Scanning other hosts, or addresses other than loopback.
- Finding in the background, or on a timer.
- Reading or guessing a server's key, and changing any server's own
  configuration.

## Tradeoffs

- **A find asks every port.** Each port this computer listens on at
  loopback, up to the lowest 256, gets one keyless `GET /v1/models`, and a model server a few
  more. A service that acts on a `GET` it does not expect would act.
- **A kind is told by what it says now.** A server that changes how it
  answers is no kind, and reports nothing, until this table follows it.
- **Slots of an unknown kind.** A server that reported `total_slots` in
  `/props` and is none of the four is no longer heard: its slots are
  typed, or none.

## What is not proven

- The window's own find and Add end to end: a test of it would ask
  every port this computer listens on. The sheet is tested over a
  stand-in finder, and adding on a machine in the client.
- Each kind's rows against a real server of that kind: the tests run
  stand-ins shaped as each one's makers document it.
- `listening` from inside the signed app on macOS:
  `a_port_this_computer_listens_on_is_listed` passes on Windows, Linux
  and macOS run from a checkout.
- That LM Studio loads a model again at its next request once unloaded.
