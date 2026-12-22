# 0018 — Revival prepares off the UI thread, staggered at launch

Status: accepted 2026-10-15 (Herdr benchmark, Hygiene). Amended
2026-10-20 by ADR 0032: a revive starts no Session, so there is nothing
to stagger; `revive_after` and `LAUNCH_STAGGER` are gone. The
preparation still runs ahead of every start. Amended 2026-11-17: a first
send's new Thread prepares its checkout this way too. Amended 2026-12-02:
a Server's launch reads its open Threads side by side (below). Amended
2026-12-22: it welcomes its windows before their logs are replayed (below).

## Context

A launch reopens every Thread whose Pane was open (`revive_launch_threads`)
before the window exists. `Cockpit::revive` made each worktree-bound
Thread's workspace real first (`ensure_workspace`): `git worktree list` for
the adoption check, or `git worktree prune` and `git worktree add` for a
tree deleted while Ferrite was off. Those calls ran on the UI thread, one
Thread after another, and the window waited for all of them. Every CLI then
started in the same instant, contending for CPU, disk and the providers'
own startup work.

The CLI itself already started off the UI thread: the production spawner
returns a starting `SessionLifecycle` whose worker spawns the process, and
the pump adopts it when ready or shows "could not start" in the Pane.

## Decision

- `Spawner::start_after(prepare, request)` takes a `Preparation` — work a
  Session's start waits on and its caller should not — and runs it before
  the start. The default runs it inline, so scripted and demo spawners keep
  their synchronous behaviour unchanged; the production spawner runs it on
  its spawning thread, ahead of the CLI.
- `Cockpit::revive_after(thread, delay)` builds that preparation: sleep
  `delay`, then the worktree's git half (`placement`: the adoption check
  for a tree standing, `place_worktree` for one of Ferrite's own that is
  missing). The branch is looked up from the registry on the caller's
  thread; nothing the closure touches needs the Cockpit. `revive` is
  `revive_after` with no delay.
- Every later start of an existing Thread's Session — the send after a
  Session ended, the memory watchdog's restart, a model, effort or
  provider change — carries the same `placement`. A worktree a revival
  could not make is tried again by the next start, never spawned into
  while missing.
- A launch revives the n-th Thread with `n × LAUNCH_STAGGER` (100 ms):
  every Pane opens at once, in its starting state, and the CLIs follow one
  by one.

## Consequences

- A worktree that cannot be made (a squatting directory, a refused `git
  worktree add`) no longer refuses the revive. The Thread opens, and its
  start fails in the Pane like any CLI that will not start, and in the
  log (ADR 0019). The next send tries again, so a squatter removed or a
  git lock released needs no close and reopen. With a scripted spawner the
  old synchronous refusal stands.
- The same holds for each member of `revive_group`: a member whose
  worktree cannot be made no longer rolls the Group back. The Group opens
  whole, that member's Pane saying "could not start". A member whose log
  will not load still rolls it back, as before.
- Every restart of a worktree-bound Thread asks git once (`git worktree
  list`, the adoption check) on the spawning thread, never the UI's.
- Several revivals may place worktrees in one repository at once.
  `workspace::ensure_worktree` and `workspace::add_worktree` take one
  process-wide lock around their `prune` and `add`: git marks a half-made worktree "initializing" only
  after creating its admin directory, and a `prune` in that instant would
  remove it.
- A first send (a Bootstrap) makes its new Thread's checkout the same
  way: the branch switch or `git worktree add` its choice asks, then
  `placement`, all in its first start's preparation. The loop keeps only
  the registry reservation, the store and the Thread, which stays pending
  until the start settles. A start that fails rolls the Thread back and
  forgets a reservation whose tree never stood (`forget_unmade`), and the
  refusal reaches the window as the first send's result.
- A Thread opened outright (`thread.start`, a Factory Worker) still makes
  its checkout before `open_choice` answers, on the loop: those callers
  reply with the outcome, and a Thread left behind by a failed first start
  would be rebound to the main checkout by the next worktree listing (an
  unregistered worktree missing from git's list goes back to main) or hold
  its Factory Task in Working. Moving them off the loop needs a reply that
  waits for the start, as a first send's does.

## Amendment (2026-12-02): a Server's launch reads its Threads side by side

A Server's launch reopened its open Threads one after another on the pump
thread before it served anyone, about 20 ms each. Every window and API
caller waited for all of them, so the first reply took 39 ms with one open
Thread and 439 ms with twenty.

- A reopening splits in two (`engine::reopen`). `Reopen::read` does
  everything that touches only the Thread's own files: the bounded read of
  its log, the replay of its history into a fresh Activity, the amendments
  reopening makes (a vanished agent worktree back to main, a model or
  effort moved out of the saved arguments) and the open marker. The
  Engine's half, taking the Thread in, puts it among the open Threads and
  starts its agent when it owes a queued prompt. Its Session is the one
  part of a Thread that cannot cross threads, so the read builds the rest.
- The launch reads as many Threads at once as there are cores, each on a
  thread of its own that asks for the operator's class (ADR 0034). It takes
  them in in launch order, which is the roster's, whichever read finishes
  first. Only the Threads being read are held whole. Each one is let go to
  its digest once taken in, as before.
- Nothing is answered before every open Thread is taken in (amended below:
  the welcome is). The Server serves once the launch is done. Connections are
  accepted from the start, and what they ask waits in arrival order. No
  reply can then omit an open Thread, and nothing can act on one not yet
  open: a snapshot, `thread.list`, the Factory, a PR watch or a Delegate
  would otherwise see a Thread still being read as closed. The launch lasts about as long as
  its slowest read while there are no more Threads than cores.
- A launch's replay goes out to nobody. No window has attached and no ring
  holds the Thread, so its journal is settled before it is taken in. The
  pump no longer encodes every replayed input only to drop it.
- Every other reopening (`revive`, `thread.revive`) reads and takes in on
  the pump, in the order it always did.

## Amendment (2026-12-22): a window is welcomed before the logs are replayed

The window opens once its Server has answered it, so the slowest replay was
part of every start of the app: a Thread whose log names no replay base is
read whole, and one log of 180 MB held the window back for as long as that
took.

- The launch lists every open Thread before the Server hears anyone
  (`Launch::start`, from `Server::boot`), then starts the replays and takes
  each in as it lands (`Server::finish_launch`). The order they are listed in
  is the roster's, whichever replay lands first.
- A Thread not replayed yet is a `Listed` in the Engine, beside its Threads
  and never among them, so nothing that walks the Threads meets a half-made
  one. It is what the log's header and tail say: a `ThreadState` marked
  `replaying`, and an outline digest with what the nav names and orders a row
  by (its first prompt, when it was last used, its turn and Subagent counts).
  How its last turn ended, its Wall card and its changed files come with the
  digest its replay is folded into, and taking the replay in removes the
  `Listed`.
- Not chosen: opening each log's writer before the welcome and replaying
  after it. The writer checks up to 1 MB of tail records per Thread, which
  with twenty Threads was most of what the welcome then waited for.
- Only the welcome and the snapshot are answered early. Every other thing a
  client or an API caller asks waits for the last replay, in the order it
  came, and the Factory, the PR watches and the Delegates take no step
  before it. So `thread.list` still names every open Thread, and a prompt
  never reaches a Thread whose conversation is not known yet.
- A log that lists but will not replay parks its Thread, as one that did not
  open was left parked before. The windows see it leave the roster.
