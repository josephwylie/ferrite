---
status: accepted, amended 2026-12-03 (the tools move into the head; the prototype's Panel)
date: 2026-11-10
---

# The Panel is one tabbed host for every side surface

The Panel was built after Claude's: one scroll of sections with no tabs,
which a preview, a side chat, the tools' dock (Files, Changes, Terminal),
the browser, an agent's drill-in and background tasks each took over or
sat beside in their own way. That grew to about twelve side-surface
ideas, four tab strips, six expand buttons, about nine close buttons and
five width rules, with a priority order deciding which body wins. The
operator compared it with T3 Code's right panel, "one thing with tabs",
and chose T3's. The measured spec is
`docs/design/t3-reference/panel-composer.md`.

## Decision

The Panel holds **Surfaces as tabs**, one list per Thread: an Overview
(environment, context, connectors), Changes, Files, a File (a preview),
a Browser tab, a Terminal, a side chat, background work, a pull
request. A Surface's identity is its kind plus what it shows, so
opening something already open activates its tab rather than adding one.
Every way in (a file link, a changed file, ⇧⌘D, a side chat) goes
through that one door.

One head row: the tabs, a **+** menu listing every Surface with a
one-letter key (unavailable ones dimmed, with the reason), and maximize,
clear at rest as the look prototype draws the row (it comes up under the
pointer or the keyboard, stands while maximized, and every tab's menu
offers it). An empty Panel shows the same list as "Open a surface". Each Thread's
tabs, its active tab, maximized and width persist across restarts; an
agent may reveal a Surface but not take the Panel from a tab the operator
just chose. The title bar keeps only the Panel toggle; the per-surface
tab strips, expand and close buttons and the dock's columns go.

The Review slot and a Thread beside another stay where they are: they
are the board's layout, not side surfaces.

## Amendment (2026-11-21): a Subagent opens in the Pane, not the Panel

The agent Surface is gone. A Subagent had two views, its full chat in the
Pane (the Pane switching its Subject to it) and a compact one held in the
Panel, and the operator wants only the full chat. Every way to a Subagent
(its `Ran agent` row, the `Background work` dialog's `Open subagent`, an
agent card's `Open` on the Background Surface, the details card's Lineage
rows) now switches the Pane's Subject. A
`panel.json` written before this still loads: a tab of a kind this build
no longer has is dropped, and every other tab is kept.

The Subagent's chat has no head over it either. The strip that stood
there (back, `Main ›` crumbs, the agent's mark, name and state word,
what its transcript covers, `Stop`) said again what lives elsewhere: the
title bar's back arrow (⌘[) and Escape on a finished Subagent go back,
the details card's Lineage names each agent and its state, and Background
work's `Stop` (or Escape on a running Subagent) stops it. Its
`Retry` for a saved history that failed to load went with it; opening the
Subagent again asks again.

## Amendment (2026-12-03): the tools move into the head

The window is now the look prototype's (`docs/design/look/`): the
sidebar on the bare ground and one content card holding the Pane and the
Panel. The details card's toggle and the Panel's no longer stand at the
window's edge over both heads: they end the Pane's own head, against the
Panel while it shows and at the card's edge once it is hidden. The head
names a Subagent again, as crumbs only: the Project, the Thread's title
(pressed, back to the Thread's own chat) and the agent's name, with no
strip under it; the back arrow and Escape still go back.

## Amendment (2026-12-03): the prototype's Panel

The Panel is the look prototype's (`docs/design/look/prototype.html`).

- **One width per Thread.** Every tab draws at it: `SIDE_PANEL_W` until
  the operator drags the column's left edge, then as dragged. The File
  and Files tabs no longer widen the Panel to a reading floor of their
  own; a maximize still takes the board.
- **A tab is its title.** No icon, no × and no pending dot. A middle
  click or its right-click menu's Close closes it.
- **No tool head rows.** The Changes view's verbs join its scope picker's
  menu, a file's stage, reviewed and open doors show under the pointer,
  and its files are no longer filtered by name. The Terminal's settings
  join its right-click menu. The side chat's Bring back and Delete stand
  in a foot over its Composer. Files is its tree at the left beside the
  one file shown: its tabs show only once two files are open, Go to file
  (⌘P) shows the tree's filter, and its menu (Refresh, Collapse all, the
  settings) opens on a right-click in the tree. The Browser is its
  address and Annotate over the page; Back, Forward, Reload, New tab,
  Close tab and Open in system browser are the page's right-click menu,
  and ⏎ in the address is Go.
- **The Overview says less.** Changes is one line, `+N −M` over the first
  names, opening the Changes tab, then Review changes and Create PR; the
  per-file blocks and their hunks are the Changes tab's alone. Context is
  its reading and a meter; the stacked bar, its legend and lists and the
  turn's token accounting are no longer drawn.
