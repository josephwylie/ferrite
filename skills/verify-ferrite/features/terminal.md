# Terminal

The operator's own shell in the Panel, in the Thread's folder. Its row has Find, Split
right, Split down, New and the more menu. Its tab says what the shell names itself.

## Sub-features

- `terminal-wheel` the wheel scrolls `less` and `vim`; at a prompt, or with Shift, it
  scrolls the scrollback.
- `terminal-find` Find searches all the scrollback, from the newest match up. The bar's
  buttons act on their own shell of a split, wherever the keyboard is.
- `terminal-split` a tab holds up to four shells, side by side or stacked.
- `terminal-title` the tab follows the title a shell or program sets, with no full path.
- `terminal-close` closing asks first while a program runs in the shell, and not at a
  prompt. Leaving Ferrite asks too.

## How to get to it (user POV)

- `cmd-j` shows the Thread's last Terminal or starts one. `terminal-new`, or `+` then
  `t`, starts another.
- Find is its button, `cmd-f` on macOS, `ctrl-shift-f` on Windows.
- `cmd-w` (`ctrl-shift-w` on Windows) closes the shell of a split, then the tab.

## Driving it with fv

Preconditions:

- Baseline run; `fv doctor` all `ok`. One Thread started with `--focus`. No prompt is
  needed. On Windows Git's `less` and `vim` are in `C:/Program Files/Git/usr/bin`.

- **Wheel.** `fv key ctrl-j`, `fv type` a `less` of a long file, `fv key enter`, then
  `fv scroll 5 --selector terminal`: the file moves. The same in `vim`.
- **Find.** Print 200 lines, `fv click --selector terminal-find`, `fv type` a word of the
  first: `find-count` counts it, and Enter goes a match up.
- **Split.** `fv click --selector terminal-split-right`: `terminal-shell-0` and
  `terminal-shell-1` stand side by side. `terminal-close-split` closes the shown one.
- **Title.** Start `vim`: the tab's text changes. Leave it: the title is the shell's.
- **Close.** With `vim` up, `fv click --selector panel-tab-close-<n>`: a question names
  vim. The headless window draws it as a white card with no selectors, so `fv shot` it
  and click `Cancel` or `Close` by `--x --y`.

## Gotchas

- The shell is the operator's own, with its profile: wait for the prompt in a shot.
- A headless question is the headless window's own card. A real window asks with the
  system's dialog.
