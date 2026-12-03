---
status: accepted
date: 2026-10-21
---

# Sans chrome, one ground, and colour only for state

The look prototype (`docs/design/look/prototype.html`, measured in
`docs/design/look/measured.md`) is Ferrite's visual source of truth, on
the operator's decision of 2026-12-03. This ADR holds the rules it sets
for the window as a whole.

## Context

The terminal-native chrome (ADR 0014) made every surface one monospace
grid, square and flat, with steel blue as the operator's colour. The
transcript read well under those rules. Everything around it read dated
and dense, and in the operator's words it "lacks polish":
- the sidebar's tree of one-line rows;
- the centred tab strip with `0/0`;
- the bar that carried mode, model, `ctx`, usage and clock;
- outlined keycaps and boxed bands.

Four reference apps the operator chose (Paseo, Termio, Orca, MonoCat)
share one pattern: chrome in a proportional face with mono kept for
code, a Composer box that holds the mode, model and effort controls, and
quiet chrome around the work.

## Decision

- **Two faces.** Inter sets the chrome and the transcript's prose (the
  prototype's `.tx`): nav, heads, tabs, buttons, menus, the palette, the
  Composer and the Panel. Ferrite bundles static instances cut from the
  official Inter 4.1 variable font at its text optical size (Book 450,
  its italic, Medium 500, SemiBold 600), with the OFL beside them; gpui
  sets no variation axis. Body text is 450. Geist Mono sets code, diffs
  and numbers inside chrome; the mono cell is a unit only inside code.
  Chrome metrics are pixels on the space scale, not cells.
- **One flat ground.** The nav, the heads, the Pane and the Panel all sit
  on `GROUND` #171717. The nav stands on the bare ground; the Pane's
  column and the Panel share one content card, `WINDOW_PAD` in from the
  window's other edges, radius `R_PANE`, a `LINE` ring outside it. A Pane
  fills its board flush, square and unringed. Separation is a hairline or
  a fill step, and there are no drop shadows except on floats.
- **Three radii.** Controls take 6, cards and floats 8, panes and sheets
  12. The small radii (5, 4, 3, 2) are for chips, caps and marks only.
- **No accent hue.** `ACCENT` is near-white ink, not a hue. The prompt
  `❯`, caret, focus and a selected choice use it, and selection is a
  lighter fill. Hue is for state: the marks of ADR 0015 (green done,
  amber a waiting Decision, red failed; working is the grey ring), the
  diffstat's `+` and `−`, and provider colours on logos. Inline code is
  a chip, not a hue.
- **One token set.** `crates/ferrite-ui/src/theme.rs` opens with one base
  block whose names follow the prototype's custom properties. It is the
  only place a literal colour, size, radius or duration is written; every
  other token is one of these or arithmetic over them. The prototype's
  README motion rows are base timings.
- **Dark only.** There is no light palette and no light branch anywhere.
- **The Composer holds the session controls.** The permission mode,
  model and effort are chips in the Composer's toolbar, with a Draft's
  setup chips beside them. Chip labels are sentence case.
- **A Pane has one drawing.** A Pane always draws its transcript and its
  Composer, however narrow the board gets.
- **The Panel follows the focused Thread** ([ADR 0039](0039-the-panel-is-one-tabbed-surface-host.md)).
  It shows exactly when the operator has it on (`panel_shown`, persisted,
  off at first as Claude's is) and there is a Thread; it does not show on
  a Draft or the empty board. No window width shows or hides it: the
  operator decides when they have lost too much room, and the board
  narrows. One toggle, the
  sidebar toggle's twin, ends the Pane's head; `Toggle Panel` sits in the
  View menu and `Toggle panel` in the palette. The Review (ADR 0021)
  still takes the reader slot, and the Panel's `Review changes` opens it
  there.
- **Solo's head** is the Thread's crumbs and its tools. There is no
  branch chip and no PR button: the branch, its diffstat and the pull
  request live in the Panel.
- **An agent's status.** An agent's transcript row carries no status dot:
  its mark says how it stands (ADR 0002). In Lineage it draws T3 Code's
  dot: blue while it runs or waits, green done, red failed, muted stopped.

## Considered options

- **Keep mono everywhere and only round the corners.** This was tried on
  the canvas, and the operator rejected it as "tiny UI edits". The dated
  feel comes mostly from mono chrome.
- **A chat-style app (bubbles).** This was tried first, and the operator
  rejected it: it lost the terminal vibe that is Ferrite's identity.
- **An Agents tab in the right panel.** It duplicated the way to a
  Subagent the transcript already gives (ADR 0002).
- **A `Create PR` button in the Solo head.** The operator declined it:
  pull requests are opened on GitHub. Ferrite shows them, in the Panel.

## Consequences

- `theme.rs`'s module doc states these rules, and `measured.md` is the
  build reference.
- Steel blue `ACCENT`, `CYAN` as an ink, `MODE_INK` and `FINISHED` as a
  row colour are gone.
- The Composer's caret is a bar, since a mono cell no longer sizes it.
- `GRID_GAP` is 8px; a seam's grab band sits in the gutter, and the
  Layout's split tree is unchanged.
- Supersedes the terminal-native rules 1, 2, 6 and 7 that `theme.rs`
  held, and ADR 0014's bar, `⌘K` and popovers. ADR 0003 and 0007's
  proportional prose stands.

Superseded: Geist as the chrome face, the lighter `FRAME` with a darker
`CARD` Pane (radius 10, a white ring) and radii 4–12 by role; the one
ground and the content card above replace them. The two-line nav rows,
the nav's views (`Search`, `Needs you`, `Parked`, `Tasks`) and the tree
with guides; the nav is one list of rows (ADR 0040). The subagent strip;
a Subagent opens from its step row (ADR 0002). The bottom bar and its
view tabs, `N need you`, usage and clock; usage and free disk sit in the
nav's foot (CONTEXT.md). Groups, their heads, gutter, compact Composer
and rows, and the wall tile; the window shows one Thread at a time (ADR
0025). The folded nav's rail; the nav folds away behind its edge tab.
The mono transcript on its cell grid; its prose is Inter, as the
prototype sets it. The `docs/design/ui-refresh/` canvas as the build
reference; `measured.md` replaces it.
