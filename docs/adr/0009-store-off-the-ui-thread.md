---
status: accepted
date: 2026-10-07
amended: 2026-12-24
---

# The Store writes off the pump, to logs that only grow

## Context

One thread of the Server, the pump, serves every window. Whatever it waits
for, every window waits for.

A disk can be slow. Under write load on macOS a sync through the drive's
cache (`F_FULLFSYNC`) took up to 2.6 s. With each sync slowed to 5 s and the
pump doing the saving, one first prompt held every window for 35 s and one
Factory Task for 94 s (measured 2026-12-23, Windows, a test's delay before
each sync).

A log can be large. One real Thread's was 127 MB and 189,510 records.
Replaying all of it took 32 to 42 s, and rewriting it to change its title
took 264 to 278 ms (measured 2026-10-07, macOS, release build, warm page
cache).

What Ferrite has said is done must still be done after a crash.

## Decision

1. The pump does not wait for the disk. It changes what it holds in memory
   and hands the save over. Only whoever must not act before the save waits
   for it.
2. A Thread is one append-only log, and that log is the only truth about it.
   A change of its title or model is one more record. Nothing rewrites a log
   but its upgrade to a newer schema.
3. A log carries marks that say where reading may start, so opening a Thread
   costs what is kept of it, not what was ever said in it.

## Who writes

**One process.** Two Ferrites can share a store, such as a dev build beside
the installed app. `Store::open` takes a lock on `<store>/.lock`. A process
that finds it taken opens the store read-only: it lists and reads Threads,
and refuses to change them. A file system that has no locks is the exception,
and there every process writes. All handles of one process on one directory
share one store.

**A lane for each file** (`store/lanes.rs`). A lane saves what it is handed,
in order, on a thread that lives while it has work. A Thread's log is one
file. So is each document beside the logs: the Projects, the accounts, the
settings the Server writes, the next id, each part of the Factory. One queue
for the whole store was rejected because a slow file would then delay every
other. A fixed pool of threads was rejected because enough stuck files fill
it.

**Syncs of a log have a thread of their own**, through a second handle on the
file, so words go on being written while the drive works. On Windows a write
through a clone of the first handle waits for the whole sync (32 of 32 on
NTFS). Through a second one it may still wait for a part of it (6 to 179 ms on
NTFS under load), and only the log's lane waits. Opening the log to write is
tried for 250 ms while another program has it to itself. The `ferrite-store`
thread says when a sync is due and tries again what failed.

**A log's files stay open for 2 s after their last use** (`store/open.rs`):
the one that writes it, the one that syncs it and the one its desk reads it
through (ADR 0061). So a burst of writes or a run of page reads opens each
once, and a Thread that says nothing holds none. Three things close a file
sooner:

- *Nobody can use it any more.* The Thread is parked or deleted, or its Engine
  quits or is gone. The file closes once all is synced and read, so on
  Windows, which moves no folder a file is open in, nobody waits for the 2 s.
- *A write, a sync or a read through it failed.* Once a share or a drive went
  away, its open files stay bad after it is back. The next try opens the log
  again.
- *The process has more than 32 open.* It may hold only so many: macOS allows
  256, and a Server asks for up to 10,240 as it starts
  (`ferrite-server/src/open_files.rs`). A Server's start uses the log of every
  open Thread at one moment: with 40 of them, 88 files stayed open without this
  limit. An agent takes three pipes, so 40 agents and 32 files come to 152. A
  Thread at work uses three files, so 10 of them stay under the limit. It is on
  files kept for later: one that is being written, synced or read is open
  whatever the count.

Closing each file as soon as a sync covered it was tried and left. Windows
Defender looks at a file that was just opened before it can be read, so a page
read right after a write took 9.1 ms and not 2.8 ms. A write through a handle
that was just opened also takes longer. A pool
that closes the file unused longest was rejected: it would need a list of
every open file, and a lock that each write and read takes.

**One log for each Thread** (`store/log.rs`). Whoever opens or changes a
Thread is given the same `Log`, parked or not, until all of it is on disk. So
two writers never append to one file, and a change made while a Thread is
being opened is not lost. A log has two halves. `Pending` is in memory, and is
all the pump touches. `Disk` is the file. Whoever writes takes `Disk` first
and the oldest entry of `Pending` second, so records land in the order they
were accepted, whoever writes them.

**A line's place is told as it is handed over** (ADR 0061), so no line moves
after that. Two lines are never joined. A mark is appended only while no line
waits. A change the disk refuses leaves a line of its own length that says
nothing: the summary of no call, which every Ferrite reads and none draws. A
line stays in `Pending` until it is in the file, so whoever reads the log has
all of it and asks the disk to write nothing.

## Who waits

A save handed over gives a `Receipt`. `Settles` is the only way to make one,
and it settles its receipt as refused when it is dropped unused. A thread that
panics while it saves therefore refuses that save. It does not leave someone
waiting for ever, and the lane goes on to what is behind it.

| What is saved | Whoever asked | If the disk refuses |
|---|---|---|
| **A promise**: a new Thread, a fork, a rewind, a Project, a setting, an account, a Factory change | is answered, and the agent told or started, once it is written and synced | it is withdrawn and never written later, and the asker hears why |
| **A change of a Thread's facts** (title, model, workspace, pin, watch, Delegate) or a provider switch | is answered once it is written; its sync follows | the same |
| **A record**: words, tool output, a turn's end | waits for nothing: it is shown at once | it is kept and tried again |
| **What can be learned again**: limits, model catalogs, summaries | waits for nothing; a newer one replaces one not yet written; it is not synced | it is logged |

A rewind is the exception in the first row. Its agent has already cut the
conversation, so its record is kept and tried again. The Server takes the cut
in at once, as any record, so what is said next comes after it in the log too.
Its windows are told of it, and of what comes after, once it is synced.

**An answer cannot go out before its save.** `Documents::owing` runs an act
and collects the saves made in it. What the act gave comes back inside an
`Owing`, which has to be used, and which gives it up only together with those
saves. The Server answers whoever asked for an act through `Server::answer`,
which takes an `Owing`. So an act that saves something new needs no line that
remembers to wait.

**What crosses files is written down.** A save may name the receipts it comes
after. A new Thread's log comes after the next id and its Project. A Factory
Task's Worker comes after its Thread. If one is refused, so is the save.

**A parked Thread opens off the pump** (ADR 0018), and so does the reading
back of a let-go one (ADR 0032). A provider switch reads its exchanges, a fork
its source and an import its file off the pump too. What is asked of a Thread
while it is read, and of one whose worktree is being removed, waits its turn
in the order it came. Other Threads do not wait. A new Thread does wait while
any worktree is being removed, since it might start there.

**Bounds.** A log with 16 MiB unwritten is written at once and stops taking
from its own Session, whose channel then fills. A file with 64 saves waiting
refuses the next one.

**A stop** first waits for the acts the Server took on, for at most 10 s
(`QUIESCE`). A restart waits for the same acts (ADR 0054).

## The rule is checked

`ferrite_core::disk::pump` holds the rule. The Server marks its thread as the
pump when it starts to serve. Each function that waits for the disk or for a
receipt says so (`pump::waits`). Where the two meet, a debug build panics. So
each test that runs a Server checks the rule on the paths it takes. A release
build goes on, and logs each such place once.

A question about a path waits as a sync does: on a disk that sleeps, `exists` can
take seconds. So a function that asks one, reads a file or starts a process says
so too (`disk::asks`, or `pump::waits`). `scripts/check_pump_disk.py` finds each
one in the Engine and the Server that does not, and its unit tests run it in CI. The guard itself
still speaks only on a path a test takes.

`pump::Excuse` lists what the pump may still wait for:

| Excuse | What it covers | Why it stays |
|---|---|---|
| `Leaving` | writing every log at a stop or a hand-over | no window is served any more |
| `Settings` | reading `settings.json` when a call asks about linked machines | a window writes that file, so memory may be behind it |
| `Parked` | reading a parked Thread's facts, or whether it was ever prompted, off its log | a bounded read (below), except for a prompt far into a log older than schema 13, which is looked for in all of it |
| `Scripted` | the start of a scripted agent, in a test or the demo | it is ready when `start_after` returns; a provider's start waits on a thread of its own |

## Questions about a folder

The pump needs answers from the disk too: which repository a folder is in, whether
a tree still stands. It gets them in one of these ways.

- **An act that names a folder.** `Server::knowing` looks at the folders on a
  thread of its own, then runs the act with what the disk said (`workspace::Looked`).
  The code of the act is the same as before: a folder that was looked at is
  answered from memory, any other from the disk. One window's starts, its Project
  acts and the cancel of a start keep the order they were asked in. What else
  the act waits for is asked after the look, since it can begin during one. An act
  whose window has closed by then is done all the same, unless it is about the
  window (`Op::outlives_its_window`).
- **A Session start.** What it asks (the tree, its branch, the root) is asked in
  its `Preparation`, on the thread that prepares it. A worktree is forgotten after
  a failed start when that preparation never made it, not when a look says so.
- **Where an agent works.** Each tool call that names a file is judged on a thread
  of its own, in order (`engine/following.rs`). A restart carries what is not
  judged yet. A Thread that parks first opens again once the rest is judged.
- **A root from before Projects.** It is asked about before the prompt is taken
  (`Engine::ready_for_prompt`), and again at each Session start.
- **Which Threads there are.** The Store reads the folder once, when it opens, and
  keeps the ids in memory.
- **A prompt's files.** A provider reads them on a thread of its own, and all the
  Session is told meanwhile goes out behind that prompt (`providers/outbox.rs`). A
  restart waits for that.

## A prompt

A prompt is a line in its Thread's log from before any agent has it. No other
file holds it.

| State | What the disk has | What the window shows | What a crash there leaves |
|---|---|---|---|
| accepted | nothing | the text, as unsent | no agent had it, and the window keeps its text |
| held | a `prompt_held` line, synced: its id and its text | it waits in the queue | it comes back to the Composer. No agent had it |
| handed over | whom it goes to, synced: a provider, and the conversation once that has a name | it is sending, queued at its provider, or steering | what that agent read is asked of its provider (below) |
| recorded | a `prompt` line with the same id, perhaps not synced | it is history | as handed over, if a power cut took the line. Else as on disk |
| on disk | both lines, synced | it is history | the agent had it, and the log has it once |
| taken back, or dropped | a `prompts_let_go` line with its id | its text is in a Composer, or nowhere | if a crash took the line, the text comes back once more |
| let go of, and perhaps still in a provider's queue | the same, with whom it was handed to | the same | nothing comes back. The next Session there is told to drop it |

**In memory a prompt stands at one stage**, in one map by its id (`Queue`),
and the lists a window shows are read off that. A list for each place a prompt
can be was rejected: two of them could hold one prompt, or none. Whoever
speaks of its queue is named (`Queue::observe`): a provider's answer moves only
what that provider was handed, in that conversation.

**An agent gets a prompt only after the disk has that it goes there**
(`Queue::handed`). So no agent acts on a prompt that a crash can lose, and the
log never calls a prompt unsent that an agent may have. A prompt that only the
disk holds up says whom to in its held line, and costs one sync. One that
waited for a turn's end or a Session to start says so in a `prompt_handed`
line of its own, and costs a second. Saying it in the held line all the same
was rejected: a crash while an agent starts would then warn of a prompt that
no agent ever had, and an agent takes seconds to start.

**What was handed over is asked of its provider** once its Session is gone:

| Provider | Who says what it read | When nobody can |
|---|---|---|
| Claude | its session file, read on a thread of its own. A line that cannot be read is passed over | the file is missing, damaged, not read in 30 s, or of a conversation Claude never named |
| Codex | its next Session on that conversation: its history, then its queue | Codex cannot start, cannot list its queue, or the Thread left the conversation |
| Grok, Antigravity | nobody | always |

Until it is known the prompt stands in the queue. What the agent read is
recorded, once. What it did not comes back to the Composer. What nobody can
say comes back too, and as the Composer takes it a Notice says that the agent
may already have it, and why nobody knows.

**Codex answers a steer it never reads.** It takes a steer into a turn it is
stopping, says so, and drops it with that turn (0.171.0). It names each steer a
turn read before it says the turn is over. So a steer not named by then was
not read, whatever the answer to it was or will be, and it goes out again.
Codex starts nothing by itself after a turn is stopped: what it had queued
goes out again as one prompt, and its own copies are dropped.

**A deletion no Session was there to hear is kept.** Codex keeps its queue
with the conversation, and runs it in a Session to come. The `prompts_let_go`
line of such a prompt names whom it was handed to, and the next Session's list
is held against it. Codex can start the first of its queue before it hears
that. The prompt is then shown as history, for an agent has it.

**A save has 30 s.** After that the prompt is not sent, whoever sent it has
the text again, and they hear why (`Queue::settle`). A sync that fails is
tried again for as long as the log is open, so without a bound a prompt would
wait on it with no end. A drive that recovers needs less: the longest a prompt
waited for one and was then saved is 13.2 s (the save bench, Windows). Reading
what Claude read has the same 30 s, and so has a provider that does not say,
with no turn running, whether it took a prompt. Those come back with the
Notice. Escape and Stop take a prompt back sooner, while no turn runs ahead of
it: whoever sent it hears that it was stopped, and has it as it was.

A window asks for one prompt of a Thread at a time, so more can wait there
behind a save. They never overtake it: a prompt that comes back brings those
behind it back too, in order.

**The id makes a replay safe.** The held line, the agent's history and the
`prompt` line share it. A held line is open until a `prompt` or a
`prompts_let_go` line names its id (`HeldPrompts`). A rewind or a reset does
not close one.

**A prompt that comes back is not sent by Ferrite.** The operator sends it.
An idle agent's prompt is recorded when it is written to the agent's pipe, so
a power cut before the agent reads the pipe leaves it in the log and unread.

A `queue.json` beside the log, as before schema 21, was rejected. Two files
have no order between them, so a crash could lose a prompt from both. The
upgrade moves what that file held into the log with the same rename. One that
cannot be read stays where it is, and a Notice names it. The file does not say
which conversation its prompts were handed to, so neither does the log of
those.

## The log

**Facts are appended.** The header is written once. A later change appends a
`facts` record that restates every fact, so the newest one is enough. A
provider switch is one `handover` record that carries the facts it switches
to, so the switch and its facts land together or not at all. A log from before
schema 13 has its facts in its header alone, and its `handover` records carry
none.

A change someone waits for is written whole or taken back off the log. If it
cannot be taken back, nothing more is appended until the Thread is opened
again and repaired.

A second file for the facts was rejected. A crash could split two sources of
truth, and a switch could not land with its facts. Rewriting the header in
place was rejected because a torn write would destroy the one line that has
nothing before it to recover from.

**Marks.** A mark restates the facts and counts the turns and Subagents a
parked row shows. One is appended
once 1 MiB, or 16 times the last mark's size if that is more, has been written
since the last. One is also appended when a Thread is parked, Ferrite quits, a
log is upgraded, or a rewind lands. A mark is appended only when everything
before it is synced, so it never vouches for a line a power cut took. Under a
stream that never pauses on a slow disk it waits.

A mark is never truth. It once also named a base, where a replay might start.
The index of a log (ADR 0061) finds that itself, and what an older mark says
of one is passed over.

**Reading.** A parked row reads the header and then back from the end to the
newest mark. Counts for a log older than schema 13 are worked out off the pump
and kept in `summaries.json`, which may be deleted. A Thread is opened from the
index of its log, and nobody replays it (ADR 0061).

**Repair.** After a crash only what follows the newest whole mark is in doubt.
A last line that lacks only its newline is given it. Anything unreadable is
first copied to `log.damaged-<offset>.jsonl` and synced, and only then cut
off. If the copy fails, nothing is cut and the log takes no more records.

**Upgrade.** The first time an older log is opened to be written, it is copied
under a new header, byte for byte, up to its last readable line. The copy is
synced and renamed over the log. What was unreadable is kept as in a repair.
An older Ferrite refuses a log of a newer schema, and there is no way back.

## Syncs, and what a crash can cost

Words are written at the next boundary (a sent prompt, a Session's start, a
turn's end, a Decision), or once they have waited 5 s.

| When | How far |
|---|---|
| after each write to a log, before each mark, and for each document | a barrier: `F_BARRIERFSYNC` on macOS, a data sync elsewhere |
| a new Thread, a park, a quit, a rewind, an upgrade or a repair, and every log within 30 s of a write | through the drive's cache: `F_FULLFSYNC` on macOS, a data sync elsewhere |

macOS's plain `fsync` is not used. It does not order writes, so a power cut
could keep a later block and lose an earlier one.

- A crash of Ferrite loses the words not yet written: up to 5 s of them, or
  more while the disk is behind.
- A power cut also loses what no sync reached: up to 30 s on macOS, where a
  barrier leaves data in the drive's cache. What is lost is always the end of
  the log.
- What was answered as saved survives a crash of Ferrite. A promise survives a
  power cut too, but for one case: on macOS a document behind a barrier may
  still be in the drive's cache.

**A quit** writes every log, however long that takes, and then waits at most
500 ms for syncs and documents. A document that misses it keeps its old
version whole, and nobody was told it was saved. A log that cannot be written
leaves its records in `log.pending-<pid>-<n>.jsonl` beside it. The next opening
reports that file and does not merge it. A panic writes what every log holds
before the process unwinds.

## What an agent is told

Four rules hold for the context a provider is given. Tests name them by
number.

1. Every logged event is logged once, in order.
2. The ids a Session resumes by are always known, however far back the log
   says them.
3. A provider switch hands over every exchange since the last reset, read from
   the log itself and never from the rows that are held of it.
4. Nothing the store does to a log loses a record. Marks and facts append, an
   upgrade copies bytes, and a repair keeps what it cuts.

## Consequences

- A slow disk delays the one who asked. It delays the other windows only where
  an `Excuse` applies.
- A refused save is heard after the change was shown, and the change is then
  taken back. A park that cannot be written is reported afterwards, and the
  Thread will not open until it is.
- Each busy file costs a thread, and each busy log a second one and a second
  handle, which it keeps for 2 s.
- While more than 32 log files are open, each burst of writes and each read
  opens its file again.
- Opening an old log costs one pass over all of it, once.
