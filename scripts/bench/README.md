# Perf baseline: `ferrite-bench`

One command per metric. Each command runs the production code on a heavy case
and an easy case, alternating them (A, B, A, B, ...). It prints, per case, the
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
target/release/ferrite-bench.exe stamp          # suspect 5
```

Flags:
- `--runs N` sets the runs per case (default 5).
- `--case <case>` runs one case once and prints its `BENCH {json}` line.

Every run except `stamp`'s starts in a fresh process with a fresh Store.

## Metrics

| Metric | Heavy / easy | What it times |
|---|---|---|
| `stream-delta` | `heavy`: 200 Blocks (100 Reads, 100 long answer paragraphs, each with about 24 inline code spans, about 9 of them checkout paths) / `easy`: one short answer | 120 words streamed one at a time into the focused Pane, about 25 ms apart. Per delta: the window step that drew it (`carried_step_ms`), all window steps from the send until it was drawn, and the wall time from the agent's send to the frame (`send_to_drawn_wall_ms`). Also the window thread's busy share while streaming. |
| `switch` | `4mb` / `50kb` of log | From a click on the Thread's nav row to the first frame that draws its last answer (`click_to_drawn_ms`), and the window's busy time in between. The Thread was revived by another client, so this window has never watched it. |
| `server-start` | `n20` / `n1` open Threads, about 2 MB logs each | From spawning `ferrited server` to the window welcome and to the first API answer (`thread.list`). Then the same start in this process, timed in parts: Store opened, Engine made, each Thread revived. |
| `nav-parked` | `parked500` / `parked0` parked Threads | The `stream-delta` measurement on the easy transcript. Work done once at window start is timed apart, as `settle_ms`. |
| `stamp` | `files100k` / `files10` tracked files | One `git_read::checkout_stamp` on a warm cache. `git status` is timed alongside it for scale. |

How each metric checks that the work really ran:
- `stream-delta` and `nav-parked`: every delta must be drawn (read from the frame's text).
- `switch`: the last answer must be absent before the click and drawn after it.
- `server-start`: the API must list N Threads.
- `stamp`: moving a file's mtime back must change the stamp.

A miss counts as an error.

## How it drives the app

`stream-delta`, `nav-parked` and `switch` set up the app like this:
- The production Server pump runs on a thread (`ferrite_server::fixture_machine`) and serves a socket.
- A client attaches over that socket as this computer's Server.
- That client feeds the production Cockpit window, drawn off-screen with `ferrite --headless`'s app (real DirectWrite shaping, 1440x900).
- The bench plays the agent: it sends production-shaped `SessionEvent`s down each Session.

What differs from the shipped app:
- The window's executor is gpui's test scheduler, so the window's background tasks run on the window thread inside a step.
- A test-support build records each frame's debug bounds and text.
- Nothing is presented to a GPU.
- Provider JSON parsing is skipped.
- The titlebar has no menus.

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
