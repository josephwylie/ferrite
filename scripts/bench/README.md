# Perf baseline: `ferrite-bench`

One command per metric. Each command runs the production code on heavy and
easy cases, alternating them (A, B, A, B, ...). It prints, per case, the
median and range of the runs, the error count, and the work done. Report
numbers only from a `--release` build, the profile the Windows installer
ships.

```sh
cargo build --release -p ferrite-bench
# A separate invocation, so ferrited is built without the bench's test-support features.
cargo build --release -p ferrite-server --bin ferrited

target/release/ferrite-bench.exe stream-delta   # suspect 1
target/release/ferrite-bench.exe switch         # suspect 2
target/release/ferrite-bench.exe server-start   # suspect 3
target/release/ferrite-bench.exe nav-parked     # suspect 4
target/release/ferrite-bench.exe idle           # suspect 5
target/release/ferrite-bench.exe pump-disk      # the Server pump and the disk
target/release/ferrite-bench.exe provider-lines
target/release/ferrite-bench.exe pages
target/release/ferrite-bench.exe agents
```

Run it with no arguments for the metrics and their cases (`METRICS` in
`harness/src/main.rs`).

Flags:
- `--runs N` sets the runs per case (default 5).
- `--case <case>` runs one case once and prints its `BENCH {json}` line.
- `--case <case> --base <path to another ferrite-bench>` compares two builds.
  It runs the case in the other build, then in this one, `--runs` times over,
  so both meet the same machine noise.

Every run starts in a fresh process with a fresh Store.

To compare a change with its base, build both packages in the base's
checkout too and pass that `ferrite-bench`. `server-start` starts the
`ferrited` beside each `ferrite-bench`, so copy an executable elsewhere only
together with its `ferrited`.

## Metrics

| Metric | Cases | What it times |
|---|---|---|
| `stream-delta` | `heavy`: 200 Blocks (100 Reads, 100 long answer paragraphs, each with about 24 inline code spans, about 9 of them checkout paths). `easy`: one short answer. `long-answer`: one answer that already holds 40 KB of Markdown prose, which the words stream into. | 120 words streamed one at a time into the focused Pane, about 25 ms apart. Per delta: the window step that drew it (`carried_step_ms`), all window steps from the send until it was drawn, and the wall time from the agent's send to the frame (`send_to_drawn_wall_ms`). Also the window thread's busy share while streaming. |
| `switch` | `4mb` and `50kb` of log, warm. `child180mb`: 180 MB of log, cold | From a click on the Thread's nav row to the first frame that draws its last answer (`click_to_drawn_ms`), and the window's busy time in between. `4mb` and `50kb` are warm: another client had the Server revive the Thread seconds before, and the Server holds a revived Thread for 60 s. The click finds it in memory, so these two time the history's trip to the window and the window's work, not the log's read. `child180mb` is cold: the Thread is parked, and the click on its row in the Parked shelf has the Server read and replay the log. It also reports `server_load_ms`, from the click until the Server tells its clients the Thread is open. Every case reports the Server process's working set before the click and its peak. |
| `server-start` | `n20` and `n1` open Threads, about 2 MB logs each. `big1`: one, with `child180mb`'s log | From spawning `ferrited server` to the window welcome and to the first API answer (`thread.list`). Then the same start in this process, timed in parts: Store opened, Engine made, each Thread revived. |
| `nav-parked` | `parked500` and `parked0` parked Threads | The `stream-delta` measurement on the easy transcript. Work done once at window start is timed apart, as `settle_ms`; `settle_git_starts` counts the git processes the window started by then. |
| `idle` | `files100k` and `files10` tracked files in the checkout | 10 s of a window nobody touches, one Thread's details card open: the window's busy time (its background tasks run on the same thread here), its longest step, its steps over 50 ms and the git processes it started. Then how long a file written in the checkout takes to change the card's Changes row (`edit_to_drawn_ms`). |
| `pump-disk` | `stream`: `stream-delta heavy`. `turns`: 50 prompts, each its own turn of 40 words, 25 ms apart. `steers`: the same prompts sent into one running turn | Each call the Server's pump makes into the disk (`sync`, `rename`, `create`, `log_write`, and `look`, a file asked its time or length): count, median, p95, worst, and how many passed 100 ms (`_stalls`). Also the disk's share of the pump's busy time and of the wall clock, and the longest pump pass. Each call also goes to stderr as `DISKCALL <pump or worker> <call> <ms> <whether a sync of the same log was running>`, and each pass over 100 ms as `SLOWPASS` with how much of it was disk. |
| `provider-lines` | `claude-stream`, `codex-stream`: 4,000 text deltas of a word each. `claude-tool`, `codex-tool`: 60 tool results of 16 KB to 1.5 MB of text, the median 64 KB | One line as the CLI prints it, taken in by the Session's reader up to the events it sends (`us_per_line_*`), with the allocations that took. The lines are the providers' own captures (`crates/ferrite-engine/tests/fixtures`) with other words, ids and outputs. |
| `pages` | `older20` and `older1` older pages of 200 Blocks (settled turns of a prompt, two Reads and a long answer), over a newest page of `stream-delta heavy`'s 200 Blocks | A transcript view alone in the window, with no Cockpit and no Server. First the older pages come in one at a time, each above those held (`page_added_ms`, with the frame it drew). Then 120 words stream into the newest page: handing the view its pages and drawing the frame (`delta_ms`), and the view's own part before that frame (`delta_reconcile_ms`). The words are applied to the core transcript outside the timing. |
| `agents` | `agents20` and `agents1`: the older pages of `pages`, each of whose turns started a Subagent, over a running turn with four Subagents still at work. `turn20` and `turn1`: one settled turn over every page, its fold shut, that left one behind | The same view. The last Subagent reports what it does 120 times (`progress_ms`, and the view's own part, `progress_reconcile_ms`). In `agents20` and `agents1` a call in the newest page then opens and shuts 120 times (`open_ms`, `open_reconcile_ms`). |

How each metric checks that the work really ran:
- `stream-delta`, `nav-parked` and `pages`: every delta must be drawn (read from the frame's text).
- `agents`: every progress line must be drawn on its Subagent's row.
- `pages` and `agents`: the oldest Block must have a row.
- `switch`: the last answer must be absent before the click and drawn after it. In a cold case the Server must open the Thread after the click, not before.
- `server-start`: the API must list N Threads.
- `idle`: the card must show its Changes row, and the edit must change it.
- `pump-disk`: every delta must be drawn (`stream`), or every prompt must be in the Thread's log at the end (`turns`, `steers`).
- `provider-lines`: every timed line must send one event. The work line has a digest of every event sent, so two builds that decode alike print the same one.

A miss counts as an error.

## How it drives the app

`stream-delta`, `nav-parked` and `switch` set up the app like this:
- The production Server pump (`ferrite_server::fixture_machine`) serves a socket. For `switch` it runs in a process of its own (`ferrite-bench serve <store>`), for the others on a thread.
- A client attaches over that socket as this computer's Server.
- That client feeds the production Cockpit window, drawn off-screen with `ferrite --headless`'s app (real DirectWrite shaping, 1440x900).
- The bench plays the agent: it sends production-shaped `SessionEvent`s down each Session.

What differs from the shipped app:
- The window's executor is gpui's test scheduler, so the window's background tasks run on the window thread inside a step.
- The test clock moves only when the bench steps the window, every 0.5 to 1 ms. The Cockpit's 8 ms pump timer (`PUMP_MS`) fires on the first step after it is due, so a pump can run up to one step late.
- A test-support build records each frame's debug bounds and text.
- Nothing is presented to a GPU.
- Provider JSON parsing is skipped (`provider-lines` times it alone).
- The titlebar has no menus.
- The fixture Stores are written by the production Engine in one sitting, turn after turn, so a mark (the log checkpoint that can name where a revive starts reading) falls at a turn's end, not on an agent's pace.
- A cold click is cold for the Server, not for the disk: the run has just copied the log, so the system's file cache holds it.

The 180 MB log is shaped like a long orchestrating Thread's: about 200
Subagents hold 93% of its bytes (median 0.4 MB, largest 2.2 MB), and Main
says too little (under 8 MB) for a mark to name a replay base. The build
fails if the marks, the bases or that share come out otherwise. Building it
takes a few seconds.

Set `BENCH_SHOTS=<folder>` to save PNGs of what a run drew.

Isolation:
- Every Store is the bench's own, under `%TEMP%/ferrite-bench`. A run's folders are removed once its process exits.
- `FERRITE_SOCKET`, `FERRITE_THREAD_ID` and `FERRITE_BIN` are dropped.
- `FERRITE_STORE` points at a scratch folder.

Fixtures are built once and kept in `%TEMP%/ferrite-bench/fixtures`. The 100k-file repo takes about 5 minutes. Delete a fixture's folder to rebuild it.

## Finding the limiter

Profile a run you do not report, in an elevated shell, because WPR samples the kernel:

```sh
scripts/bench/profile.sh target/prof/heavy target/release -- \
    target/release/ferrite-bench.exe stream-delta --case heavy
python -I scripts/bench/stacks.py target/prof/heavy.txt --within scenarios6stream
python -I scripts/bench/stacks.py target/prof/server.txt --process ferrited.exe
```

`stacks.py` lists the busiest threads, then the inclusive and self shares of each function on one thread (`--thread`). `--within` and `--exclude` keep or drop stacks that hold a frame matching a pattern.
