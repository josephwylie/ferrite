# Threads

A Thread is one agent conversation in a folder. The user starts one, sends prompts,
watches the transcript fill in its Pane, renames it, parks it (its Session ends, its
history stays) and revives it later in place.

## Sub-features

- `thread-start` starts a Claude Thread in the Project and shows it in the sidebar and Pane.
- `thread-prompt` sends a prompt; the reply appears in the transcript and attention goes `done`.
- `thread-steer` sends a message while a turn runs: it steers that turn or waits for the next.
- `thread-read` returns the transcript tail as text.
- `thread-file-rows` names a call's file (`Read notes.md`); the whole path is its tip.
- `thread-effort` steps the Thread's or the draft's effort from the keyboard.
- `thread-rename` changes the title in the sidebar and Pane header.
- `thread-park` removes it from the open list; it shows under `Parked`.
- `thread-revive` restarts the parked Thread with the same id and its history.
- `thread-awake` a working Thread keeps the computer awake, and for a minute after.

## How to get to it (user POV)

- `cmd-t` / `cmd-n` or `New thread` in the sidebar, then type in the prompt box.
- While a turn runs, `enter` steers it and `cmd-enter` queues for the next turn; Settings, `Message while an agent works`, swaps the two.
- At rest, `cmd-enter` sends and shows the next open Thread, passing snoozed and working ones; what it shows takes no send or answer for half a second, nor from a held key; in a new Thread's draft it starts that Thread behind a fresh draft.
- `cmd-w` parks, `cmd-o` brings back the last parked.
- `ctrl-<` / `ctrl->` (Ctrl+Shift+`,` and `.`) lower and raise the effort a rung.
- Double-click the Pane title to rename. A single click opens the Thread's menu under
  the title's chevron, clear of the title, so the second click reaches it.
- Scripting: `ferrite thread start|rename|close|revive`, `ferrite agent prompt|read|wait`.

## Driving it with fv

Preconditions:

- Baseline run; `fv doctor` all `ok`; no Threads open.

- **Start from the composer (keyboard).** On a fresh run the Pane shows `What should we build in verify?`. Run `fv click --selector composer-block`, `fv type "Reply with exactly the word MANGO. Use no tools."`, `fv shot composer-typed` (text in the box, send arrow lit; on Linux `fv text composer-block` reads the draft), then `fv key enter`. `fv cli -- thread list` shows Thread `1` `working`; `fv cli -- agent wait 1 --timeout-ms 90000` settles `done`; `fv shot composer-sent` shows the bubble and `MANGO`, sidebar row `New thread`.
- **Start (scripting).** Run `fv cli -- thread start --cwd /tmp/fv-$FV_RUN/repo --title "Probe" --focus --ready --timeout-ms 60000 --args=--model --args=haiku`. Exit 0, `thread: 1`, `attention: idle`; `fv find view-thread-1` answers bounds (the window shows it). `fv shot thread-started`: sidebar under `verify` lists `Probe`; Pane header reads `Probe` and `main`.
- **Model really pinned.** `. /tmp/fv-$FV_RUN/run.env; pgrep -P $SERVER_PID -fl claude` (Linux: `-af`; Windows: the `Get-CimInstance` line in `SKILL.md`, "Windows") shows `--model haiku`; the Pane footer chip reads `Haiku …` (Linux: `fv text view-thread-1` lists it).
- **Prompt from the keyboard.** With the Thread focused, `fv click --selector composer-block`, `fv type "…"`, `fv key enter`; settle with `fv cli -- agent wait <id>`.
- **Prompt (scripting).** Run `fv cli -- agent prompt 1 "Reply with exactly the word PINEAPPLE and nothing else. Use no tools." --wait --timeout-ms 90000`. Exit 0, `attention: done`, `provider_session` set.
- **Steer and queue.** Run `fv cli -- agent prompt 1 "Run the shell command: sleep 20. Then say DONE."`; allow it if a Decision asks. While the sleep runs, `fv click --selector composer-block`, `fv type "also say KIWI"`, `fv key enter`: `fv shot steer-unread` shows the message in the chat at once, dimmed, with the steer mark and `Not read yet` (`fv find transcript-unread` answers bounds; `unread-edit` and `unread-remove` take it back). When the sleep ends the same bubble turns solid. `fv type "then say PLUM"`, `fv key cmd-enter` puts one in the strip over the composer instead, and it runs as its own turn. Grok cannot be steered, so both keys queue. End the run's own Server by its pid (`SERVER_PID` in `run.env`) while both wait, start it again, and both texts are in the Composer, the steer first.
- **Reply and go on.** With two or more Threads open and idle, `fv type "…"`, `fv key cmd-enter`: the message is sent (`agent read <id>`) and `fv find view-thread-<next>` answers bounds. After `cmd-n`, the same keys start the Thread (`thread list` gains it) and leave an empty Composer under `What should we build in verify?`. **Not unread:** with the next Thread waiting on a request, `fv key cmd-enter cmd-enter held:cmd-enter` sends the first and leaves the request (`decision list`); a `cmd-enter` a second later allows it.
- **Read.** Run `fv cli -- agent read 1 --lines 20`. `text` holds the prompt line and `PINEAPPLE`. `fv shot thread-replied`: the bubble and `PINEAPPLE` are visible in the Pane.
- **Unread messages come back once.** During a long tool call (`sleep 200`), send two steers with the same words (`enter`) and one queued message (`cmd-enter`). `fv key ctrl-w`, `fv key ctrl-o` (macOS: `cmd-`): `fv text composer-block` lists each once, steers first. `queue.json` in the Thread's Store folder holds them until then: `pending` at the agent, `awaiting` a Session, `after_turn`, and `recovered` for a Composer.
- **File rows.** Outside the repo, write `one/SKILL.md`, `two/SKILL.md` and `three/worker.md`, then prompt an agent that needs no answers (`--args=--permission-mode --args=bypassPermissions`) to `Read` all three by their whole paths. Click the turn's `Worked for …`, then `fv click --selector tool-group-summary`. `fv text tool-group-members` reads `one/SKILL.md`, `two/SKILL.md` and `worker.md`. Click a row beside its name: the opened body starts with the whole path when that is over 48 characters (`INPUT_ECHO_CHARS`); a shorter path is in the tip only. The tip with the whole path has no recipe, because `fv` cannot hover without a press; the cockpit test covers it.
- **Effort from the keyboard.** Haiku 4.5 has no levels (Haiku 5.5 has), so start with `--args=--model --args=sonnet`; nothing has to be sent. `fv click --selector composer-block`, `fv key "ctrl->"`: the footer chip's level goes up one (`fv shot effort-raised`), with no picker. `fv key "ctrl-<"` takes it down; at `Low` it stays. Quick presses each count: `fv key "ctrl->" "ctrl->" "ctrl->"` from `Low` ends at `Extra high`, one transcript line. With Settings (`ctrl-,`) or the palette (`ctrl-k`) up they do nothing. While a turn runs the chip holds and a toast says why.
- **Rename.** Run `fv cli -- thread rename 1 "Renamed probe"`. Answer `title: "Renamed probe"`; `fv shot thread-renamed` shows the new title in the sidebar and header (Linux: `fv text view-title` reads `Renamed probe`, and `fv text nav-list` lists it under `verify`).
- **Park.** Run `fv cli -- thread close 1`, then `fv cli -- thread list`. List is `[]`; `fv shot thread-parked`: sidebar `Parked` shows `1` and `No open threads`; the Pane shows `What should we build in verify?`.
- **Revive.** Run `fv cli -- thread revive 1 --args=--model --args=haiku --ready --timeout-ms 60000`. Same id `1`, `attention: idle` (Windows answered `done`, the state of its last turn). `fv cli -- agent read 1` still holds the PINEAPPLE exchange.
- **Awake (Windows, macOS).** `powercfg /requests` (an elevated PowerShell; Git Bash mangles its argument) or `pmset -g assertions` lists the hold. Prompt `Use the Bash tool to run: sleep 25 . Then reply DONE.`: during the turn there is one entry, `Agents are working` under this checkout's `ferrite.exe` (macOS: `caffeinate`, `PreventUserIdleSystemSleep`). It is still there 50 s after the turn, gone after 65 s. During another turn, Settings › Behaviour, `settings-keep-awake` off removes it at once; Settings › Server, `settings-server-restart` leaves exactly one.

## Gotchas

- Without `--args=--model --args=haiku` the Thread runs the CLI default (Opus), whatever the scratch `settings.json` says.
- `--args --model haiku` is a command-line error (exit 2); each value needs its own `--args=`.
- A revived Thread is not shown; run `fv cli -- thread focus 1`, and check `fv find view-thread-1`, before screenshotting it.
- `focused` in `thread get`/`thread list` is `false` in every headless run: it means the operator is looking, which needs the window to have the system's focus. Read the shown Thread with `fv find view-thread-<id>`.
- A `Claude CLI … is available` toast may cover the top-right of the Pane for a few seconds after launch.
- Composer-started Threads run Opus (known model bug). Prefer `thread start --args=--model --args=haiku` and only prompt from the keyboard.
- `--wait` can fail `agent_prompt_stalled` if the agent never starts working; read the transcript before retrying.
