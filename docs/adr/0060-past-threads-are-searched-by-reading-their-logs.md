---
status: accepted
date: 2026-12-23
---

# Past Threads are searched by reading their logs

⌘K finds a message in any Thread that says the words typed, and ⏎ goes to
it. A window holds only the rows around where it looks (ADR 0061), so the
search cannot ask it.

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

**A message's name is its Thread and the lines it is on** (`Hit::lines`), as
rows are named (ADR 0061). The log only grows, so that survives a revival, a
rewind and an upgrade to a new schema: going to a message opens its Thread,
and that upgrades an older log. A log written anew by anything else can put
another line there.

**A prompt is said once an agent has it** (schema 21). Its `prompt` line is
the message. The lines that hold it, hand it over or let it go
(`prompt_held`, `prompt_handed`, `prompts_let_go`) say nothing, as a
transcript draws nothing of them, and do not part an answer they stand in.

**A jump goes to the message's row** (`Look::To`), however old it is, as
Home, Find and Go to source do. The rows round it come as a page, and the
transcript is the same one, so each row there can be acted on. Where no row on
those lines says anything any more, the Thread says that the message is no
longer in it, and the window goes to the next row there is. A send, End and
the pill go back to the live end.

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
