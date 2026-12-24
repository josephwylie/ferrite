---
status: accepted
date: 2026-12-23
---

# Past Threads are searched by reading their logs

⌘K finds a message in any Thread that says the words typed, and ⏎ goes to
it. A message can be older than what a transcript draws (200 Blocks) or
holds (2000 Blocks or 4 MiB, ADR 0025), so neither the search nor the jump
can ask the transcript.

## Decision

**No index on disk.** The first search reads each Thread's log forward,
once, and keeps in memory what was said (`ferrite_engine::store::Said`):
the operator's prompts and Main's answers, not Subagents, tools or
thinking. Later searches scan that. A line that cannot hold any of it is
passed over by its first bytes, unparsed. What was said is joined and
taken back as a transcript does it, so a rewound or retracted prompt is
not found. Ten minutes without a search let it all go.

**One rule for "is this still the log I read?"**: `ReadMark::still_marks`
(`store/read_mark.rs`). A mark keeps how far the log was read and a hash
of the first and the last 4 KiB before that. A log that still matches is
read on from there; any other is read from its start. A last line with no
newline is not there yet. Whoever else keeps what a log said uses this
rule, and not a length or a time alone.

**Off the pump.** The Server answers on a thread of its own and holds no
lock the pump takes.

**A message's name is its Thread and where its first line begins**, in
bytes past the log's header line. The log only grows, so that survives a
revival, a rewind and the fold's limits. It survives an upgrade to a new
schema too, which writes the header anew and keeps every byte after it:
going to a message opens its Thread, and that upgrades an older log. A log
written anew by anything else can put another line there, so the Server
checks that a message still begins at that byte, and else answers that it
is gone. It reads the message from the file it checked, never from one an
upgrade has put in its place since.

**A prompt is said once an agent has it** (schema 21). Its `prompt` line is
the message. The lines that hold it, hand it over or let it go
(`prompt_held`, `prompt_handed`, `prompts_let_go`) say nothing, as a
transcript draws nothing of them, and do not part an answer they stand in.

**A jump is drawn from the log where the live rows do not hold the
message.** The window asks for what stood round it (`search::Request::Around`:
up to 20 messages and 512 KiB on each side) and replays those records into
Blocks of their own. When the live rows hold the same message, the window
goes to it there. Else the Pane draws the passage (`ferrite_pane::passage`)
in place of the live rows, says at both ends that more is not shown, and
keeps the pill up as the way back. A passage never takes an action on a
live Block: its Blocks' ids are set apart (`Block::apart`). A send, End
and the pill leave it.

**Every machine is asked, and none is waited for.** One request, `search`,
answered `search`. A Server from before it refuses, and lists nothing. The
palette draws each answer as it comes, after its own rows, and drops one
for words since typed over. The rows live in the palette's view (ADR 0041).

## Consequences

- The first search after a start, or after ten idle minutes, costs one
  read of every log. A log whose length and time are as they were is not
  opened again.
- Three messages of one Thread and thirty in all are listed; the heading
  says how many matched. A fork's copy of its parent's messages is listed
  once.
- A log line that says something new must be taught to `said.rs`, which
  has a test that compares it with the transcript's own replay.
