---
status: accepted
date: 2026-11-10
---

# The nav is the Inbox: one list of Thread rows

The nav had carried a Projects tree, an Attention list over it (ADR 0015)
and an Inbox view shown in the tree's place behind the bell or ⌘I.
Comparing it with T3 Code's default sidebar, the operator chose T3's: one
flat list, no inbox mode to switch into, "just clean". The Inbox is the
nav's normal and only view. Its rows are the look prototype's
(`docs/design/look/`).

## Decision

- **One list of one-line rows.** Each open Thread awaiting the operator
  is a row, the prototype's `.nrow`: its status mark, its title, its
  Project's two-letter tag and its age. Under the pointer, Snooze and Park
  take the age's place. Pending Decisions come first, oldest request
  first, as the Inbox orders them.
- **What the row does not carry.** A Thread's pins, branch, worktree,
  machine, model and pull request are on the row's hover card and the
  Thread's details card. The row has no PR badge to press: the Thread
  menu's `Open PR in browser` and the Panel's pull request Surface open
  it.
- **Shelves at the foot.** Working, Snoozed and Parked (Ferrite's word for
  T3's "Settled") fold to a head and count, anchored at the bottom of the
  column above the foot, folded by default, each fold remembered. Snoozed
  and parked rows are the same row without the mark.
- **No Projects tree and no Attention list.** No Project headings, no
  `Show more`, no separate Inbox view or bell door; ⌘I focuses the nav. A
  Project is reached through the search row's filter (filter by Project)
  and its new-project button.

This supersedes ADR 0015's Attention list. The four Attention states,
their order and their roll-up stay; they sort one list. The measured row
and shelf spec is `docs/design/look/measured.md`.

Superseded: T3's two-line thread card (the Project's badge and name, the
status in words with a live time, the title, the branch, pull request and
Provider) and its spec, `docs/design/t3-reference/sidebar.md`. The
prototype's one-line row replaces it.
