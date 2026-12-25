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
target/release/ferrite-bench.exe resize
target/release/ferrite-bench.exe typing
target/release/ferrite-bench.exe switch         # suspect 2
target/release/ferrite-bench.exe open-subagent
target/release/ferrite-bench.exe scroll-back
target/release/ferrite-bench.exe link-bytes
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
| `stream-delta` | `heavy`: 200 Blocks (100 Reads, 100 long answer paragraphs, each with about 24 inline code spans, about 9 of them checkout paths). `easy`: one short answer. `long-answer`: one answer that already holds 40 KB of Markdown prose, which the words stream into. `tail1k`, `tail2k` and `tail4k`: one paragraph with a file chip near its start, then 1, 2 or 4 KB of prose and inline code, which the words stream into, every fourth as inline code. A word should shape its own line only, so what the length costs beyond that is `tail4k` less `tail1k`. `plain2k`: the same at 2 KB with no file chip, some of its code of several words. `unbroken`: an open code block of one 18 KB line of numbers, which has no place for a word to break and which the words go on. | 120 words streamed one at a time into the focused Pane, about 25 ms apart. Per delta: the window step that drew it (`carried_step_ms`), all window steps from the send until it was drawn, and the wall time from the agent's send to the frame (`send_to_drawn_wall_ms`). Also the window thread's busy share while streaming. |
| `resize` | `chips`: one answer of 40 KB of paragraphs with inline code and file chips. `plain`: the same with inline code only | The Panel's edge dragged 4 px a frame for 120 frames, 24 px in and out again, so the answer's column gets a new width. Per frame that gave it one: the window's work from the pointer's move to the end of the frame that drew it (`frame_ms`, its p90 and its worst). |
| `typing` | `long`: one finished reply of 3,000 lines of Markdown (prose, lists, short code blocks). `short`: the same, 30 lines, so what the length costs is `long` less `short`. The rest are `long` with a side chat open in the Panel, its first question asked: `beside` types in the Thread's prompt box and `inside` in the side chat's, its agent idle after a reply of 30 lines; `beside-live` and `inside-live` do the same while its agent streams a few letters every 25 ms. What the side chat costs is each less `long`, where the Panel shows its Overview. | 200 letters typed one at a time into the prompt box, 60 ms apart, the Thread idle and at its newest line. Per letter: from the key going down to the end of the first frame that shows it (`key_to_frame_ms`, its p95 and its worst). Two kinds of letter are also timed apart, since they redraw the transcript and the rest do not: the first after a click (`first_key_to_frame_ms`: going from mouse to keyboard refreshes the whole window) and those that wrap onto a new line, so the prompt box grows and the transcript shrinks (`grown_key_to_frame_ms`). Also every draw until the next letter (`draws_per_letter`), and the window thread's work until then (`window_ms_per_letter`). Both are also taken over 50 paces of 60 ms with nothing typed (`still_draws_per_pace`, `still_window_ms_per_pace`): what a stream draws on its own. |
| `switch` | `4mb` and `50kb` of log, warm. `child180mb`: 180 MB of log, cold. `child180mb-unindexed`: the same, with no index beside the log. `child180mb-indexing`: the same, clicked 300 ms after the Server began to make that index. `child180mb-warm`: the same log, warm | From a click on the Thread's nav row to the first frame that draws its last answer (`click_to_drawn_ms`), and the window's busy time in between. In a warm case another client had the Server revive the Thread seconds before, and the Server holds a revived Thread for 60 s. The click finds its index in memory, so these time the newest page's trip to the window and the window's work, not the log's read. `child180mb` is cold: the Thread is parked, and the click on its row in the Parked shelf has the Server read the index beside the log, as an earlier Server left it, and the lines since. In `child180mb-unindexed` and `child180mb-indexing` it reads all of the log. All three also report `server_load_ms`, from the click until the Server tells its clients the Thread is open, and `server_load_thread_cpu_ms`, how long the Server's busiest thread ran by then: the one that reads. What it is short of the first is waiting (Windows only, looked at every 10 ms). Every case reports the working set of the Server's process before the click and its peak, and that of the window's process before the click and once the answer is drawn. |
| `open-subagent` | `child180mb`: in the log of `switch child180mb`, a Subagent of the last turn, finished | From a click on the Subagent's row, in its turn's unfolded work, to the first frame that draws its report: the window holds none of its rows and asks the Server for them. |
| `scroll-back` | `child180mb`: Main of `switch child180mb-warm`'s Thread, whose answers are 6 KB at most. `long-answers`: 40 turns, each answered with 64 KB of Markdown | The wheel, 120 px every 16.7 ms, from the live end up to the first prompt (`up_`) and back down (`down_`). Per frame: how long the window worked in it (`frame_ms`, its p99 and its worst) and how many worked for longer than a frame (`frames_late`), how many showed the end of the rows there are (`frames_waited`), and the furthest a prompt in view stood from where the wheel took it (`off_px`). The window's private memory every 40 turns (`private_<n>_mb`). Then the same history with no window over it, each step with nothing else to wait for: from a look at the first row drawn until those above it are here, all the way up (`above_ms`, `above_worst_ms`), the most rows drawn at once (`most_rows_drawn`), from the live end to the first line in one jump (`to_start_ms`), and a search of all of it (`find_ms`). |
| `link-bytes` | `singly`: each delta is heard before the next is said. `behind`: the window hears none before all are said, so those that wait for it are sent as one | The bytes and the messages that carry 1,000 stream deltas of 5 letters to a window that watches the Thread. |
| `server-start` | `n20` and `n1` open Threads, about 2 MB logs each. `big1`: one, with `child180mb`'s log. Each log has the index an earlier Server left | From spawning `ferrited server` to the window welcome and to the first API answer (`thread.list`). Then the same start in this process, timed in parts: Store opened, Engine made, each Thread revived, with how long the thread that does it ran (`inproc_revive_cpu_ms`). |
| `nav-parked` | `parked500` and `parked0` parked Threads | The `stream-delta` measurement on the easy transcript. Work done once at window start is timed apart, as `settle_ms`; `settle_git_starts` counts the git processes the window started by then. |
| `idle` | `files100k` and `files10` tracked files in the checkout | 10 s of a window nobody touches, one Thread's details card open: the window's busy time (its background tasks run on the same thread here), its longest step, its steps over 50 ms and the git processes it started. Then how long a file written in the checkout takes to change the card's Changes row (`edit_to_drawn_ms`). |
| `pump-disk` | `stream`: `stream-delta heavy`. `turns`: 50 prompts, each its own turn of 40 words, 25 ms apart. `steers`: the same prompts sent into one running turn | Each call the Server's pump makes into the disk (`sync`, `rename`, `create`, `log_write`, and `look`, a file asked its time or length): count, median, p95, worst, and how many passed 100 ms (`_stalls`). Also the disk's share of the pump's busy time and of the wall clock, and the longest pump pass. `turns` and `steers` also time each prompt from the window's send until the agent has it (`to_agent_*`). Each call also goes to stderr as `DISKCALL <pump or worker> <call> <ms> <whether a sync of the same log was running>`, and each pass over 100 ms as `SLOWPASS` with how much of it was disk. |
| `search` | `400mb`: `child180mb`'s Thread after 200 parked ones of 1.1 MB | The first two letters typed in the palette of a Server just started, until its first message is drawn (`first_answer_ms`). Then each further letter, 120 ms apart: another client's ask of the same words, until answered (`later_answer_ms`, `later_worst_answer_ms`), and the window's longest step while typing. Then ⏎ on a message in the middle of the 180 MB log, until it is drawn (`jump_ms`). The Server process's working set before the search and after it. |
| `provider-lines` | `claude-stream`, `codex-stream`: 4,000 text deltas of a word each. `claude-tool`, `codex-tool`: 60 tool results of 16 KB to 1.5 MB of text, the median 64 KB | One line as the CLI prints it, taken in by the Session's reader up to the events it sends (`us_per_line_*`), with the allocations that took. The lines are the providers' own captures (`crates/ferrite-engine/tests/fixtures`) with other words, ids and outputs. |
| `pages` | `older20` and `older1` older pages of 200 Blocks (settled turns of a prompt, two Reads and a long answer), over a newest page of `stream-delta heavy`'s 200 Blocks | A transcript view alone in the window, with no Cockpit and no Server. First the older pages come in one at a time, each above those held (`page_added_ms`, with the frame it drew). Then 120 words stream into the newest page: handing the view its pages and drawing the frame (`delta_ms`), and the view's own part before that frame (`delta_reconcile_ms`). The words are applied to the core transcript outside the timing. |
| `agents` | `agents20` and `agents1`: the older pages of `pages`, each of whose turns started a Subagent, over a running turn with four Subagents still at work. `turn20` and `turn1`: one settled turn over every page, its fold shut, that left one behind | The same view. The last Subagent reports what it does 120 times (`progress_ms`, and the view's own part, `progress_reconcile_ms`). In `agents20` and `agents1` a call in the newest page then opens and shuts 120 times (`open_ms`, `open_reconcile_ms`). |

How each metric checks that the work really ran:
- `stream-delta`, `nav-parked` and `pages`: every delta must be drawn (read from the frame's text).
- `resize`: most moves must give the answer's column a new width, and only those are timed.
- `typing`: after each key, the prompt box's drawn text must hold all that was typed. A letter that never shows, one that shows in the other prompt box, or a frame without the side chat ends the run with a panic, so the run reports no number and counts as an error.
- `agents`: every progress line must be drawn on its Subagent's row.
- `pages` and `agents`: the oldest Block must have a row.
- `switch`: the last answer must be absent before the click and drawn after it. In a cold case the Server must open the Thread after the click, not before. In `child180mb-indexing` the index must not be there by the click.
- `open-subagent`: the report must be drawn after the click and the row, which is Main's, no longer.
- `scroll-back`: the first prompt must be drawn at the top and the last answer at the end again, and a prompt must have been followed from frame to frame. The search must find the first prompt, and only it.
- `link-bytes`: the messages must carry every delta's words, in turn.
- `server-start`: the API must list N Threads.
- `idle`: the card must show its Changes row, and the edit must change it.
- `pump-disk`: every delta must be drawn (`stream`), or every prompt must be in the Thread's log at the end and have reached the agent once (`turns`, `steers`).
- `search`: the message gone to is said once in the store, and must be drawn after ⏎.
- `provider-lines`: every timed line must send one event. The work line has a digest of every event sent, so two builds that decode alike print the same one.

A miss counts as an error.

## How it drives the app

`stream-delta`, `nav-parked`, `typing`, `switch`, `open-subagent` and `scroll-back` set up the app like this:
- The production Server pump (`ferrite_server::fixture_machine`) serves a socket. For `switch`, `open-subagent` and `scroll-back` it runs in a process of its own (`ferrite-bench serve <store>`), for the others on a thread.
- A client attaches over that socket as this computer's Server.
- That client feeds the production Cockpit window, drawn off-screen with `ferrite --headless`'s app (real DirectWrite shaping, 1440x900).
- The bench plays the agent: it sends production-shaped `SessionEvent`s down each Session.

What differs from the shipped app:
- The window's executor is gpui's test scheduler, so the window's background tasks run on the window thread inside a step.
- The test clock moves only when the bench steps the window, every 0.5 to 1 ms. The Cockpit's 8 ms pump timer (`PUMP_MS`) fires on the first step after it is due, so a pump can run up to one step late.
- A test-support build records each frame's debug bounds and text.
- Nothing is presented to a GPU, and no vsync paces the draws: a dirty window draws at once. On screen a letter also waits for the next refresh (up to 16.7 ms at 60 Hz) and for the GPU, and two changes within one refresh share a draw.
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

Fixtures are built once and kept in `%TEMP%/ferrite-bench/fixtures`. The 100k-file repo takes about 5 minutes. Delete a fixture's folder to rebuild it. A fixture that holds logs is kept under `log-schema-<version>`, so a new schema builds its own, and the older folders can go.

## Finding the limiter

Profile a run you do not report, in an elevated shell, because WPR samples the kernel:

```sh
scripts/bench/profile.sh target/prof/heavy target/release -- \
    target/release/ferrite-bench.exe stream-delta --case heavy
python -I scripts/bench/stacks.py target/prof/heavy.txt --within scenarios6stream
python -I scripts/bench/stacks.py target/prof/server.txt --process ferrited.exe
```

`stacks.py` lists the busiest threads, then the inclusive and self shares of each function on one thread (`--thread`). `--within` and `--exclude` keep or drop stacks that hold a frame matching a pattern.
