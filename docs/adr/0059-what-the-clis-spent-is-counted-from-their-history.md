---
status: accepted
date: 2026-12-22
---

# What the CLIs spent is counted from their history files

The Usage page shows what Claude and Codex spent on a computer: tokens,
and what they would have cost at API prices, over the last day to the
last 90. That takes in every session of the CLI, not only a Thread's, so
a Thread log cannot answer it. Both CLIs write each request's tokens into
the session files they keep.

## Decision

The Server counts its own computer's files (`ferrite_engine::usage_history`)
and a window asks for the count: `usage_history`, replied
`usage_history {history}`. The count is tokens by half hour, model, speed
and length of prompt, so nothing of a session leaves its computer but
that. The window prices it (`ferrite_core::usage_history::prices`), so a
new price needs no new count.

**Read once.** What a file held is kept in `usage-history.jsonl` beside
the Store, with its size, its time and how far it was read. A file with
the same size and time is not opened. One that grew is read on from there,
if the bytes before that place are what they were; else it is read whole.
A line goes in as each file is read, so a Server that stops loses one
file's work. A line that says it goes on from one that is not there, as where the
ledger was damaged, sends its file to be read whole. The ledger is written anew when half of it is dead, and
keeps 92 days.

**Off the pump.** An ask answers with the count as it stands and starts a
read on a thread of its own when the last began ten seconds ago. `unread` says
how many files are left and `reading` that a read is under way: the window
asks again in two seconds while there is either, else in a minute, so new
work shows within about a minute. Limits asks for the first count alone. A read that finds every file as the last
one left it opens none, nor the ledger.
Files are read a line at a time and only a line that names usage is parsed.

**Each request once.** Claude writes a message once per block, and a
resumed session copies the one before it: the message's and the request's
ids are its key, and of two copies the larger counts are kept. Codex
writes the session's running total: a request is what the total grew by.
A fork's file begins with its parent's lines, all written within a second
of each other, and those are passed over. Where Codex names each response
(`token_usage_record`), those are counted and the totals are not.

**Every computer once.** The window asks each linked computer and adds what
they say. A count carries its `origin`, a key of when its folders were
made, so two Servers of one computer are counted once. What a computer
last said stands when it cannot be reached; one that never answered is
named beside the total.

**A cost is an estimate.** Prices are the vendors' own API pages', in one
table with the date they were read. A model that is not on them has no
cost: it shows its tokens. A subscription charges none of this.

## Consequences

- A history copied to another computer is counted on both: a count says
  nothing of single requests.
- A session a CLI has deleted before Ferrite first counted is not in it.
- Grok's and Gemini's CLIs keep no such count, so neither is on the page.
- A price that changes is changed for the past too.
