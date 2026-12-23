---
status: accepted
date: 2026-10-15
---

# Four-state status: blocked, done, working, idle

Every list that ranks Threads (the nav and the palette) reads one of four
states, Herdr's model in priority order: **blocked** (a Decision waits),
**done** (a turn finished that the operator has not seen), **working**
(Main works, or only its Subagents or background work do), **idle**. Herdr
infers these from the screen; Ferrite computes them from what it already
knows exactly: the transcript's status, Activity's pending Decisions and
working descendants, the transcript's background tasks, and the unread
Notices of `ferrite_core::notifications`. `cockpit::Attention` names the
four; `ferrite_pane::status::ThreadState` is what every surface draws
(waiting, done, working, failed, at rest, parked), faces within them:
failed and parked are idle. Its `Ord` agrees with `Attention`, so a
Project's roll-up is the `max` of its Threads.

**Seen** means on screen while the window has focus. The Cockpit follows
the window's activation (`Cockpit::set_window_active`, read when the first
frame has a window and then fed by an activation observer, so a window that
opens unfocused sees nothing) and acknowledges the Pane on screen on every
pump, at its focus doors, and the moment the window comes back. A finish on
screen while the window is away stays done until the operator returns. The
Pane head says `done` only while the finish is unseen, and says nothing
once it is seen, as the nav row then shows its age.

**Failed is a secondary state.** A failed turn or a closed Session keeps
its red mark and `failed` word on its own row, but ranks as idle: it does
not roll up into its Project, and it answers the `i` filter, not `b`.
Ranking it blocked would have pinned a dead Session to the top until the
operator parked it, though nothing on it waits for an answer; blocked is
reserved for a Decision.

**Background work is working.** A Thread works while its turn or any
background work (a shell, a monitor, a background Subagent) runs; when it
is truly done it goes to the top of the list, and nothing else moves a
row. Every reading of it reads one fact, `ActivityView::background_work`:

- The Notice waits for background tasks, as it waits for Subagents, so a
  turn that ends with a shell running is not a finish.
- Work behind Main outranks an unseen finish: working is working, whatever
  finished before it.
- A window that starts watching a Thread is told what runs now
  (`ActivityView::now`): the running turn, its background tasks, each
  live Subagent's status, and how long each one's turn and open calls have
  run. A replay reads nothing as running, so without it a window opened
  mid-shell would read the Thread as at rest and the shell as cut off.

**Faces.** A row draws the look prototype's mark (ADR 0052; `ThreadState::mark`,
drawn by `ferrite_ui::status_mark`): the grey working ring (`WORK`, turning
once a `MOTION_SPIN_MS`, still under reduced motion) for working, failing
and background work; the green dot (`OK`) for done; the amber dot (`WARN`,
`.d-approval`, `.d-input`) for a Decision waiting on an approval or a
question; nothing for idle and parked. Failed keeps its red dot (`DANGER`).
The amber dot is a mark, not a state: there is no needs-you state or shelf
in the list, the needs-you toast and the Decision card tell it, and ⌘D
walks them.

**The Inbox.** The nav is one list ([ADR 0040](0040-the-nav-is-the-inbox.md)),
and which part of it holds a Thread is a view classification, not a fifth
Attention state or a persisted disposition. Parked Threads are out of the
list. A pending Decision belongs to the Inbox even while execution
continues; otherwise Main, descendant, background and queued work belong
to Working; the remaining open Threads belong to the Inbox. Pending
Decisions lead, oldest request first; the rest order by arrival
(`nav::Arrivals`): when the Thread came into its section, the latest
first, and a Thread listed since before the window watched arrived at its
last activity. Pinning cannot hide membership.

Seen acknowledges Notices and clears unread styling, but reading or
dismissing a Notice, or moving focus, does not finish handling a Thread: a
watched completion stays in the Inbox after focus leaves. The operator
sends a follow-up to return it to Working, or parks it to finish handling
it. ⌘W parks the selected Thread; Backspace dismisses only its Notice. The
Inbox heading counts its Threads, excluding Working and Parked, so an empty
Inbox can stand beside Working Threads. Idle Session eviction
([ADR 0032](0032-sessions-follow-attention.md)) leaves the Thread open and in
the Inbox. Digests and the Server's open and parked listings rebuild the
list across restarts, reconnects and other clients' Park; notification
delivery and acknowledgment (ADRs 0005 and 0017) stay event based, so a
retained Thread never rings again.

**Snooze** is optional Thread metadata saved through the Store's Facts and
the shared ThreadState contract. It changes neither openness, Attention
nor Session lifetime. Park clears it; a new Decision or failed run, an
operator send (a queued follow-up too), or its deadline wakes the Thread.
An existing Decision can be deferred; an ordinary completion and a Notice's
acknowledgment leave the reminder in place. Waking on a timer creates no
Notice and never starts an agent. The menu follows
[T3's presets](https://github.com/pingdotgg/t3code/blob/main/packages/contracts/src/settings.ts#L124-L130):
1 hour, 3 hours, today at 18:00, tomorrow at 09:00 and next Monday at
09:00, plus Custom for a local date and time or a duration. Choices sort
soonest first; today's disappears after its time. Weekdays mean the next
occurrence after today. Custom rejects past or ambiguous local times.

**What it replaced.** The Needs-you strip duplicated rows that the amber
mark and the list's order already carry, so it is gone; ⌘D walks
`Cockpit::needs_you`, oldest request first. A waiting Thread's reason is
`approval`, `plan` or `question`. `plan` is Claude's alone: it is read off
the `ExitPlanMode` tool, and Codex has no plan approval to wait on, so a
Codex request reads `approval` or `question`.

**Palette filters.** A line of one letter is a filter, not a search: `b`
`w` `i` `d` keep one state's rows (a Project by its roll-up), `a` all of
them, and the state's name shows at the input's right. The next letter
turns the line into a search, so no key is lost to a filter: `d` alone
keeps the done rows, `debug` finds the idle Thread named so. Binding the
letters as actions on the empty line was tried and dropped: the first
letter of every search starting with one of them became a sticky filter
that hid the row being searched for. Commands have no state and stay under
a filter.

Herdr's own "idle ○" and its yellow working dot were considered and
declined; its screen detection was never an option.

Superseded: the Attention list over the Projects tree, the Needs-you view,
the bell's list and the Inbox as a mode of the tree, with the tree's
headings, its attention sort and its hold under the pointer; the nav is
one list of rows (ADR 0040). The older faces (a teal `✓` and then a
`check-circle` for done, a muted dot and then a `terminal` icon for idle
and parked, a green ring for background work); the prototype's marks
above replace them. The folded nav's rail of marks and ⌘ digits; the nav
folds away behind its edge tab, and ⌘1…⌘9 go to a Thread by its place in
the list. The wall tile, the bottom bar's tabs and Groups, which are gone
(ADR 0033, CONTEXT.md).
