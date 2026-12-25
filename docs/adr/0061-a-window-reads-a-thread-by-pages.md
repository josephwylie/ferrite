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
  log, counted from the end of its header, and which of its rows it is). An
  upgrade writes the header anew and nothing after it, so a name that was kept
  is good after one. The log never joins two lines, so a line's place is
  certain as it is taken. A link may send several deltas as one message, which
  keeps each one's place (`WireHeard::then`).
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
  the `LogPages`, takes one reading after another on a thread, and answers off
  the pump. The log's own writing lane does not do it, because a first pass of
  a long log would hold back its writes. The thread and the open file last for
  2 s after the last read (ADR 0009), so the next read does not open it again.
  A delete has the desk close it at once and waits for that. A park does not
  wait: a history being sent is sent whole, and the file closes after it.
- **The index is kept in a file beside its log** (`log.index`,
  `store/history/saved.rs`), so the first question after a Server's start
  reads the lines since it was saved, not the log. It is derived: it holds
  nothing the log does not, and one that is missing, torn, of another log or
  from another fold is built anew. The file begins with the fold that made it,
  how far it goes, a hash of the first and the last 64 KB of the lines it
  covers, and a hash of itself. The fold is a hash of every source it could be
  made by (`crates/ferrite-engine/build.rs`), so nobody has to say that one
  changed. The price is that nearly every update builds each index anew. Places count from the end of the
  header, so a header written anew leaves it good. Those two reads do not see a
  line changed in the middle of a log, which Ferrite never does. A page that
  then does not read as it says has the log read whole.
- **A Thread at work saves its index each time its log grew** by 1 MiB, or
  by the length of the index if that is more, so it writes no more index than
  log. The desk does it, never the pump, and it covers only lines the disk has.
  A log under 1 MiB has none. Every other log gets one from a sweep after the
  Server's start, on a thread that gives way to every other as it reads
  (`store/indexing.rs`). It takes no lock of the Store meanwhile, since the pump
  could then wait for a thread that is not let run: a debug build panics there.
- **An index is worth less than its log.** None is begun, nor its log read for
  it, with less than 256 MB of the disk free, one that fails leaves nothing
  behind, and none takes the place of one that covers more. Whoever deletes a
  Thread waits for each thread that writes its index.
- **What was read is let go once its Thread rests.** The desk lets go of the
  index a minute after the last question to a Thread at rest, watched or not,
  and at once for one a Server's start took in. A Thread at work asks again and
  again, so its index stays and reads on from where it stopped.

- **The link carries it as it is.** A window sends `watch` and is sent one
  `opening`, then every input after it with a `seq` one above the last
  (`protocol/pages.rs`). It asks with `read_history` and is sent an `answer`,
  or `unread` with why not. Its end of this is a `Follower`, the same for an
  Engine in its own process.
- **A window with a hole opens again.** A `seq` it did not expect, or a
  `reset`, has it watch anew. It draws what it had until the opening comes. On
  a link that was lost it goes on from its last `seq`, if the Server still has
  what followed (`Ring`). A Server that was started again sends it whole, and
  the window reads on at the row it was at (`Mirrors`), since rows keep their
  names.
- **Two versions do not meet.** An opening and an answer carry the log's own
  lines, so both ends name the shape they write (`HistoryShape`) in their first
  message. Any other pair is refused there, before the window is shown a
  Thread, and says which Ferrite to update.
- **Every time is the Server's.** What began when crosses as milliseconds
  since the Server's boot, and a window sets it on its own clock.
- **A Pane draws the rows around where it looks** (`Look`): at the live end,
  at the rows in view, or at one it goes to. Those are 100 rows (`DRAWN`) or a
  megabyte on either side of the rows in view, and as many as those where a
  reader sees more. The Reader asks for a page while it has less than twice
  that on a side, and lets go of those past four times that, above and below.
  So a reader far back holds none of the live end's rows but the newest page,
  which goes on hearing.
- **What is drawn does not move the row that is read.** What a Pane drew
  stands until the rows it goes to are here. Rows whose
  texts are too long to parse within a frame come once those are parsed, off the
  window's thread (`transcript/ahead.rs`). A turn that ended is drawn whole
  or not at all, up to 2 MB of log, because its work folds away under its
  prompt, and part of a turn would not. The first and the last row say that
  there is more, or offer to read again what could not be.
- **Find in a Thread counts all of it.** Where rows are not here the Server
  says how often each row has the words (`search::Request::Within`), reading
  the Subject's pages as a window's are read. That count gives each hit its
  number, so the numbers stay as pages come and go. A step to a hit goes to its
  row. An answer names the question it is to, and one to an earlier question is
  dropped. The Server makes one search for a window at a time: of those it is
  asked for meanwhile it makes the newest. Where rows were said since that this
  window has not drawn, the total is "at least" (`3 of 17+`).
- **What acts on a row asks the history for it.** Which rows there are is read
  off `ThreadView::rows`, which has each row of a Subject, here or gone. What a
  Pane draws and what a page holds decide nothing. A row's words are had by
  its name: from the window where it holds them, else from the Server
  (`read_rows`), which reads them off its log. Where that fails, the Thread
  says why. So Retry, Rewind and Bring back reach a row however old it is.

## Tradeoffs

- The Server holds an index per Thread that works or was read in the last
  minute: 37 MB for the log of 181 MB once all of it was built or asked for. Its
  file is 9.7 MB and is read in about 25 ms; building it anew takes under a
  second. That happens once after each update. The windows then wait for the
  longest log of an open Thread, about a second for 220 MB, and the sweep sees
  to the rest.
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
- A row that gains words after a find counted it keeps its count until the
  words sought change.
