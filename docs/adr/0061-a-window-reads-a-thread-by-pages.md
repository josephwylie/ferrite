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
  when, or what waits. `Reader::live` takes that with the place the log
  ended at, and the opening is read to exactly there.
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
  where in it, what a provider switch still owes, which prompts the log holds
  and which ids an agent has read are followed line by line (`Resumption`),
  so a reopen asks `LogPages::reopening`. It reads again only the prompts
  since the last reset, those still held, and what a switch still owes. The
  lines that hold a prompt draw no row (`Record::replays`). A hand-off
  carries what the queue knows of them (`Recalled`), so it reads no log for
  that; the index says it for a hand-off that does not.
- **A read that fails forgets the index.** It would hold half a line. The
  next question reads the log anew. A damaged line is no failure: it is
  passed over, as a replay passes it.
- **The Server holds a Reader too.** It opens a Thread from its pages and
  lives on as a window does, but looks at nothing: Main's newest page, and of
  a Subagent only what its rows say. What it needs of older rows it asks the
  index for, and tests hold those answers to what a whole replay says.
- **One desk per Thread reads its log** (`engine/history_desk.rs`). It owns
  the `LogPages`, takes one reading after another on a thread that lives
  while there are any, and answers off the pump. The log's own writing lane
  does not do it, because a first pass of a long log would hold back its
  writes. It has the file open only while it reads, for a process may hold
  only so many (macOS 256, unless it asks for more). A delete waits for the
  desk to close it. A park does not, so a history being sent is sent whole.
- **What was read is let go once its Thread rests.** The desk lets go of the
  index a minute after the last question to a Thread at rest, watched or not,
  and at once for one a Server's start took in. A Thread at work asks again and
  again, so its index stays and reads on from where it stopped.

## Tradeoffs

- The Server holds an index per Thread that works or was read in the last
  minute: 37 MB for the log of 181 MB, built in under a second. It is not
  stored, so it is built anew after it was let go of: for the first question
  to a Thread that rested, for each open Thread at a Server's start, and for
  each held one at a hand-off. Those are read side by side, one per core, so
  the longest log sets how long the windows wait: about a second for 220 MB.
- On Windows opening a file, reading it and closing it each wait for a sync of
  it that runs, so an answer may wait for one of its own Thread's. No other
  window does: the desk does all three with its lock let go, since the pump
  takes that lock.
- A Server's own Transcript may start within a turn. What it draws from that
  (a suggestion after a very long answer) has the end of the turn and the
  prompt the index names.
- A line that changes a row of an old page costs a question. The page is
  read again only if its rows are here; else only its names are sent.
- A Subject whose name turns out to be another's loses its older rows for
  one round trip.
- A call said to start twice, with no item id, whose first start is on an
  older page, is drawn on the newest page too until that is next read. To
  ask would cost a question for every call.
