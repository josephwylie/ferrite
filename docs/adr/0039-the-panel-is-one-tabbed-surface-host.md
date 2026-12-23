---
status: accepted
date: 2026-11-10
amended: 2026-12-22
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
tabs, its active tab and maximized persist across restarts; an agent may
reveal a Surface but not take the Panel from a tab the operator just
chose. The Panel never opens by itself: the operator opens it, or presses
something that shows in it. There are no per-surface expand or close
buttons, and no dock columns.

The window is the look prototype's (`docs/design/look/`): the sidebar on
the bare ground and one content card holding the Pane and the Panel. The
Panel's toggle and the details card's end the Pane's own head, against
the Panel while it shows and at the card's edge once it is hidden.

The Review slot and a Thread beside another stay where they are: they
are the board's layout, not side surfaces.

## The Panel shows its controls (2026-12-22)

The prototype's Panel hid what it could do: a tab was a bare title,
maximize came up only under the pointer, and each tool's verbs were in a
right-click menu. The operator used it and overruled it. T3 Code's right
panel is the reference for what the Panel does; Ferrite's tokens and
controls decide how it looks.

- **One width.** Every Thread and every tab draws at one width: 540px
  (`SIDE_PANEL_DEFAULT_W`) until the operator drags the column's left
  edge, then as dragged, kept across restarts in `panel.json`. Never
  dragged, it gives way in a small window, down to 320 (`SIDE_PANEL_W`),
  before the board gets so narrow that the nav folds: a default nobody
  asked for costs nobody the nav. A dragged width is the operator's, and
  stays. A maximize is still a Thread's own.
- **A tab is an icon, a title and a close button.** The shown tab always
  shows its ×; another tab's comes up over its icon under the pointer. A
  middle click and the tab's menu close it too. Tabs give up title width
  before the row scrolls, and the shown one never gives up any. Once a cut
  title would say nothing, every tab but the shown one is its icon alone,
  named by its tooltip, with no ×. A double click closes at most one tab:
  the tabs move under the pointer, and a shell must not go with them. A
  row that scrolls rests on a whole tab. The `+` and maximize stand
  outside what scrolls.
- **Maximize is always visible.**
- **A Surface's own controls are one row under the tabs.** `SurfaceHead`
  (`ferrite_ui::surface_head`) is that row for every Surface that has
  controls: what it shows at the left, its buttons at the right. A verb
  the operator uses often is a button there; a menu may repeat it, but is
  never its only place.

What each Surface puts there and shows under it:

- **Overview** leads with what needs the operator: changes, the pull
  request, local servers, and background work with Stop. MCP servers are
  one line. What the details card shows is not repeated.
  A local server is a listening socket of something the Thread's agent
  started, read on the Thread's machine while the Overview shows
  (`Op::LocalServers`). It opens in the Browser, which runs on this
  computer, so one on another machine is named and not opened.
- **Changes** is one diff view, shared with the Review: line numbers,
  syntax colour, three lines of context that expand, unified or split,
  and comments on lines sent to the agent. Its scopes add the last turn
  and the branch's commits. Refresh, wrap and collapse are buttons.
- **Files** is the tree, its width draggable and its filter always shown,
  beside the open file, whose name, wrap and copy are in the row. A
  selection can go to the agent. PDF and CSV files are drawn.
- **Browser** has Back, Forward and Reload in its address row. While it
  has the keyboard, a browser's keys are the page's or the Browser's and
  never Ferrite's. With no page it lists recent ones and local servers.
  Find, zoom and DevTools are its (ADR 0036, amendment of 2026-12-22).
- **Terminal** has find, split and new in its row, and its tab carries
  the shell's own title. A tab splits right or down to four shells at
  most, and the one last pressed gives the title. The wheel, in a program
  that fills the screen, is that program's; with Shift it is the
  scrollback's. On Windows, Ctrl with a letter is the shell's, so the
  Terminal's own keys take Shift (`Ctrl+Shift+F` finds), but for Copy
  with a selection, Paste and the Terminal toggle. Closing a shell that
  runs something asks first, and leaving Ferrite asks for this machine's
  shells. What a shell on another machine runs is not known here, so
  closing one that has been typed in always asks.
- **Pull request** acts through `gh` itself, not through the agent, with
  the merge method chosen and the forge's own error shown.
- **Side chat** has the Pane's Composer, shows what the agent asks, and
  has Stop. Closing its tab keeps the chat: the `+` menu's Side chat and
  Reopen bring it back, and Delete, in its row, ends it. A restart keeps
  it too: `panel.json` names each side chat's fork and where in the fork
  it begins, on its Thread's Panel. `Ask in side chat`, beside Cite, puts
  the selected passage in its Composer. It starts in its Thread's
  permission mode. Its fork has no Panel: a link or a file pressed in it
  opens on its Thread's.

Parking a Thread keeps all the window holds for it: its tabs, side
chats, Files, diffs, browser, shells and pull request reads. Only a
deletion takes them, as its Server says it: a Thread is gone once its
Server names it neither open nor parked.

A row names a file, never its full path, as everywhere in Ferrite
(`docs/design/look/README.md`).

## A Subagent opens in the Pane

A Subagent has one view, its full chat in the Pane. Every way to a
Subagent (its step row, its branch under the background-work line, its
row on the Background Surface, the details card's Lineage rows)
switches the Pane's Subject. There is no agent Surface: a `panel.json`
that names a tab of a kind this build does not have drops that tab and
keeps every other.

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
the toggles at the end of the Pane's head. The File and Files tabs'
reading floors, the tool head rows, the Changes filter, the Overview's
per-file blocks, its stacked context bar with its legend and lists, and
Connectors' fold are replaced by the prototype's Panel above.

Superseded on 2026-12-22, by the operator over the prototype: a width per
Thread, a tab that is its title alone, maximize clear at rest, and no
tool head rows (Changes' verbs in its scope picker's menu, the
Terminal's settings and Files' menu on a right-click alone, the Browser's
Back, Forward and Reload in the page's menu). The Overview's Environment,
Context and Connectors groups go with them.

A `panel.json` from before holds a width for each Thread. The widest
becomes the one width if it is over the new default: the operator dragged
each from a narrower default, so the widest is the most room they asked
for, and the default is more than any other.
