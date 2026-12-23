# Background work

While a Thread has work running in the background, the last line of its transcript says so
(`Waiting on 1 subagent and 1 command`). `Details` lists the work under the line as a tree
and turns to `Hide`; `Stop` ends it.

## Sub-features

- `background-line` the line shows while work runs and goes when it ends.
- `background-tree` Details lists each piece of work in place; Hide shuts the list.
- `background-agent` an agent's branch opens its chat, and the list is still open on return.
- `background-stands` an open list stands through Main's turns, and a restarted window
  reads the work as running since its launch.
- `background-stop` Stop ends the work the line lists.
- `background-ended` the Panel's Background tab says how each piece of work ended.

## How to get to it (user POV)

- "Details", "Hide" and "Stop" on the line under a transcript.
- The Panel's `+` menu, "Background", for the tab; a finished row opens on its output.

## Driving it with fv

Preconditions:

- `fv launch --operator-home`; `fv doctor` all `ok`. One haiku Thread started with
  `--focus` and `--args=--permission-mode --args=bypassPermissions`.

- **Line and list.** Prompt: "Use the Bash tool with run_in_background set to true to run
  `for i in $(seq 1 200); do echo line $i; sleep 1; done`. Also start one general-purpose
  agent in the background that runs `sleep 120` with Bash. Then reply STARTED and stop."
  When the turn ends, `fv click --selector background-details`; `fv find background-tree`
  is drawn, and `fv text background-tree` lists the agent, then the command and its output.
  Shoot twice a few seconds apart: the output and the clocks move.
- **Agent.** Click the agent's branch (`background-tree-open-<call>`): the Pane shows its
  chat. `cmd-[` (`ctrl-[` on Windows) goes back; `background-tree` is still drawn.
- **Turns.** With the list open on two agents, send any prompt: the list stays open with
  both rows while the turn runs and after it. It goes with the last piece of work.
- **Window restart.** With a `sleep 600` and an agent running and the list open, end only the
  window's process and start `ferrite --headless` again on the run's Store. `thread focus`
  it and press Details: both clocks carry on, the command reads `No output yet`, and the
  Background tab has no Finished row.
- **Hide.** Click `background-details` again: `nothing drawn` for `background-tree`.
- **Stop.** Click `background-stop-all`: the line and its list go.
- **Failed.** Ask for `echo oops; sleep 20; exit 3` in the background. In the Background tab
  its Finished row reads `Failed`; open, it prints `oops` once and ends `[exited with code 3]`.
  A command that ends well says nothing of its code.
- **Cut off.** Start a background command again, then end the Session with
  `fv cli -- thread close <id>` and `thread revive <id>`. In the Background tab its Finished
  row reads `Cut off`, and its output ends `[cut off when the session ended]`.

## Gotchas

- When the last piece of work ends while the list is open, the list and its line go; the
  next line starts shut.
- Shut, the line leaves subagents out while Main's turn runs: their rows are in the
  transcript.
- A foreground `sleep` is refused by the agent's harness; ask for the background flag.
