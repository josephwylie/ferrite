---
status: accepted
date: 2026-12-08
---

# A restart hands the boot to its successor

## Context

ADR 0025 settled how a Server restarts: "restart when idle and resume,
never hand over live processes." A restart flushed every writer, ended
every Session and started the Server again. The new Server began a new
boot and revived the open Threads with `claude --resume` and
`thread/resume`.

Every restart cost the operator the same three things:

- Every Session ended. An agent at work stopped, and its provider started
  again from the conversation it had saved.
- A turn in flight read interrupted. Every pending Decision closed as
  `server_restart`, and queued prompts were not kept.
- Every window saw a new `boot_id`, dropped its mirrors and rebuilt each
  Thread from `history`.

So Restart asked first while an agent worked, and an update's restart
waited for every agent to be idle.

## Decision

A restart keeps the boot and changes the process. The Server freezes its
Engine and hands it to the Server process that replaces it. That process
continues the same boot: the same `boot_id`, each Thread's `seq` and
generation, every Decision's handle and every record of its log. The
provider CLIs run on throughout. This amends "Upgrading the Server" in
ADR 0025.

The code is `crates/ferrite-server/src/handoff.rs` for the Server,
`crates/ferrite-engine/src/engine/handoff.rs` for the Engine, and
`crates/ferrite-engine/src/providers/handoff.rs` for a Session.

### The restart, step by step

1. A window or `ferrited restart` sends `restart {when}`. The Server
   answers `failed` when its executable is gone: the file at the path it
   started from, as it is on disk now. It reads that path as it starts,
   because on Linux the running image's own path reads `… (deleted)` once
   an update replaced the file. Otherwise the restart is asked. With
   `when: idle` it becomes due once the Engine is idle. With `when: now`
   it is due at once.
2. Once due, the Server holds back new work. It waits, for at most
   `QUIESCE` (10 s), for every open Thread to be freezable and for every
   tool call an agent asked through the API to be answered.
3. The Server marks the restart for the agents' callers and stops taking
   API connections (see "What agent-side callers do"). The Engine freezes
   (`Engine::freeze`). Each Thread it leaves out ends within the freeze.
   The Server closes those Threads' Decisions (`server_restart`) and
   broadcasts.
4. The Server deletes any hand-off of its own pid that a failed restart
   left, starts its successor and transfers every handle into it.
5. The Server writes one `Handoff` document for the successor.
6. On Windows, the Server waits for the successor to take the document.
7. The Server says `restarting`, lets its clients go, flushes the Store
   and lets the computer sleep again. Its successor keeps it awake for
   itself (ADR 0025).
8. The Server becomes its successor, or exits 0 once its successor runs.

### The hold and the quiesce

While a restart is due, the Engine starts nothing that would keep a Thread
from being frozen (`Engine::hold_for_restart`): a Session, a Handover, a
model or effort change, a rewind or fork, a new Thread, a managed
Subagent, or a watchdog's replacement. A new Thread is refused where every
one starts (`Engine::open_choice`), so a Draft's and the API's
`thread.start` are refused alike. The Engine refuses each with
`Ferrite is restarting; try again in a moment`. No snoozed Thread wakes
and no title is written. A Thread whose Session runs takes its prompts as
before.

The Factory takes no step while a restart is due (`step_factory`), so it
starts no Step and stops no Task. What it decides meanwhile, such as a
Step that falls due, waits. The hand-off carries what the Factory decided
and has not carried out, and the successor carries it out. A restart that
falls back carries it out here.

The tool calls that hold a wait (`spawn_subagent`, `subagent_send` and
`delegate_task`) answer at once with what their timeout answers. This
holds whether a Session's own tools ask them or an agent asks through the
API's `tools.call`, as an ACP agent does, since both share the Server's
`Tools`. A Session that owes its agent an answer cannot be handed over.
An answer the API still owes would be lost with its connection, so the
quiesce waits for each `tools.call` until it is answered. For the same
reason it waits for every act whose save is under way (ADR 0009, amended
2026-12-23): nobody is told of a save after the freeze, and the successor
opens a Store with nothing still to be written.

`Unfreezable` names what keeps a Thread from the freeze: `Starting`,
`Replacing`, `Tuning`, `Rewinding`, `Bootstrapping`, `ReadingHistory`,
`Asking`, `Store`, `Record` and `Session`. The pump runs on while any of
them may still clear (`passes`). A Session that is never handed over does
not hold the restart. `Record` is found only as the freeze writes a Thread
down, so the restart never waits for it. A path that is not Unicode, such
as a managed Subagent's cwd, has no JSON. The Thread that holds one is
left out alone: it ends within the freeze, and the successor reopens it
as ADR 0025 reopens a Thread.

### The freeze order

`Engine::freeze` goes over the open Threads in five steps:

1. Each Thread that is freezable stops its own Session, then each managed
   Subagent's Session (`Session::freeze`). Each reader stops at a line
   boundary. The CLI keeps running.
2. For each of those Threads, the Engine takes what the stopped Sessions
   had already sent, the managed Subagents' events first. It takes them
   as the pump does: into the Activity, the log and the inputs that go to
   the windows.
3. The Engine publishes.
4. For each Thread, the Engine flushes the writer, so the log holds every
   record, and builds the `ThreadHandoff` from what the log does not
   hold.
5. Each Thread left out ends (`end_left_out`). What its Sessions sent
   since the pump last read is taken as the pump takes it. Then its
   managed Subagents stop, interrupted, as a park stops them, and its own
   Session ends. A turn under way reads as interrupted, as ADR 0025's
   restart reads it once the log is read back (`Input::Revived`). A
   Draft's first send under way is refused, and its Thread goes, as a
   park refuses it.

The Engine publishes again, and only then copies the boot into the
hand-off: the `BootIdentity`, the Notifications and the count of
Attention changes. The boot that goes on therefore holds each left-out
Thread's ending, whichever way the restart goes.

A Thread that fails a step takes its Sessions back, thawed in place, and
is left out with the reason. A Session that refuses with an error other
than `WouldBlock` or `Unsupported` cannot go on. It ends as a Session
whose provider died.

The Server then broadcasts, so what the freeze took from the Sessions is
in the rings that the successor receives.

### The `Handoff` document

The document is one JSON file, `handoff-<pid>.json` in the Store's
directory, named for the pid of the Server that writes it. The Server
writes a `.partial` file and renames it. Only a Server started with
`--handoff <file>` reads a hand-off. Every Server that claims the Store
deletes any hand-off left there. A Server deletes its own pid's before it
starts a successor, so a successor never reads one that a failed restart
of the same process left.

Each running clock the document holds, such as a turn's start or the
boot's zero, crosses as the wall time it stands for (`clock::carried`).
Each side reads both its clocks as it converts, so what crosses is the
clock's age. A pair read earlier would be off by as long as the machine
has slept since, because the wall clock runs through a sleep and the
monotonic clock does not.

| Part | Owner | Holds |
| --- | --- | --- |
| `Envelope` | `ferrite-server` | `version`, `log_schema` (that of its Threads' logs), a handle to the predecessor (Windows only), and every process by its handles alone. Every version of the document holds this part, so a successor that cannot take the rest still ends each process. |
| `left` | `ferrite-server` | The open Threads left out, and why. |
| `engine` | `ferrite_engine::engine::handoff` | `EngineHandoff`: the `BootIdentity` (`boot_id`, the zero of `at_ms`, `revision`, the next Session generation), the Notifications, the count of Attention changes, and one `ThreadHandoff` per Thread. |
| `ThreadHandoff` | `ferrite_engine::engine::handoff` | The Thread's generation, what its windows were last told, its Activity's runtime, its live state (`ThreadLive`), and the hand-off of each of its Sessions. The prompts, where to resume, and which prompts the log holds for no agent or for which one (`Recalled`) are in its log too, and are carried to spare a read of all of it. A document without them has them read from the log's index. |
| `SessionHandoff` | `ferrite_engine::providers::handoff` | `CliHandoff`: the provider, the `ProcessHandoff` (pid, stdin, stdout and stderr, plus the process and job handles on Windows), the bytes read from stdout and not yet parsed, and the adapter's state, which is private to the provider that froze it. |
| `server` | `ferrite-server` | `ServerHandoff`: each handed-over Thread's ring, the pending Decisions that the windows were told of, the wakes that wait for their Thread, what the Factory decided and has not carried out, and the last request of each kind handed to a window (`Numbering`). |

A hand-off has two forms. `Held` owns the handles in this process and
never serializes. `Transferred` holds each handle's value in the process
that receives it, and is the only form that serializes. A document can
therefore never carry a value that means something only in the process
that wrote it.

### Windows: a two-phase transfer

Windows cannot `exec`, so the successor is a second process (`Spawned`).

1. The Server starts `server --after <pid> --handoff <file>` detached,
   as ADR 0025 starts a Server, inside its own job when that job does
   not let it break away. It duplicates every handle into that process
   with `DuplicateHandle`: each CLI's process, job, stdin, stdout and
   stderr, and a handle to the Server itself that can wait on it and end
   it. No handle is made inheritable, because an inheritable handle
   leaks into any child that starts at the same moment. Then it writes
   the document.
2. The successor waits up to `WRITE_WAIT` (30 s) for the file and reads
   all of it. Then it adopts every handle and deletes the file. The
   deletion is its acknowledgement. The Server waits up to `TAKE_WAIT` (10 s) for it.

After the acknowledgement the Server finishes step 7 and exits. The
successor waits for that exit before it claims the Store and the pipe's
name. It gives the Server `EXIT_WAIT` (30 s), then ends it through the
handle it was given. Windows may release the Store's lock a moment after
the exit, so a successor holding a hand-off then waits up to `CLAIM_WAIT`
(10 s) for the claim (`Store::open_within`).

The Server keeps its own handles until it exits. A job dies with its last
handle, so the job's handle travels with the process.

### Unix: `exec`

On Unix the successor is the same process (`Exec`). The Server writes the
document, clears close-on-exec on each CLI's pipes
(`keep_across_exec`), and `exec`s `server --handoff <file>`. The pid does
not change, so launchd and systemd see no exit, and the CLIs stay
children of the Server. `keep_across_exec` runs last before `exec`,
because until then any child would inherit the pipes. Nothing stops the
Server's other threads from starting a child in that moment, such as a
`git` or `gh` they run. Such a child holds the pipes until it exits. The
successor adopts the descriptors and sets close-on-exec again.

#### Unix: a document that cannot be read

The old Server became the new one, so there is nobody to refuse the
document to. `take`, told of no predecessor, goes on alone:

1. It ends every process in the `Envelope`, each with the group it leads,
   and waits for it to exit. A turn it ran is cut off where it was.
2. It deletes the document and starts a new boot on the Store. A window
   drops its mirrors and reads each Thread again.
3. It reopens every Thread that was open, from its log, as ADR 0025 does.
   A turn cut off reads as interrupted, and each pending Decision is closed.
   The next prompt starts an agent on the same conversation.
4. The log holds each prompt no agent was known to have read. ADR 0009 says
   what comes back to the Composer, and with which warning.

What only the document held is lost: the wakes that waited for their Thread,
what the Factory had decided and not carried out, and the words of an agent
that no log had yet. The Subagents it hosted for other machines end with the
rest.

The document is unreadable to the build that `exec` started only if that
build is older, or damaged by hand. An update reads the version before it.

### The successor continues the boot

`Engine::try_continue` opens an Engine on the same Store and takes the
`BootIdentity`. For each Thread it opens the log at its newest page,
restores the Activity's runtime, sets the live state, and thaws each
Session around the process that kept running
(`Spawner::thaw`). It publishes nothing of this. What it publishes next
follows the last `seq` that the windows saw.

The Server takes the rings, the Decisions, the wakes, the Factory's
effects and the numbering (`Server::boot`), then reopens the Threads that
were left out. A Decision the windows already know is not told again. A
successor runs in the environment of the Server it replaces, so it does
not read the login shell's again.

A window answers a `drive`, a `render` or a browser request on whatever
link it holds when it answers. So the numbering of each belongs to the
boot, and the successor numbers on from where the Server it replaces
stopped. An answer to a request handed out before the restart answers
none handed out after it.

### The fallbacks

A failure the old Server lives through leaves no CLI running with no
owner. Either the old Server carries on, or the affected Threads restart
as ADR 0025 restarts them. Two failures do leave CLIs with no owner. They
are listed last.

- **Before the successor takes the hand-off.** Any failure thaws the
  Engine in place (`fall_back`, `Engine::thaw`). The Server deletes the
  file, ends a successor that has not taken over, starts new work again,
  takes API connections again, takes the restart's mark away, and tells
  the windows "Ferrite did not restart" with the reason. A Thread left out
  stays ended, and starts another Session when next used.
- **After it.** If `exec` returns, or the Windows successor has exited,
  the Server thaws the same way. The windows were let go by then, and
  attach to the same Server again.
- **A Session that does not thaw.** It ends as a Session whose provider
  died. Its Thread stays open and starts another Session when next used.
- **A hand-off the successor cannot read.** The document comes from
  another build. The successor reads every part before it owns a handle:
  the `version`, the `log_schema`, each Thread's own state, each adapter's
  (`EngineHandoff::check`), and the Server's. On Windows one it cannot
  read is refused there. It exits, and the old Server thaws the Engine as
  in the first case, so no agent ends. On Unix `exec` left no old Server
  (see "Unix: a document that cannot be read").
- **Handles that do not adopt.** Adoption is whole or nothing. If one Session's
  handles fail, the successor ends every process the hand-off holds.
- **A Thread whose log does not read back.** The successor ends its
  processes, stops its remote Subagents on their hosts, and reopens it.
- **A successor that cannot open the Store or an Engine.** It ends every
  process it took.
- **A Thread left out of the freeze.** It ends within the freeze, before
  the boot is copied (see "The freeze order"). What its Session and its
  managed Subagents' Sessions sent since the pump last read is taken as
  the pump takes it, into its log and to the windows. Then each Session
  ends, and a turn under way reads as interrupted. Its Decisions close as
  `server_restart`, and the successor reopens it.

A dropped hand-off ends its process only on Windows, where the last
handle to the job closes. On Unix the process would run on. Each path
above therefore ends the process itself (`SessionHandoff::end`).

The Engine ends each hand-off it does not thaw through the Server's
`Given`, so a remote Subagent's is stopped on its host (see "A remote
Subagent"). A successor that ends a hand-off before it has an Engine (one
that does not adopt whole, or a Store or Engine that does not open) stops
none: each remote Subagent runs on at its host until it ends there.

These two leave each CLI of the hand-off running with no owner:

- **The old Server dies after it transferred the handles and before it
  wrote the document** (Windows). The successor finds no document and
  starts a new boot. Nothing names the handles it was given, so they stay
  open in it, unread, until that Server exits. The Threads reopen, and a
  Session started for one runs beside its old CLI.
- **A document whose `Envelope` does not read.** The successor cannot
  name the processes, so it ends none and starts a new boot. Their handles
  on Windows, or their pipes kept across the `exec` on Unix, stay open in
  it, unread, until that Server exits.

### What the window does

- `welcome` carries an optional `instance` that names the Server process.
  A restart keeps `boot_id` and changes `instance`. It also carries an
  optional `instance_uptime_ms`, how long that process has run. The window
  dates the build a Server runs from its process's start, not its boot's.
  Dated from the boot, a restart onto a rebuilt executable of the same
  version would read as an older build for as long as the boot lasts.
- The window sees a restart through when it reaches another Server
  process, which is another boot or another `instance` (`Reached`). A
  Server that sends no `instance` keeps the rule of ADR 0025, a new boot
  only. The 30 s limit stands.
- A restart that does not happen reads failed at once. The Server sends
  the notice `Ferrite did not restart` (`protocol::NOT_RESTARTED`) with
  the reason, and the window reads it as the failure of the restart it is
  seeing through, in place of the notice. A window that the Server let go
  for the restart and that reaches the same `instance` again reads it
  failed too: "The same server is still running". A connection that
  drops while a restart waits for idle is no sign either way.
- While its Server is gone for a restart, the window reads
  `ServerState::Restarting`, not `Detached`. Connections reads the Server
  as online, the browser panel keeps its pages, and the no-Server band
  does not go up. A restart that fails or times out reads as any
  disconnect.
- The window tries this computer's Server every 25 ms (`RESTART_POLL`)
  and starts none until the 2 s grace (`RESTART_GRACE`) has passed. A
  Server that the window started would take the Store from the successor.
  A Machine's Server is tried once the grace has passed, because each try
  starts an ssh. Its `ferrited bridge` ends with the connection that the
  Server let go, so the window's ssh run ends and the next try reaches
  the successor through a new one.
- Whoever starts a Server when none answers (`agent::ensure_running`:
  the window, `ferrited bridge`, `ferrited remote`) starts none while a
  restart's mark stands (see "What agent-side callers do"). It tries the
  socket until the successor answers or the mark goes stale.
- The mirrors carry the boot that their `seq` counts in
  (`Mirrors::attached_to`). On the same boot they stay as drawn, and each
  watched Thread resumes after its `seq` from the ring. A resume is built
  from that boot and `seq` together, so a Server is never asked to resume
  one boot's `seq` under another boot's id. On a new boot the mirrors
  start over.
- Restart no longer asks first of a Server that hands over, one whose
  `welcome` carries an `instance` (`server_hands_over`). Its restart
  notice says "Your agents keep working." A Server without one ends every
  Session on a restart. Against it the window asks first while an agent
  works or a Decision waits, as Stop does ("Restart Ferrite's server?"),
  and the notice says "Your agents stop for a moment; their Threads
  resume."

### `ferrited restart`

`ferrited restart [--when idle|now]` restarts this machine's Server from
a shell on it (`crates/ferrite-server/src/restart.rs`). `--when` is `now`
unless given (`DEFAULT_WHEN`). It attaches as a window does, never starts
a Server, and sends `restart {when}`. It sees the restart through by the
window's rule (`ferrite_core::server::restart::Process::back`):

- 0 once another Server process answers.
- 1, with the reason on stderr, when no Server answers, the Server
  answers `failed`, the notice `Ferrite did not restart` arrives, the
  same instance answers once it let the command go, or no other process
  answers within 30 s of being let go. A restart due now that the Server
  says nothing of within 30 s fails too.
- 1 for `--when now` against a Server that names no `instance`, before
  it is asked: that Server ends every Session on a restart. The reason
  points at `--when idle`, which waits for the agents.
- 2 for a usage error.

With `--when idle` it says on stderr that it waits for the agents, and
waits as long as they work. A second `ferrited restart` while one is due
changes nothing: a restart already due stands (`ask_restart`). One that
meets another restart's gap asks for no restart, since each one ends
every Thread it cannot freeze. It sees that restart through instead: 0
once a Server other than the one the mark names answers, 1 when that
one answers again.

`ferrited service install` makes it the unit's `ExecReload` (ADR 0026).

### What the operator sends during a restart

A prompt, a queued prompt or a Decision's answer that the operator makes
while the window is let go for a restart (`ServerState::Restarting`: no
connection, the successor expected) is held by the window
(`Remote::held`). So is one whose connection closed for a restart before
its reply came. While the old Server still waits for its Threads to
settle, the window is attached and nothing is held: that Server takes a
prompt for a running Session as ever, and refuses one that would start a
Session ("Ferrite is restarting; try again in a moment"). It looks as a sent one looks until the Server answers: the
draft stays on its way (`Sends`), not back in the Composer. Each holds the
boot it was made on.

Once the window reaches the successor of that boot, it sends what it held
in the order made, before anything made after. A restart that fails, times
out or comes back as another boot gives each back: a prompt to the
Composer, saying it was not sent and why ("Ferrite did not restart: …",
"the Ferrite server restarted without carrying its agents over"). A
connection that closes with no restart holds nothing, as before.

A send the restart cut off may have reached the old Server, so it is sent
again only where a second is taken as the first:

- A prompt carries an id the window makes (`Op::Send`'s and `Op::Queue`'s
  `prompt_id`). A Server that says so in its `welcome`
  (`Capability::PromptIds`) hands the prompt to its provider under that id
  and answers a second with the same id as it answered the first, sending
  nothing (`Engine::send_as`, `Engine::queue_as`). The id lives where the
  hand-off carries it: the prompts held for a Session, the provider's
  queue, and the prompt's record in the log. A prompt cut off on a Server
  without the capability, or sent again to one, goes back as before: it
  may or may not have been sent.
- A Decision's answer names its handle. A Decision already answered reads
  `already_answered`, which the window takes as no news.

### What agent-side callers do

For a moment during a restart nothing listens on the API socket. The
Server stops taking connections once the restart is marked, before it
freezes, since from then on it would hear a caller and never answer. On
Windows the gap lasts until the successor claims the pipe's name. On Unix
it lasts across the `exec`. A restart that falls back takes connections
again before it takes its mark away.

A Server marks its restart beside the API socket (`api.restarting`,
`ferrite_core::server::restart::mark`) as the restart begins, before it
lets go of the socket. The mark names the Server's boot and instance.
Every Server takes the mark away once it listens there, and a
Server whose restart failed takes it away as it carries on. A mark older
than 15 s is a restart that never finished, such as one whose Server died
in the middle of it.

`ferrite <group> <verb>` and `ferrite mcp` share one caller's end of this
computer's API socket (`crates/ferrite-engine/src/api/client.rs`). While
the mark stands, a call that meets the gap is asked again for up to 15 s
(`WINDOW`) from its first failure. The pause starts at 50 ms and doubles
up to 500 ms.

- A refused connection is asked again. Nothing was sent.
- A connection that ended before its answer is asked again only for an
  operation that reads or waits (`resendable`). A wait that is asked again
  gets what is left of its timeout. Any other operation may have been
  carried out, and fails as before.
- `events.subscribe` is asked again only before its answer. Its events
  carry nothing to resume from, so a second subscription would repeat
  what the first told and miss what changed between the two.

With no mark, a call fails at once, as it did before this ADR. A refused
call is asked once more first, at once: a restart that ended between the
refusal and the look at the mark took the mark away only once its
successor listened.

### A remote Subagent

A Thread's managed Subagent can run on another Machine. Two Servers then
share it: the caller, whose Thread follows it, and the host, which runs
its provider. A restart of either hands it over. No `subagent.host_*`
method or field changes.

**The caller restarts.** The Subagent's Session here is a
`RemoteSubagentSession`. It holds no process: a worker long-polls the
host (`subagent.host_poll`) after the last `seq` it took, and a
follow-up, an answer or a stop is a call to the host.

- `freeze` stops the worker at an event boundary. What it delivered and
  the pump did not take stays in its channel, and the freeze takes it as
  it takes any Session's (step 2). It answers `WouldBlock` while its
  launch has not answered or a call to the host is under way, so the
  quiesce waits for each. A call that waits out the host's gap is under
  way, so the quiesce waits for it only until `QUIESCE` passes, and the
  Thread is then left out. It sends no stop.
- The hand-off is a `SessionHandoff::Processless` whose state is a
  `RemoteHandoff`: the Machine, the host's `ServerId` and its id for the
  Subagent, the last `seq` taken, and whether the Subagent finished.
- The Engine thaws a Subagent that runs on a Machine through the `Given`
  the Server gave it (`Engine::thaw_given_with`, `Engine::try_continue`),
  not through its Spawner, so it knows nothing of peers. The Server's
  `Given` thaws a `RemoteSubagentSession` that polls on after that `seq`.
  A fall back thaws it the same way. The Server builds its `Peers` before
  its Engine for this.
- The Engine ends every hand-off it does not thaw through the same
  `Given`, such as one whose Thread it does not take over. The Server's
  stops a remote Subagent that had not finished on its host, across the
  host's gap, and ends any other hand-off's process.

**The host restarts.** The Server writes down its `SubagentRuntime` in
`ServerHandoff.subagents`: each hosted Subagent's launch, its kept events
and `next_seq`, its pending prompts, its turn state, `done`, and its
retention clock (`clock::carried`), and the next id, so an id is never
given twice. Each hosted Session freezes into `EngineHandoff.ephemeral`
under that id, so its handles are transferred, adopted and ended as a
Thread's are.

- The quiesce waits for a hosted Session that is starting or that owes
  a reply. A hosted start is refused while a restart is due.
- The freeze takes what each hosted Session sent into its events, then
  answers each poll it owes with what it has. Its caller asks again, of
  the Server that follows.
- The successor and a fall back thaw each Session from its launch. One
  that cannot be frozen or thawed ends as `stop` ends it, and its caller
  hears that it ended.

**The caller through the host's gap.** A poll that is refused, dropped
or fails is asked again every 2 s (`HOST_RETRY`). Once 30 s
(`HOST_GAP`) pass with no answer, the Subagent's turn ends failed. A host
that answers `UnknownSubagent` ends it at once. A restart keeps the
host's `ServerId`, since that belongs to its Store, so a new `instance`
there changes nothing for the caller.

A follow-up, a Decision answer and a stop ride the gap on the same
schedule (`ask_host`), with one difference: a poll only reads, but these
change the Subagent, so one is asked again only when it failed before its
request went out. `Peers::call` says which (`CallFailure::sent`): a
failure to reach the host or to hear its identity is before, and anything
after is not asked again, since the host may have carried it out. Such a
call fails as before: a follow-up ends the turn as an error, and an
answer that did not arrive is said in the Subagent's transcript. The
Session's calls go out one at a time, in the order made, on one thread
(`Follower::send_controls`), so two made during the gap arrive in that
order.

**Older peers.**

- The caller's restart needs only the caller to carry this change. It
  works against a host of any version that answers `subagent.host_*`.
- The host's restart needs the host to carry it. An older caller asks a
  host that does not answer 5 times, 2 s apart, so it rides a restart
  whose gap is shorter than that and fails a longer one.
- A host without it ends its hosted Subagents on a restart. Its successor
  answers `UnknownSubagent`, and the caller's Subagent ends its turn
  failed, as before.
- A successor without it ends the caller's remote Subagent at its thaw
  (its Spawner refuses a `Processless` hand-off), and the host runs that
  Subagent on until it ends there. A host's successor without it does not
  read `ephemeral`, so each hosted CLI runs on with no owner until that
  Server exits.

## Out of scope

- **Every other way a Server ends.** `stop`, a signal, logout, shutdown,
  a crash and a kill still end every Session. The next Server resumes
  the Threads, as in ADR 0025.
- **An update on Windows.** The Windows installer cannot replace a
  running executable. An update there still sends `stop` and waits for
  the Server to end (ADR 0023, ADR 0025), so it ends Sessions.
- **What else is sent in the gap.** A Draft's first send and every act
  other than a prompt, a queued prompt and a Decision's answer are not
  held. They fail as when the Server is gone.
- **A sign-in under way.** A Machine sign-in (ADR 0051) is stopped.
- **A Thread's browser pages.** The hand-off does not carry which window
  owns each tab. An owner names a connection, and every Server numbers
  its connections from 1. The successor restores the tabs from the Store
  as any Server that starts does, none live. The window keeps its pages
  drawn through the gap, then each page loads again once the window
  claims the tab.
- **A Thread that is not freezable within 10 s.** It ends and is
  reopened.
- **A CLI outside a job, on Windows.** It is never handed over
  (`Unsupported`), because whoever took it could end the process alone
  and orphan the CLI under a `.cmd` wrapper.

## Consequences

- A Session outlives the Server process that started it. The Session is
  still disposable. A restart no longer disposes of it.
- A restart costs a running agent nothing, so the window restarts a
  Server that hands over without a question.
- Every provider adapter freezes and thaws its own state. The default
  `Session::freeze` answers `Unsupported`, so the Threads of an adapter
  without one end and are reopened on a restart.
- The document has a `VERSION` (2), and a build names those it reads
  (`READS`, 1 and 2). A field that an earlier build does not say is
  derived from the rest, or has a default that is safe to assume. No field
  says where in a log something stands: a build with a newer schema writes
  an older log anew as it opens it, and every place moves. A build
  that writes what the last one would not read, or would read wrong,
  raises `VERSION`. It keeps a document of the last one, made by that
  build, as a test's fixture
  (`crates/ferrite-server/src/tests/older_build.rs`, and `handoff-v1` in
  the Engine's fixtures).
- A build from before version 2 ends the agents of a document it cannot
  read, on every platform. So a restart back into one is the restart of
  ADR 0025, and it opens no log of a newer schema (ADR 0009).
- `welcome`'s `instance` is an optional generation-1 field with its own
  fixture, `welcome_instance.json`. `instance_uptime_ms` is another, with
  `welcome_instance_uptime.json`. `send`'s and `queue`'s `prompt_id` are
  others, with `command_send_prompt_id.json` and
  `command_queue_prompt_id.json`, and `Capability::PromptIds` has
  `welcome_prompt_ids.json`. `queue`'s `follow_up` and a Thread's `steers`
  are others, with `command_queue_follow_up.json` and `thread_steers.json`.
- A restart can take up to 10 s longer, and refuses new starts during
  that wait.
- The Engine's tests continue a frozen Thread in place and in a second
  Engine with scripted Sessions
  (`crates/ferrite-engine/src/engine/handoff_tests.rs`). They hand each
  adapter's Session over with a stand-in CLI
  (`crates/ferrite-engine/tests/it/handoff`). The Server's tests run a
  restart with the relaunch injected
  (`crates/ferrite-server/src/tests/restart.rs`), and restart either
  Server of a remote Subagent, the two linked as Machines
  (`crates/ferrite-server/src/tests/remote_handover.rs`).
- `crates/ferrite-server/tests/restart_handover.rs` restarts a real
  `ferrited server` in the middle of a turn, from a window and with
  `ferrited restart`. `scripts/restart-proof.ps1` runs both on Windows.
  They use the stand-in CLI, so a restart of a real provider CLI is not
  proven by a test. The same file proves `ferrited restart`'s exit codes
  against real Servers and a scripted one, on every platform.
