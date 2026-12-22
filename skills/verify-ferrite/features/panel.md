# Panel

The right column beside the conversation. It shows the focused Thread's Surfaces as
tabs: an icon, a title and a close button each, then `+`, then maximize. It is one
width for every Thread, and a Surface's own controls stand in one row under the tabs.

## Sub-features

- `panel-width` the Panel opens 540 wide. Dragging its left edge sets the width for
  every Thread, and a restart keeps it.
- `panel-tabs` four tabs stand in the strip at the default width. The shown tab stays
  in view with more, and `+` and maximize never scroll.
- `panel-tab-close` the shown tab has a × at its end. Another tab's icon becomes a ×
  under the pointer. A middle click and the tab's menu close it too.
- `panel-maximize` maximize is always drawn, and restores.
- `panel-head-row` Changes, Browser and Pull request show their controls in the row
  under the tabs.

## How to get to it (user POV)

- `cmd-alt-b`, or the Panel's button at the end of the Thread's head, opens and shuts it.
- `cmd-shift-f` opens Files, `cmd-shift-d` Changes, `cmd-j` a Terminal. `+` lists every
  Surface with its letter.

## Driving it with fv

Preconditions:

- Baseline run; `fv doctor` all `ok`. Commit `a.rs` to the repo, then change a line in
  it. One haiku Thread started with `--focus`. No prompt is needed.

- **Four tabs.** `fv key ctrl-alt-b ctrl-shift-f ctrl-shift-d ctrl-j`. `fv find panel`
  is 540 wide. `panel-tab-Overview`, `-Files`, `-Changes` and `-Terminal-1` all lie
  inside `panel-tabs`, and `fv find panel-tabs-left` answers `nothing drawn`.
- **Six tabs.** Add `fv click --selector panel-plus`, `fv key g`, then `+` and `b`. The
  chevrons come in and `panel-tab-Browser` still lies whole inside `panel-tabs`.
- **Close.** `fv click --selector panel-tab-close-1` closes the second tab.
- **Width.** `fv drag --from-selector panel-edge --to-x 800 --to-y 400`, start and focus
  a second Thread: `fv find panel` has the same width.
- **Row.** `fv find changes-toolbar`, `browser-toolbar` or `pr-header`.

## Gotchas

- On Windows the caption buttons take 122 of the head's width, so fewer titles fit.
- `panel-tab-close-<n>` counts tabs from 0.
