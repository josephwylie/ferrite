---
status: accepted
date: 2026-12-23
---

# A window reads a Thread by pages

A window that opened a Thread was sent its whole log and replayed it: over
a second for a log of 181 MB, and all of it held. It shows a screenful.

## Decision

A log is cut into **pages**, each a run of one Subject's lines that folds
alone to the rows a replay of the whole log draws there (`LogPages`). A
window holds a **Reader**: Main's newest page, on which it goes on hearing
the Thread, and the older pages near where it looks. What a Reader shows
is what a reload of the log would, always. That is a property its tests
hold it to, over made-up Threads, late and lost answers, and windows that
open at any moment (`store/history/window.rs`).

- **A row is named by its line** (`BlockId`: where the line stands in the
  log, and which of its rows it is). So the log never joins two lines, a
  line's place is certain as it is taken, and what is told by place
  (`Heard`) is never joined on a link either. Joining is the exception a
  wire message opts into (`connection::merge`), and these do not.
- **An opening is of one moment.** The log says nothing of what runs, since
  when, or what waits. `ThreadWriter::live` takes that with the place the
  log ended at, and the opening is read to exactly there.
- **An answer may come at any time.** It says the last line it was read
  to. The Reader tells the lines it heard since again on top of it, or keeps
  it until it has heard that far. So a worker may answer, and nothing has to
  come in step.
- **A Reader asks only for what it may lack**: rows near the viewport, a
  newest page to start later once that is long, or rows a line changed that
  are on no page it holds. Watching a stream asks nothing.
- **Reading writes nothing.** Lines the writer still holds are read from
  its memory. No answer flushes a log or syncs one, and one can be given
  while the disk takes nothing.
- **A row that is let go of leaves its gist.** The digest, a rewind and a
  Subagent's last words read a whole history and draw none of it. A
  Subject's newest page says what the rows before it say (`Gone`), and
  `SubjectView::rows` has every row, here or gone. A line that changes a
  gone row of a Subagent nobody reads has the Reader ask what it says now.
- **The index says how a Thread goes on.** Which conversation to resume,
  where in it, and what a provider switch still owes are followed line by
  line (`Resumption`), so a reopen asks `LogPages::reopening` and replays
  nothing.
- **A read that fails forgets the index.** It would hold half a line. The
  next question reads the log anew.

## Tradeoffs

- The Server holds an index per Thread that a window reads: 37 MB for the
  log of 181 MB, built once in under a second.
- A line that changes a row of an old page costs a question. The page is
  read again only if its rows are here; else only its names are sent.
- A Subject whose name turns out to be another's loses its older rows for
  one round trip.
- A call said to start twice, with no item id, whose first start is on an
  older page, is drawn on the newest page too until that is next read. To
  ask would cost a question for every call.
