---
status: accepted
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
one-letter key (unavailable ones dimmed, with the reason), and maximize.
An empty Panel shows the same list as "Open a surface". Each Thread's
tabs, its active tab, maximized and width persist across restarts; an
agent may reveal a Surface but not take the Panel from a tab the operator
just chose. There are no per-surface tab strips, expand or close buttons,
and no dock columns.

The window is the look prototype's (`docs/design/look/`): the sidebar on
the bare ground and one content card holding the Pane and the Panel. The
Panel's toggle and the details card's end the Pane's own head, against
the Panel while it shows and at the card's edge once it is hidden.

The Review slot and a Thread beside another stay where they are: they
are the board's layout, not side surfaces.

## A Subagent opens in the Pane

A Subagent has one view, its full chat in the Pane. Every way to a
Subagent (its step row, the `Background work` dialog's `Open subagent`,
an agent card's `Open` on the Background Surface, the details card's
Lineage rows) switches the Pane's Subject. There is no agent Surface: a
`panel.json` that names a tab of a kind this build does not have drops
that tab and keeps every other.

The head names a Subagent as crumbs only: the Project, the Thread's title
(pressed, back to the Thread's own chat) and the agent's name, with no
strip under it. The back arrow (⌘[) and Escape on a finished Subagent go
back, the details card's Lineage names each agent and its state, and
Background work's `Stop` (or Escape on a running Subagent) stops it.
Opening a Subagent whose saved history failed to load asks again.

Superseded: a compact agent Surface in the Panel beside the full chat,
and a strip over the Subagent's chat (back, `Main ›` crumbs, the agent's
mark, name and state word, its transcript's coverage, `Stop`, `Retry`).
The Pane's Subject and the head's crumbs replace them. The title bar's
Panel toggle and the window-edge toggles over both heads are replaced by
the toggles at the end of the Pane's head.
