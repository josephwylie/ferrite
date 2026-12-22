# Thread details

The Thread details card hangs over a Pane's top right: where the Thread works, its
branch, changes, relatives, and, once its menu shows them, its context window and its
machine's load.

## Sub-features

- `details-open` opens and shuts from the head's control and from the keyboard.
- `details-choose` its menu shows and hides each group.
- `details-load` Machine load draws the CPU, memory and disk of the Thread's machine.
- `load-warning` severe pressure that lasts raises one toast naming the heaviest agents.
- `load-cli` `ferrite machine load` prints the same reading.

## How to get to it (user POV)

- `cmd-shift-b`, or the list control in the Pane's head.
- "Choose what to show" at the card's foot, or a right click on the card.

## Driving it with fv

Preconditions:

- Baseline run; `fv doctor` all `ok`; one haiku Thread started with `--focus`.

- **Open.** `fv click --selector details-toggle`; `fv find details-card` is drawn.
- **Machine load is off by default.** `fv find details-load-cpu` answers `nothing drawn`.
- **Show it.** `fv click --selector details-choose`, then the "Machine load" row
  (`context-menu-row-5`, counted from 0). Within a second `fv text details-load-cpu`,
  `details-load-memory` and `details-load-disk` read the machine; again 5 s later and
  the CPU has moved. Compare with Task Manager's Performance page (Windows: the
  row reads "Virtual memory", Memory's "Committed", once that is the shorter), Activity
  Monitor or `free`.
- **Its colours.** The disk row is amber under 20 GB (or 15%) free and red under 5 GB
  (or 5%): on a machine that full, `fv shot`.
- **From a script.** `fv cli -- machine load`: the same numbers in bytes, `pressure`
  over all, and `heaviest` only while there is pressure. In a Windows Server's first
  minute `cpu` has no `tasks_per_core`.
- **It is of now.** Leave the run alone for a minute, keep four cores busy, and within a
  few seconds `fv cli -- machine load`: `percent` has them, not the minute's average.
- **CPU pressure is work that waits, not a busy CPU.** Have an agent run more busy threads
  than twice the cores for two minutes: the CPU row turns red and one toast says
  `CPU is overloaded`. On Windows `percent` may stay near half: a windowless agent's work is
  kept on the efficiency cores.
- **The warning.** On a machine under severe pressure, with a Thread's agent running and
  the window attached, wait 60 s: one toast (`C: is almost full`, `3.9 GB free`), and
  `server.log` in the run's `logs/` says it once. It does not come again while it lasts.

## Gotchas

- Without severe pressure there is no warning to see. Do not fill a disk to make one:
  the server's tests hold the rule.
- `escape` shuts the card along with its menu: click `details-toggle` again before
  reading the rows.
- A shut card fades out: `fv find details-card` still answers for a moment.
