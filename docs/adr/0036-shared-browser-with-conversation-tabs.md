---
status: accepted
date: 2026-11-08
---

# Share browser infrastructure while conversations own tabs

Ferrite will manage an on-demand browser service shared across conversations on Windows and macOS. Each conversation owns its tabs; the right-hand preview displays those exact live pages, and agent control pauses while the operator interacts. This avoids requiring a separate complete browser instance for every agent while keeping agents from navigating each other's pages.

Conversations share website login state while retaining separate tabs. Signing out or changing a site's shared session can therefore affect other conversations. Remember logins and tab URLs across restarts, loading restored pages only when needed. Inactive pages may unload to save memory, protecting tabs agents are using and unfinished forms; reloaded pages may lose temporary state.

The user approved investigating extension and optimization of the existing CEF engine, revising the earlier Chromium exclusion for this investigation. Final adoption depends on resource measurements and proper isolation for external browsing on both platforms. This does not mean one renderer process for arbitrary sites, and does not supersede ADR 0013's sealed-visual policy. Suspension, control handoff, and headless behavior remain unresolved.

## Amendment (2026-11-21): the window never waits on the Server for its pages

A window's Browser asks of the Server never wait on the window's thread
(ADR 0041, an ask never waits on the window's thread). These are its
attach, its actions, its pages' reports, the operator's input, a
reclaim and its outcome, and an annotation's protection, capture and
image. Each returns an `Ask` that the pump answers, with the reply or
with the link gone. The ones with no deadline of their own are also
answered "did not answer in time" after `REPLY_WAIT`. A capture's
upload and its image keep the deadlines they had, and a control's
dispatch grant waits as it did. Settling the operator's input and releasing a lease are
tells.

- **The tabs a window shows are the Server's `Browser` messages, never a
  reply's state.** The Server publishes each state to the owning window
  before the reply that carries it. A reply says whether the ask went and
  what it grants: a lease, an input's revision, a reservation.
- **The operator's input reaches the page only once the Server has
  authorized it**, one input at a time per page. Agent control pauses
  from the first input event, before the Server answers, as it did. An
  input whose page moved on while it was asked is dropped and settled.
- **A reclaim is two asks.** The Server reserves the page, the window
  unloads it if the document is still the one reserved, and the window
  says whether it did. Neither is asked again while one for that tab is
  on its way.
- **An annotation begins in two asks too** (input, then protection).
  Its editor starts once the lease is granted. Closing or cancelling it
  meanwhile gives the page back when the answer comes, and an action
  pressed meanwhile then runs.
- **A Server that does not answer leaves the window drawing.** The
  Browser's notice says why once the ask's time is up, or that the
  Browser disconnected.

## Amendment (2026-12-22): the operator's keys on a page

- **Three owners, by who has the keyboard.** On the page, the page gets
  all typing, its editing and formatting chords (⌘C ⌘V ⌘X ⌘A ⌘Z ⌘B ⌘I ⌘U
  ⌘↵), Tab, Escape and the scrolling keys. On the page, its address or its
  find bar, the Browser has ⌘[ ⌘] ⌘R ⌘L ⌘T ⌘W ⌘F ⌘G ⌘= ⌘- ⌘0 and the
  developer tools' key (`keymap::BROWSER_SURFACE`), with F5 and, on
  Windows, Alt and the arrows. Ferrite keeps the rest: the palette, the
  Panel's and the Threads' keys.
- **F6 is the way out**, as from every other Surface. A page can take any
  other key for itself, Escape and Tab first. The address hands the
  keyboard to its page on Enter, and on Escape once it has nothing to undo.
- **The keyboard stays in the Browser until the operator takes it out.**
  When what has it goes (a button, the find bar, the page shown for
  another), it goes on to the page shown, or to the address where there is
  none, by one rule (`cockpit/browser/keyboard.rs`). While the Server has
  still to answer what page that is, it waits in the Browser and types
  nowhere. A page's dialog and an annotation's review take it by
  themselves and leave it where they found it.
- **Every one of these is operator input to the agent.** Back, Forward and
  Reload are the Server's actions on the document shown. Find, zoom and
  opening the developer tools are inputs, so the agent pauses for them and
  must read the page again. What is changed inside the developer tools is
  not seen as input.
- **The Browser's fields keep the window's keys too.** From its address, its
  find bar and an empty tab, ⌘⏎, ⌘B, ⌘I and ⌘U do nothing and ⇥ ⇧⇥ walk the
  Browser's own controls to its page (`keymap::BROWSER_BODY`): the window's
  would send a draft or change a mode the operator is not looking at.
- **⌘W ends at the Browser.** It closes the page, then the new tab being
  entered, then the Surface, and never the Thread behind it.
- **The developer tools are a window of Chromium's own.** They are a web
  page with their own size and keys, and close with the page. A page they
  are open on is not reclaimed.
- **Recent pages stay on this computer.** The window keeps the last 50
  addresses and titles in `recent-pages.json` beside `settings.json`,
  without sign-ins or fragments. No Server and no setup sync reads it, and
  the agent's pages are among them, since the tabs are shared.
