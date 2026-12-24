# 0025 — Agents live in a headless Server; the window is its client

Status: accepted 2026-10-15 (Herdr benchmark, Foundation #1). Amended
2026-11-17 by the Groups amendment below, 2026-11-21 by the
`ferrite-server` amendment, 2026-12-02 by the pump's wake, and 2026-12-08
by ADR 0054, under which a restart no longer ends Sessions.

## Context

Every Session is a child of the window today. `ferrite::main` opens the
Store (taking its single-writer claim, ADR 0009), builds
`ferrite_core::cockpit::Cockpit` with the production `Spawner`, and the
window calls `Cockpit::pump` every frame. Quitting or crashing the window
ends every agent, and the at-launch self-update (ADR 0023) has to run
before any Session exists for the same reason. A second Ferrite gets a
read-only Store.

The plan (§1) asks for
Herdr's split: a background server owns the agents, the app attaches to
it, and the agents keep running when it goes. It also settles the upgrade
path: restart the server when the agents are idle and resume each Thread,
never a live process handoff.

Three facts about the current code decide the shape:

- `Cockpit` is already headless. Everything that must keep running without
  a window is in it: Sessions, writers, the prompt queue, deferred finish,
  Handover, the memory watchdog, stale-CLI restarts, the titler, Notices.
  Only the Roster's per-window part (focus, View, fullscreen) and Drafts
  are about one window.
- The window reads a Thread through `ThreadView`: its `Activity` (which
  holds the `Transcript`) plus flags and menus. `Activity` is a pure
  function of the `ActivityInput`s applied to it, and the Store already
  replays a log into the same Activity a live run built
  (`a_flushed_turn_replays_identically_after_reopening`).
- The Store's `Record` is a versioned, append-only-compatible schema
  converted from `SessionEvent`, so it is already a stable wire form for
  everything durable. What it lacks are the live-only inputs: Decisions,
  tool drafts, MCP state, menus, queue acknowledgements, Notices.

## Decision

### One binary, a `server` mode

The Server is `ferrite server`, a mode of the existing binary, not a new
crate. The plan calls it `ferrited`; that is the process, not an artifact.

- One artifact means the app and its Server can never come from different
  builds inside one install, packaging and signing are unchanged, the
  LaunchAgent points at the bundle's own executable, and `cargo run -p
  ferrite` always has a Server to start.
- The entry point is `ferrite_core::server::run`. `ferrite/src/main.rs`
  dispatches `server` before `visual::boot`, the self-update and anything
  else that touches GPUI, so the Server process never initialises a
  window, Chromium or the self-update. Remote hosts (#6) will need a
  binary without GPUI's shared libraries: that becomes a second `[[bin]]`
  over the same `server::run` when #6 lands, not now.

### Layout

All new code is in `ferrite-core` (ADR 0001: no GPUI there).

| Module | Owns |
|---|---|
| `protocol` | The frozen generation-1 client contract: message types, error codes, `Unknown` fallbacks, conversions to and from core types. No I/O. Fixtures in `protocol/fixtures/gen1/`. |
| `engine` | What `Cockpit` does today minus the window: the Store and its claim, every Session, writers, the queue, pending Decisions, Notices, Groups, the registry, the shared half of the Roster, and every policy (Handover, sweep, stale-CLI restart, titler, suggestions, deferred finish). Emits protocol messages into per-connection outboxes; takes protocol commands. Single-threaded, the pump's thread. |
| `link` | Transport: newline-delimited JSON framing, the per-connection two-lane outbox, the Unix socket and Windows named pipe, the handshake, reconnect with replay, and an in-process pair for tests and `--demo`. Since ADR 0049 the Server's end of each connection (the outbox, the replay ring, `Connection`) is its own module, `connection`. |
| `server` | `run`: adopt the login environment, open diagnostics (`logs/server.log`), claim the Store, build `Engine` with the production spawner, listen, watch signals and macOS logout, drive the pump loop, restart itself. Also `agent`: LaunchAgent plist and `launchctl` calls, the Windows Run key, and `ensure_running` for the app. |
| `cockpit` | The client. Keeps its public API so `CockpitView` changes little; acts become protocol commands on a `Link`, and each Thread is a mirror (Activity + `ThreadState`) fed from the stream. Keeps the per-window Roster and Drafts. |

The production `Spawner` (`ferrite/src/session.rs`) and the login-shell
environment (`ferrite/src/shell.rs`) move to core, since the Server spawns.
The scripted demo spawner stays in the app; `--demo`, `--load` and every
app test run `Engine` in-process over the in-process link. Since ADR 0049
that Engine is a fixture, and the demo is a development build's: `cargo run
-p ferrite --features demo -- --demo`.

### Process lifecycle

The window reconciles its Pane views with the client Roster on each pump,
including Threads opened or parked by another client. It does this after
bootstrap completions adopt their Draft's Composer, retaining surviving
editors and their unsent text. Focus resolves by Pane identity, and removing
an unfocused Pane preserves the focused identity. The ordinal survivor rule
applies only when the focused Pane itself goes away. Without these rules,
background task closures could leave keyboard input and paste aimed at an
offscreen editor. The two-client Composer regression covers this path.

**Where it listens.** `server.sock` in the Store's directory,
`~/.ferrite/threads/server.sock` (the directory 0700, the socket 0600), refused to any peer whose `getpeereid` uid is not ours. A
stale socket (nothing answers a connect) is removed before binding; a live
one means a Server already runs. On Windows, the pipe
`\\.\pipe\ferrite-server-<user SID>-<Store hash>` (FNV-1a of the
Store's path: a hash no toolchain changes, since an app and a Server from
different builds must find one pipe), created with
`FILE_FLAG_FIRST_PIPE_INSTANCE`, `PIPE_REJECT_REMOTE_CLIENTS` and a DACL
granting only the user; the client checks the pipe server's process owner
is itself before sending anything. Both use blocking I/O and a thread per
connection direction, like the rest of core: no async runtime (the pipe
is opened overlapped, each transfer waited for, so a connection's two
threads never serialize on its handle).
`FERRITE_STORE` moves the socket with the Store so tests and a second
install never meet the operator's Server.

**Starting.** The app calls `server::agent::ensure_running`: connect; if
nothing answers, on macOS `launchctl kickstart gui/<uid>/<label>` when the
LaunchAgent is installed and the Store is the operator's own
(`~/.ferrite/threads`: a dev or test Store never starts the operator's
Server), otherwise (and always on Windows) start
`<current_exe> server` detached: a new process group with null stdio on
Unix, `DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW |
CREATE_BREAKAWAY_FROM_JOB` on Windows. A job that does not let the
starting process break away refuses that, and no Server starts: one
inside the job would end with it. Then it waits up to 5 s for the
socket. A restart's successor starts the same way (ADR 0054), but when
the job refuses it starts inside the job, where its predecessor already
lives. The Store's claim is the single-instance guarantee: a second
Server that cannot claim it exits 0 before binding (a failure exit would
have launchd respawn it every 10 s for as long as the first one runs).

**LaunchAgent (macOS).** Settings › Server › "Start at login", on by
default, installed at the first launch of a bundled app before
`ensure_running`, so the first Server is already launchd's (not for a
development build, which uses the detached start and does not offer the
setting: it would point the operator's LaunchAgent at `target/`). It writes
`~/Library/LaunchAgents/com.github.josephwylie.ferrite.server.plist` —
`ProgramArguments` = the bundle's executable and `server`, `RunAtLoad`,
`KeepAlive { SuccessfulExit = false }` (restarted after a crash, not after
a clean stop), `ProcessType` = `Interactive` (amended 2026-10-26 by ADR
0034: no `ProcessType` is Standard, which clamps the Server and the agents
alike to UTILITY; the agents take their own lower class) — then `launchctl bootstrap gui/<uid>` (a label already loaded
counts as done). Turning it off only deletes the plist: `bootout` would
SIGTERM the running Server, so the job stays loaded until logout and
nothing starts it at the next login. Each launch rewrites the plist if
the bundle moved; a job already loaded keeps the old path until logout
(re-bootstrapping it would SIGTERM a Server that may be running), so
when a kickstarted Server does not answer within 5 s, `ensure_running`
starts the detached one and waits again. Provider CLIs stay in the Server's process group, so when a crashed
Server's job ends launchd kills what it left (its default, no
`AbandonProcessGroup`) before starting the next one: an orphaned Codex
app-server would otherwise hold its thread's lock against the resume. A
LaunchAgent runs in the login session, so `claude`/`codex` see the
operator's keychain. `SMAppService` was rejected: it wants a signed
bundle and an Objective-C bridge, and releases may be unsigned.

**Windows.** The same setting writes or removes
`HKCU\Software\Microsoft\Windows\CurrentVersion\Run\FerriteServer` =
`"<exe>" server`. A crashed Server is restarted by the next app launch or
reconnect; there is no supervisor.

**Running.** The pump loop owns `Engine` on one thread. It waits on the
command channel with a 16 ms timeout while any Session is live, or
indefinitely when none is. (Amended 2026-12-02 below. It sleeps until a
client speaks or the doorbell rings.) Each pass applies commands in arrival order,
drains Session events exactly as `Cockpit::pump` does now, and pushes
messages into outboxes. At boot it revives every Thread marked open (the
existing `.open` markers, staggered as in ADR 0018), so after a crash or
reboot the Threads resume without a window.

What the pump publishes costs what changed, not what is open (amended
2026-10-26). The Engine's open Threads are a `Threads`, which marks a
Thread changed whenever it hands one out to change; a publish builds the
`ThreadState` of the marked Threads alone, and sends one that differs
from the last it sent. The one exception is `walk_mut`, for the walks
that look at every Thread on every pass: it marks nothing, and each
walker marks the Threads it changes. A debug build checks each publish
that every unmarked Thread still reads as it was last sent, rebuilding
them all as before, so a debug Server's latency is not a release one's. An open Thread's Project is
answered from memory, never from its log: it is a header fact no
amendment changes.

**Stopping.** SIGTERM and SIGINT set a flag the pump sees. On Windows so
do a console's Ctrl+C and close (a Server run by hand) and `WM_ENDSESSION`
at logout and shutdown: the Server the app starts has no console, so it
keeps a hidden top-level window for that message, and holds the process
up while the pump flushes. The pump flushes
every writer, ends every Session without parking it (the open markers
stay, so the next boot resumes the same Threads; resume ids are already in
the log as `init` records), and runs `Store::quit` with the existing
deadline. On macOS a thread registered with `notify(3)` for loginwindow's
`logoutNoReturn` / `shutdownNoReturn` does the flush first, because
loginwindow kills the provider CLIs 15–20 s before launchd's SIGTERM
(after Herdr's `platform/macos/shutdown.rs`; the keys are undocumented, so
a missing key falls back to SIGTERM). After that point the Engine freezes:
Sessions that close are not recorded as ending or restarted. `stop {when}`
from a client does the same, at once or when idle (as `restart` below),
then exits 0.

### Durability

- The Engine flushes a Thread's writer at turn end (as now), when a Decision
  is requested, and when one is answered or closed. The log's own lane
  writes it at once, off the pump (ADR 0009, amended 2026-12-23). A crash
  before that write ends loses those records from the log. An answer the
  agent already has is not taken back.
- Decisions are never persisted (unchanged). A Decision pending when its
  Session ends is closed for every client (`session_ended`).
- `Input::Revived` closes an open turn as interrupted: a Thread whose log
  ends inside a turn (a crash, a kill, "restart now") reads "interrupted"
  instead of looking idle with no outcome. The transcript changes, not the
  log: nothing is written that the provider did not say.

### Protocol, generation 1

One JSON object per line, internally tagged by `type`, over the socket.
The connection opens with `hello` and nothing else; the Server answers
`welcome`, then `snapshot`. The automation API and CLI (plan §2) were
to share the listener with another `role` in `hello`; ADR 0027 gives them
a socket of their own instead. Nothing here depends on it.

The contract rules, frozen with generation 1 and kept for as long as an
app or Server of generation 1 can exist:

- Fields are never removed, renamed or retyped. New fields are optional
  (`#[serde(default)]`); unknown fields are ignored (no
  `deny_unknown_fields` anywhere in `protocol`).
- Every enum that crosses the wire has an `Unknown` fallback
  (`#[serde(other)]`). An unknown message `type` decodes to `Unknown` and
  is ignored; an unknown command with an `id` is answered `unsupported`.
- Optional behaviour is negotiated by name in `capabilities`, never by
  version comparison.
- A change that cannot follow these rules is generation 2, offered beside
  1, not instead of it.

Client → Server:

| Message | Meaning |
|---|---|
| `hello {generation, client:{name, version}, capabilities[]}` | Gen-1 capabilities: `render_visual` (this client can draw Visuals); `parked_threads` (it lists the Server's parked Threads off `parked`, ADR 0026; every window says it, and a Server now publishes rows to every window). |
| `watch {thread, resume?:{boot_id, after}}` / `unwatch {thread}` | Stream a Thread's inputs. Without `resume`, or when it cannot be met, the stream starts with an `opening`. Only watched Threads stream; every Thread's `ThreadState` and `digest` are always sent. A window watches the Threads it draws at Transcript level, and unwatches one 30 seconds after it stops drawing it (ADR 0032). |
| `read_history {thread, question}` | The pages a window lacks of a Thread it watches (ADR 0061). Answered by `answer` or `unread`. |
| `command {id, op, …}` | One per act that changes shared or durable state: `open`, `bootstrap` (a Draft's first prompt; replied once the Thread starts), `cancel_bootstrap {request}`, `send`, `queue`, `unqueue`, `cancel_queued {edit?}`, `take_recovered`, `recall`, `interrupt`, `start_fresh {thread}` (a Thread whose provider lost its conversation starts a new one, the transcript's latest turns carried as context), `stop_subagent {thread, key}`, `answer {thread, handle, answer}`, `control`, `set_model`, `set_effort`, `set_provider`, `rename`, `park`, `revive`, `revive_group`, `delete`, `import`, `group` (replied with what dissolved), `layout`, `project`, `notice` (open, dismiss, read, seen), `show_subject`, `read_rows {thread, subject, first, last}` (rows a window knows of and does not hold, replied `rows`; ADR 0061), `say`, `worktrees_listed`, `cli_replaced`, `settings_changed`, `server_defaults {set?}` (replied with the Server's own file, reread; ADR 0026), `cli {action}` (`versions`, `check` or `update {provider}`: the Server's machine's CLIs, replied `clis` or `cli_updated`), `sign_in {provider, step}` (`status`, `start`, `finish {code?}` or `cancel`: the Server's machine's CLI signs in with its own sign-in, replied `sign_in_status`, `sign_in_page`, `signed_in` or `changed`; ADR 0051), `accounts {step}` (`list`, `start`, `finish {code}`, `cancel`, `take {id}`, `put {…}` or `remove {id}`: the accounts the Server's machine holds, replied `held_accounts`, `sign_in_page`, `account_added`, `code_refused`, `account_token` or `changed`; ADR 0055), `search_files`, `list_dir {path}`, `list_repo {project}` (ADR 0026), `list_commands {provider, cwd}` (a Draft's commands, replied `commands`) and `list_sessions {cap}` (the sessions to import, replied `sessions`; ADR 0049), `usage_history` (what the Server's machine's CLIs spent, replied `usage_history`; ADR 0059), `tree {request}` (a directory tree's op, on a connection of its own; ADR 0048), `review_diff {path, scope, commit?}` (replied `diff`), `review_read {path, scope, commit?, since?}` (replied `review`; a window falls back to `review_diff` on `unsupported`), `list_commits {path}`, `search_repo {path, query}`, `read_file {path, file}`, `review_pull_request {path}`, `list_files {path}`, `list_bases {path}`, `pick_base {path, base}` (ADR 0021), `pull_request {path}` (ADR 0026), `restart {when}`, `stop {when}`. Each gets exactly one `reply`. |
| `rendered {request, png?, error?}` | The answer to a `render`. |

Server → Client:

| Message | Lane | Meaning |
|---|---|---|
| `welcome {generation, server:{version, executable}, boot_id, capabilities[], error?, uptime_ms?, server_id?, now_ms?}` | — | `error.code = unsupported_generation` when the generations do not meet; the Server then closes. `uptime_ms` is the `at_ms` clock now. `server_id` and `now_ms` are gen-1 additions (2026-11-22): the Server's own id and its wall clock now (below). |
| `snapshot {boot_id, revision, threads[], roster, decisions[], groups?, registry?, notices?, providers?, parked?, digests?}` | — | Everything a window draws before any transcript. `roster` is the shared half: open Threads in order and the park order. A Server without `digests` predates ADR 0032: its windows watch every open Thread. |
| `opening {thread, seq, opening}` | reliable | What a watched Thread was at `seq`: Main's newest page of rows, who its Subagents are, and what runs or waits (ADR 0061). Made off the pump thread, and sent before any later input of that Thread. |
| `answer {thread, answer}` / `unread {thread, number?, error?}` | reliable | What a window asked with `read_history`, or why it or an opening could not be read. |
| `input {thread, seq, at_ms, place?, input, then[]?}` | reliable | One `ActivityInput` the Engine applied, in order, with where its line stands in the log. `then` says the deltas that go on from it, each with its own place. |
| `decision {thread, subject?, handle, decision}` / `decision_closed {thread, handle, by}` | reliable | To every client, watching or not. `by`: `answered {client}`, `cancelled` (the provider withdrew it), `session_ended`, `server_restart` (the Server restarts or stops). A watcher also reads each Decision from its Thread's inputs. |
| `reply {id, ok?, error?:{code, message}}` | reliable | Codes: `already_answered`, `invalid_answer`, `unknown_thread`, `unsupported`, `restarting`, `failed`. |
| `thread {revision, state}` | latest-wins per Thread | `ThreadState`: everything `ThreadView` reads that is not Activity — Header facts, Attention, starting/busy/working/background, queued prompts, suggestion, command and model menus (only to a window watching the Thread: they are nearly all its bytes), permission modes, supported controls, store error, generation, whether its title is being written (`titling`). |
| `tool_draft {thread, tool, input}` | latest-wins per tool | `SessionEvent::ToolDraft`, already a snapshot of the input so far. |
| `digest {thread, digest}` | latest-wins per Thread | What every surface away from the Transcript reads (ADR 0032): Main's status, turn and outcome, pending Decisions, work behind Main, the Wall card (Main's, and the shown Subagent's), turn and Subagent counts, changed files, the latest turn's finish. None of the transcript's words: the Wall card's gen1 `lines` go empty, and a turn's answer waits for its end, so a stream refolds nothing. Refolded at once when a turn, a phase, a Decision or a Subagent changes, else at most every 250 ms. |
| `roster`, `groups`, `registry`, `notices`, `providers` `{revision, …}` | latest-wins | Replaces the snapshot's field. |
| `dissolved {group, survivor}` | reliable | A Group left with one member is gone, sent ahead of the `groups` without it: every window showing it lands Solo on `survivor`, as the window whose act dissolved it does. A window cannot tell from `groups` alone which member left, and the `roster` that closes the leaver may come in a later read. |
| `parked {revision, threads[]}` | latest-wins | The Threads not open, as the Store says them: header facts, first-prompt title, last use, turn and Subagent counts. Added for machines (ADR 0026), whose windows have no Store to read; every window lists off it now, and only the rows of Threads that changed are read again. |
| `render {request, …}` | reliable | A Visual to draw, sent to one `render_visual` client (the one most recently focused). With none attached the agent is answered at once: no Ferrite window is open to draw it. |
| `allowance_warning {provider, window, threshold, used_fraction}` | reliable | A provider's allowance rose past one of the operator's thresholds. |
| `restarting {when}` / `stopping` | reliable | The client reconnects. |

The window binds pending Decisions to the Server's exact handles from the
snapshot and `decision` messages. History replay omits requests already
answered, so its local serial counter cannot reconstruct those identities.
The bindings survive a history rebuild and apply before submitting state or
answers are consumed. Reopening a window must preserve both existing requests
and the identity of the next request; blocking and async questions share this
rule.

An `input` carries `{"record": …}`, a Store `Record` exactly as the log
spells it and applied live; `{"replay": …}`, the same line replayed (a
revive's history, a Subagent's history loading); or `{"live": …}`, a
gen-1 DTO for what the Store never keeps: notices, answers, revival,
Decisions, Activity connect/disconnect, menus, MCP servers and
authorizations, rate limits, restored tool clocks. Queue
acknowledgements are `ThreadState`, not inputs. Durable
history is therefore the log's own lines, replayed as a reopen replays
them. The Store's on-disk rule is
unchanged: a log from a newer schema is refused whole. On the wire, a
record kind this client does not know decodes to `Unknown` and is
skipped, and the window says it is older than its Server.

`seq` counts a Thread's inputs within one `boot_id`. The Server keeps the
last 8 MiB of encoded inputs of each open Thread a client has watched this
boot, whether or not one still is: a reconnecting client has, by then,
stopped watching. A Thread nobody has watched keeps none, since no client
holds a `seq` of it to resume from (amended 2026-10-20). A `watch` whose
`resume` names this boot and a `seq` still held replays from there; any
other is sent an `opening`, and the client starts that Thread's mirror
from it. A client that is sent a `seq` it did not expect watches anew. `revision` counts the Server's committed changes; latest-wins
messages carry it so a client drops one older than its snapshot.
`at_ms` is the Server's monotonic clock since boot; the client offsets it
by the difference measured at `welcome`, so working timers agree across
clients.

Every Server has an id (`server::ServerId`), made the first time a Server
starts on its Store and kept in its `server-id` file, so every boot and
every route to it names one Server; remote access (`remote-access.json`)
reads the same one, and a Store paired before ids keeps the identity it
was paired with. `welcome` says it, with `now_ms`, the Server's wall clock
in milliseconds since the epoch. A window keeps both for its link
(`ServerState::Attached {id, clock}`): `clock::ServerClock` is how far the
Server's wall clock runs ahead of the window's, sampled across the
hello's round trip as T3 Code's `recordServerClock` does (the offset
nearest 0 the round trip allows, so clocks that agree read as 0), and
`local_ms` reads a Server's wall time on the window's clock. A Server from
before sends neither: no id, and its clock reads as agreeing. Added
2026-11-22, for the merged sidebar and Delegates on other machines, which
hold more than one Server at once; nothing reads them yet.

**Lanes.** One connection, one outbox. Streaming text is never dropped,
not sent latest-wins as the plan sketched: Herdr's latest-wins lane
carries whole screen states, but a delta is not a state, and dropping one
loses text. Coalescing gives the same effect losslessly: adjacent text,
thinking and tool-output deltas of one Thread are concatenated while they
wait (the merged `input` carries the last `seq`). The latest-wins kinds
(`thread`, `tool_draft` per tool, `roster`, `groups`, `registry`,
`notices`, `providers`, `parked`) take a keyed slot: a newer one drops the one of
its kind still waiting and joins the back of the queue, so it is never
delivered ahead of anything queued before it. They share the one ordered queue
rather than a second one, as first written here, because order carries
meaning between them: a `roster` that closes a Thread must not overtake
that Thread's last inputs, nor a tool draft the start that settles it. A
connection whose queue passes 32 MiB is closed with a `reply {id: 0,
error.code = lagged}`; the client reconnects and resumes, usually from an
`opening`, since 32 MiB outruns the ring. An opening and an answer hold their
turn in the queue while they are read from the log, so a log of any size (the
Store holds logs past 100 MB) neither trips the limit nor stalls the pump.
A connection the Server lets go sends what it already queued, then closes
and ends both its threads.

**Decisions.** The Engine is their only owner. `answer` names the
`DecisionHandle` the client drew (generation, serial and the provider's
request id), because a request id is unique only within one provider
process, and a replaced Session may reuse one. It is checked on the pump
thread: the Decision must be pending and not already submitting, the
answer must fit its kind (`DecisionKind::validate_answer`: the variants
each kind takes, a form's values and each question's picks), and the
whole handle must match, so a replaced Session's Decision never matches
its successor's. What only the provider's adapter can judge (a choice it
never offered) is refused there, before anything is sent, and replied
`invalid_answer` too. The first that passes is
delivered to the provider, recorded, flushed, replied `ok`, and broadcast as
`decision_closed {by: answered}` with the answering client. Every later
answer is replied `already_answered`; an invalid one `invalid_answer`,
with the Decision still pending. No one retries an answer: a client that
loses its connection with an answer in flight shows "the answer may not
have arrived", and after reconnecting draws whatever the snapshot says —
still pending means the operator answers again.

### Clients

- `Cockpit` holds a `Link` instead of a Store and a Spawner. Its mirrors
  apply exactly the `ActivityInput`s the Engine applied, so the window draws
  what it draws now. `PaneUpdate` is computed from the mirror, as the pump
  does today. Groups, the registry, Notices and the providers' state are
  read-only copies built from their latest-wins messages.
- The link is one of two. Attached (`Cockpit::attach`), an act is a
  command whose reply the window waits for, reading what arrives before it
  into an inbox, so the window is up to date when the act returns; a
  first send (`bootstrap`, answered once the Thread has started, and taken
  back by `cancel_bootstrap`) and a file search answer later. In-process
  (`--demo`, `--load`, the tests) an act stays a direct call, keeping its
  typed error; both read the same mirrors and copies. Acts only fixtures
  and tests use (injected inputs, fixture Notices, the launch-time revival
  the Server does itself) exist in-process only.
- What a parked Thread says (titles, its Project, last use, the parked
  list, turn and Subagent counts) the window lists off the Server's
  `parked` rows (ADR 0026): reading every parked log itself held the UI
  thread for hundreds of milliseconds per change. An open Thread's
  header is its mirror's, its age its digest's (`active_ms`, and
  `written_ms` for when its log was last written), and Copy conversation
  asks `read_transcript` for a history its view no longer holds: the
  window opens no Store (ADR 0049). A Draft's commands and the import
  picker's sessions are the
  Server's machine's: the window asks `list_commands` and `list_sessions`,
  and the Server runs its own CLI and reads its own disk. Titles are
  written by the Server too, from a Thread's first prompt, and reach every
  window as a rename (ADR 0049).
- Per window: focus, View (Solo or a Group), fullscreen, Drafts, the
  Composer's prompt history, find. Shared through the Server: which
  Threads are open, Groups and Layouts, projects, Notices and whether they
  are seen (each window reports what it has on screen while focused).
- Several clients may attach. A second app process attaches instead of
  getting a read-only Store, so `Store::read_only` and its banner leave
  the app. Several windows in one app are not built here.
- Quitting or closing the window ends nothing, so ⌘Q no longer asks.
  Settings › About's Server group shows the Server's version, uptime and
  live Sessions, with "Start at login", "Restart" and "Stop" (both ask
  first while an agent works or a Decision waits — the question ⌘Q asks
  today).
- Without a Server the window shows a band — a notification that stays
  up, with the reason; clicking it retries now — and keeps reconnecting
  with backoff (from 250 ms to 5 s; 2 s after `restarting`, so a Server
  coming back from `exec` is not raced by a second one). It never falls
  back to running agents itself: two pumps on one Store is the bug the
  claim exists to stop.
- The window still lists each Thread's worktrees (it runs git for its
  branch labels anyway) and sends the list as `worktrees_listed`, with
  how long ago it was read, so the Server judges it against its own clock.
  A focused window reports a Thread seen only when looking at it would
  read something, since the check runs every frame.
- Settings stay a file the window writes. `settings_changed` makes the
  Engine reread it; it applies to the next Session, as today. That file is
  this computer's: the defaults a Server's Sessions read (permissions, its
  Factory limit, follow-up suggestions, titles) and its provider CLIs belong to the
  Server's machine, so a window on a machine reads and writes them through
  `server_defaults` and `cli`, and Settings shows the machine's answer.

### Upgrading the Server

The plan's decision stands: restart when idle and resume, never hand
over live processes. (Amended 2026-12-08 below. A restart now hands its
boot to its successor, ADR 0054.)

- `welcome` names the Server's version and executable. When the app's
  version is higher (semver; equal versions never restart on their own — a
  developer uses Settings › Server › Restart) and the Server runs the
  app's own executable, the app sends `restart {when: idle}`, once per app
  run, and shows "Ferrite's server will update when your agents are idle ·
  Restart now". "Restart now" sends `restart {when: now}`.
- Idle is the predicate a stale CLI's Session already ends at (`settled`):
  for every Thread no turn, no working Subagent or background task, no
  Decision and nothing queued. New prompts are not blocked while a
  restart waits. "Restart now" asks first while that predicate is false,
  as ⌘Q does today: queued prompts are not kept.
- The executable check matters: a Server always restarts into its own
  path, so a `cargo run` app attached to the installed Server (or one from
  a moved bundle) would otherwise ask again after every restart, cutting
  the agents off each time they idle. Such an app shows the mismatch in
  Settings › Server instead.
- On idle (or now), the Engine checks its executable still exists (else
  it replies `failed` and keeps running), closes pending Decisions
  (`server_restart`), broadcasts `restarting`, flushes and ends Sessions as on
  SIGTERM,
  then restarts itself: `exec` of its own executable on Unix (same pid,
  so launchd sees no exit; the claim's file is close-on-exec, so the new
  image takes it), on Windows a detached start of `server --after <pid>`
  and exit; the new Server waits for that pid to end before it claims the
  Store, or it would find the claim held and exit, leaving none. The new
  Server revives the open Threads (`claude --resume`, `thread/resume`);
  clients see a new `boot_id` and reload their mirrors. A turn cut off by
  "now" reads as interrupted.
- The window sees a restart through (amended 2026-10-22). It says
  "restarting" from the moment it asks, or hears `restarting`. When it
  reaches a new `boot_id` it says "restarted", naming the version and,
  for a Server running its own executable, whether that is the installed
  build. If 30 s pass without a new boot, it says why it failed, and a new
  boot after that still reads restarted. Asking again while one is under way changes
  nothing. Settings › About shows the Server's build, live, the same way
  Settings › Server does. The older-build band restarts on a click.
- With ADR 0023: on macOS the installer replaces the bundle under a
  running Server, and the restart above follows. On Windows the setup
  cannot replace a running executable (and Inno's silent
  `CloseApplications` would kill the Server unflushed), so "restart to
  update", which already waits for every agent to be idle (or asks, for
  "now"), sends `stop {when: now}` and waits (up to 5 s) for the
  Server to let its windows go and its pipe to vanish with its process
  before the app quits; the relaunched
  app installs before it starts a Server, and the new Server resumes the
  Threads.
- ADR 0023's gate, "only the Ferrite holding the Store's claim updates",
  has no holder once the Server owns the Store: the app instead takes the
  same kind of lock on `~/.ferrite/update.claim` for its lifetime, and
  only its holder checks, downloads and installs. It sits beside the
  staging directory `update/`, which a download replaces whole.
- An app older than its Server (two installs, a downgrade) attaches; the
  contract allows it. It never asks for a restart.

### Failures

| Event | Before | With the Server |
|---|---|---|
| App quit or crash | All agents stop | Agents keep running; Notices wait for the next window |
| Client stalls | n/a | Closed as `lagged`, sent an `opening` (or resumed from `seq` if the ring still covers it) |
| Server crash | n/a | launchd (or the next app launch on Windows) restarts it; open Threads resume; the cut-off turn reads interrupted; launchd kills the old process group, a detached Server's CLIs exit on stdin EOF, and the Windows Job Object kills its tree |
| Logout, reboot | All agents stop | Flushed at loginwindow's point of no return; the LaunchAgent resumes them at login |
| Answer races | n/a | First valid wins; others `already_answered`; never retried |
| Ferrite update | Agents stop | Restart when idle (or now), then resume |

## Migration

Each step is one commit and leaves the app working.

1. This ADR, and **Server** in `CONTEXT.md`.
2. `Input::Revived` closes an open turn as interrupted (transcript only).
3. The pump flushes on Decision requested and answered (today's
   `Cockpit`, so it is true before the Server exists).
4. `protocol`: gen-1 types, conversions, `Unknown` fallbacks, frozen
   fixtures and their tests. Nothing uses it yet.
5. The production spawner and login-environment adoption move from the app
   to core, unchanged.
6. `engine` carved out of `Cockpit` in-process: `Cockpit` owns an `Engine` and
   calls it directly. A move; behaviour and API unchanged.
7. `Cockpit` becomes a mirror: the Engine emits protocol messages into an
   in-process outbox, and `Cockpit` builds each open Thread's Activity and
   `ThreadState` from them; every Cockpit test asserts the mirrors equal
   the Engine after each message. Still one process, and an act is still
   a direct call: the same acts become `command`s when the socket link
   carries them (step 9). Each Engine input's instant is rounded up to
   the millisecond the wire carries, so a mirror applies exactly it.
8. `link`: framing, outbox lanes, the Unix socket and the named pipe,
   handshake, replay ring, reconnect.
9. `server::run` and the `ferrite server` mode: claim, listen, pump loop,
   signals, the loginwindow watcher, `stop`. Not yet used by the app.
10. The app attaches: `ensure_running` (detached start), the socket `Link`,
    the no-Server band, ⌘Q without a question, Settings › Server status
    and Stop. Read-only Store handling leaves the app.
11. The LaunchAgent and the Windows Run key: "Start at login",
    install/uninstall.
12. Upgrade: version and executable check at `welcome`, `restart
    {when}`, self-`exec` (`--after` on Windows), the update band, the
    update claim; ADR 0023's Windows install waits for `stop {when}`.

## Test plan

Never the `live_*` tests. Scripted Sessions throughout.

- **Contract** (`protocol`): every gen-1 message and every `live` input
  kind has a fixture under `protocol/fixtures/gen1/`; each decodes, and
  re-encodes byte for byte. Fixtures are append-only: a gen-1 fixture is
  never edited, and a new optional field gets a new fixture beside the old
  one, which must still decode. Tolerance fixtures: unknown fields, an
  unknown enum value (`Unknown`), an unknown message type (ignored), an
  unknown command (`unsupported`), absent optional fields, a newer
  generation (`unsupported_generation`).
- **Mirror parity** (`engine` + in-process link): over every scripted
  scenario the Cockpit tests already run (turns, Subagents, Decisions,
  Handover, queue, interrupts), the mirror's Activity and `ThreadState`
  equal the Engine's after every pass; and in debug builds the in-process
  link encodes and decodes each message, so nothing escapes the contract.
- **Replay**: disconnect mid-turn and resume after `seq` — the transcript
  equals an uninterrupted watcher's; a different `boot_id`, or a `seq`
  past the ring, is sent an `opening` and shows what a reopened Thread shows
  plus the `live` state (connection, pending Decisions); a stalled
  reader is closed `lagged` and recovers; deltas coalesce without loss.
- **Decisions**: two clients answer one Decision — one `ok`, one
  `already_answered`, both see `decision_closed`; an invalid answer leaves
  it pending; an answer in flight across a disconnect is not resent; an
  answer to a replaced Session's Decision is refused even when the new
  Session asks with the same request id.
- **Durability** (`store` durability tests): after a `DecisionRequested`
  with no turn end the log holds everything before it; a log ending
  mid-turn revives as interrupted; SIGTERM-path shutdown leaves open
  markers and flushed writers.
- **Lifecycle**: socket mode 0600, stale socket removed, live socket
  refused, foreign uid refused; a second Server exits on the claim; the
  binary smoke test starts `ferrite server` on a temporary
  `FERRITE_STORE`, says hello, gets a snapshot, sends `stop` and sees exit
  0; the idle predicate and the restart sequence with the relaunch
  injected, including the executable check and once-per-run rule; a
  second Server exits 0; the plist is snapshot-tested (no `launchctl` in
  tests).
- **Windows**: the pipe, the Run key and the detached start are
  `cfg(windows)`; Windows CI runs the link tests on the pipe.
- **App**: the existing `CockpitView` tests run unchanged over the
  in-process Engine; one test starts a window with no Server and sees the
  band, and that quitting asks nothing. A Cockpit attached over the socket
  to a Server with scripted Sessions (server tests) opens, sends, reads the
  stream, registers a Project, answers a Decision a second window then
  finds answered, and parks.
- **By hand** before step 12 ships: quit mid-turn and relaunch; `kill -9`
  the Server mid-turn; log out and in; update with a working agent, both
  "when idle" and "now".

## Consequences

- Transcripts are held twice, by the Engine and by each window's mirror.
  Acceptable at today's sizes (ADR 0008 trims both); a leaner Engine model
  is a later optimisation, not a contract change. Since ADR 0032 a window
  mirrors only the Threads it draws at Transcript level.
- The window no longer owns the Store, so every write it made is now a
  command; a client cannot corrupt a log.
- Notices still reach the operator only through a window: with none open
  they wait in the bell. A system notification from the Server is a
  separate decision.
- The Server is a GPUI-linked executable that never opens a window; its
  memory is measured in step 9's smoke test.
- Visuals need an attached window to be drawn; the agent is told so
  rather than kept waiting.

## Amendment (2026-11-17): Groups are gone

The window shows one Thread at a time, and Groups are removed. The Engine
no longer loads, changes or publishes them. `groups.json` is left where it
is, byte-for-byte, and never read, so a Thread that was in a Group is an
ordinary Thread. Generation 1's spellings stay, as its rules require. A
Server answers `group`, `layout` and `revive_group` with `unsupported`,
sends no `groups` in its snapshot and never sends `groups` or
`dissolved`. A `bootstrap` naming a Group starts a Thread in none. A
window ignores the `groups` and `dissolved` an older Server sends.

## Amendment (2026-11-21): the Server process is a crate of its own

`ferrite-core` held both sides of the wire, and every crate of the window
(`ferrite-ui`, `ferrite-terminal`, `ferrite-pane`, `ferrite-frame`,
`ferrite-cockpit`) depends on it, so an edit to the Server's own code
rebuilt the whole window. The process is now `ferrite-server`:
`ferrite_server::run`, its pump and calls, the bridges, the remote access's
HTTPS ingress, `ferrited` (its `[[bin]]`, the same name and install path)
and `fixture_machine` (its `test-support` feature). The `ferrite` app
depends on it to dispatch `ferrite server`. No window crate does, outside
its dev-dependencies, and `scripts/ci_scope.py` checks it.

What both sides run stays in core. `ferrite_core::server` is the Server as
the rest of Ferrite sees it: `store_dir` and `settings_dir`, `agent`
(`ensure_running`, the LaunchAgent, the Run key, the systemd unit) and
`wants_restart`. The Engine, the Store, the providers and the `github`
and `clis` seams a Server reads for its windows are the crate
`ferrite-engine` (`ferrite_engine::github`,
`ferrite_engine::providers::clis`, ADR 0049), which `ferrite-server` and
the app depend on. `--demo`, `--load` and the window's tests run an Engine
in-process, a fixture behind `ferrite-client`'s `test-support`.

The Layout table's `server` row is this crate's; `Options` and `run` are
`ferrite_server::Options` and `ferrite_server::run`.

## Amendment (2026-12-02): the pump wakes when something lands

The pump waited on its clients' channel 16 ms at a time while any Thread
was open, and nothing else ended the wait. A Session's event sat in its
queue until the wait ran out, and an idle Server with an open Thread ran a
pass every 16 ms. The pump now sleeps until something it reads lands, as
the window's pump has since ADR 0041's amendment of 2026-11-21.

- **One wake, on the clients' channel.** The pump registers one waker
  with the doorbell (`Bell`). A ring past the count that the last pass saw
  as it began posts `Heard::Rang` on the pump's own channel. One
  `recv_timeout` then hears a client and a ring alike. A ring during a
  pass is not lost. Rings that land during one pass make one more pass,
  not one pass each.
- **Who rings.** Every queue the pump reads. The Engine's queues already
  rang for the window, and a provider's reader rings for each line it
  reads. The Server's own queues now ring too. They hold an agent's render
  and browser requests, API reads, the browser's disk answers, checkout
  looks, GitHub and PR reads, and the Delegates' reports and launches.
- **What still runs on a timer.** `Pace` says when the next pass is due if
  nothing wakes the pump. After a pass that was woken or moved a Thread,
  it is due a frame later (16 ms). The pump then finishes what one pass
  leaves, such as a Thread's events past the 256 that one pass drains, or
  a failed write's retry. After a pass that did nothing, it is due 250 ms
  later, as a Server with no Thread open waited before. That wait is for a
  Unix signal, since its handler cannot ring, and for clock work with no
  bell. Windows' console and session-end handlers run on threads, and they
  ring. The clock work is the sweep every 2 s, an API wait's timeout and
  stall, a browser request's deadline, the PR watcher's and the Factory's
  schedules, a snooze's end, and a turn's deferred finish. Each can now be
  up to 250 ms late. None of them answers an operator's act.
- **Batching.** A pass still takes at most 64 client messages and 256
  events from each Thread. A burst of agent output wakes the pump once,
  and the passes that follow drain it. The window draws at most once a
  frame, whatever the Server sends.
- **Idle cost.** At rest the pump runs a pass every 250 ms, and the passes
  its sweep sets off every 2 s. Before, it ran one every 16 ms.
- **Tests.** The tests' scripted Sessions ring, as a real provider's
  reader does. `tests/wakes.rs` runs a Server on an hour-long `Pace`, so
  only a wake runs a pass. An agent's event at rest reaches the window,
  and an idle Server with an open, watched Thread runs no pass in half a
  second. A test's window shares the process's bell, so each message the
  Server sends it rings once as it lands. A window in its own process does
  not.

## Amendment (2026-12-08): a restart hands the boot to its successor

"Upgrading the Server" chose to restart when idle and resume, and never
to hand over live processes. ADR 0054 reverses that choice for `restart`.
The Server now freezes its Engine and hands it to the Server process that
replaces it. That process continues the same boot, and the provider CLIs
run on. The text above stands as the record of the first decision. ADR
0054 holds the design. These parts of this ADR now read differently:

- **Sessions.** A restart ends no Session that it can hand over. A Thread
  that is not freezable within 10 s, and every Thread of a hand-off that
  the successor cannot take, still restarts as written above. Its Session
  ends and the next Server resumes it.
- **The turn in flight.** A turn that a restart hands over runs on. It
  does not read interrupted. Queued prompts travel with their Thread.
- **Decisions.** A pending Decision of a handed-over Thread stays
  pending, under the same handle. `decision_closed {by: server_restart}`
  goes only to the Decisions of the Threads that a restart leaves out,
  and to every Decision on `stop`.
- **Windows' `--after <pid>`.** A restart starts its successor with
  `--after <pid> --handoff <file>`. The successor takes the hand-off
  first, then waits for that pid to end before it claims the Store.
- **`welcome`.** It gains `instance?`, a generation-1 addition that names
  the Server process. A restart keeps `boot_id` and changes `instance`.
- **`seq` and the ring.** A handed-over Thread's ring travels to the
  successor, so a `watch` that resumes after a restart replays from its
  `seq`. The window keeps its mirrors on the same boot.
- **The window's restart watch.** It reads "restarted" when the window
  reaches another Server process, which is another boot or another
  `instance`. It reads failed at once when the Server says the restart
  did not happen, or when the window it let go reaches the same
  `instance` again. During the 2 s after `restarting`, the window tries
  this computer's Server every 25 ms and starts none.
- **Asking first.** Restart no longer asks. Stop still asks while an
  agent works or a Decision waits.
- **The Failures table.** A Ferrite update that restarts the Server
  hands the agents over. On Windows an update still sends `stop` first,
  as written above, so it ends Sessions.

`stop`, a signal, logout, shutdown and a crash are unchanged. Each still
ends every Session, and the next Server resumes the open Threads.

## Amendment (2026-12-22): the Server keeps its computer awake

A computer that sleeps mid-turn stalls every agent on it, so the Server
holds off its computer's idle sleep while they work. It is the Server's
because the Sessions are: a window may be on another computer, or closed.

- **What holds it.** `Server::at_work` alone decides, asked once a pass: a
  turn no Decision stops, a Subagent working after its turn, or a PR watch
  whose checks still run (ADR 0046). A Subagent hosted for another machine
  counts too. A Decision of a Subagent behind Main does not stop Main's
  turn. Nor does any Decision while another call of Main's runs beside it,
  known by the call's own progress (Claude times one every 30 s): a call
  that Claude keeps back behind the question reads as running too, and
  would hold for days. A Decision waiting, a watch kept `until: merged`, a
  background shell or monitor, and a Delegate on another machine do not:
  each can last for days, or runs elsewhere. A Delegate here is a Thread
  here, and counts as one.
- **A watch holds it for only so long.** While a Decision waits in its
  Thread it holds nothing, since its news could not wake the agent. What
  counts is the last good read of the PR, not the saved cursor, which stays
  behind while news waits. That read must be under 10 minutes old, and one
  head's checks hold for 2 hours at most: a required check nobody runs is
  pending for ever. The 2 hours are kept in memory, so a restart starts
  them again.
- **How long.** `GRACE`, 60 s, past the last of it, so turns back to back
  are one hold. Turning the setting off lets go at once.
- **How it is held.** One hold in the process, that ends with it however it
  ends: a Windows power request, whose handle closes; `caffeinate -i -w
  <pid>` on macOS; `systemd-inhibit --what=sleep` on Linux, its command
  reading a pipe that closes. The screen may still turn off, and closing a
  laptop's lid still sleeps it. A system that refuses is asked again after
  5 s, doubling to 10 minutes.
- **A restart lets go before its successor takes over** (ADR 0054). On
  Unix the successor is the same pid, so `caffeinate` would outlive the
  `exec` and stand beside the successor's.
- **The setting** is the machine's own (`ServerDefaults::keep_awake`), on
  by default. A Server from before it does not hold its computer awake.
