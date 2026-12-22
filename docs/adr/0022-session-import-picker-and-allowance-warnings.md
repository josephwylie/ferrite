---
status: accepted
date: 2026-10-15
---

# Session import is a palette scope; allowance warnings are crossings

From the Herdr benchmark:
search past Claude/Codex sessions and resume one, and warn when the
5-hour or weekly allowance runs low.

## Decision

1. **One picker, in the palette.** Importing a session opens the ⌘K
   palette scoped to sessions (`PaletteScope::Sessions`), reached from
   its `import a past session` command and from `/import` in any Pane —
   its slash-menu row, or typed out with the menu muted.
   One-letter status filters (`b`, `w`, `i`, `d`, `a`) do not apply in
   this scope: a session has no state, so every line is a search. The Composer's
   popover picker it replaces listed eight files and could not be
   searched; the palette already has a query line, fuzzy matching over a
   row's name and context, sections, a veil and its keys. A row is the
   session's title (or first prompt, cut as a Title is) with its project,
   provider and age as context, so the one query searches all of them.
2. **Listed lazily, off the UI thread.** The palette opens at once and
   fills when the Pane's machine's Server answers `list_sessions`, from
   its own disk (ADR 0049); a picker closed or reopened meanwhile drops
   the late answer. Claude's
   store is read newest-first by mtime and stops at the cap (200), so a
   long history costs a stat per file rather than a read of each.
3. **Where an import lands.** Enter adopts through the core's
   `adopt_into` — `import.rs`, then a revive that resumes the file's own
   session. It takes the place of a blank Pane the picker was opened for
   (a draft with nothing typed or holding only `/import`, or a Thread
   that still offers import) and otherwise opens alongside, focused,
   giving way from an empty board shown on purpose. A refusal speaks in
   that Pane, or as a toast when there is none.
4. **A warning is a crossing, not a level.** When a provider reports
   its windows, the reading is compared with the one remembered before
   it (`providers/limits.rs`); a window that rises past one of
   `Settings::allowance_warnings` (default 80 and 95 percent; empty is
   off) toasts once, naming the window and the highest threshold passed. Each window,
   a model's own week among them (ADR 0055), is
   remembered on its own (cache schema 2), so a report naming one window
   (Claude's older flat event, a plan with one window) keeps the other
   rather than forgetting it and warning again. Because the remembered
   reading survives launches, a relaunch over a high window does not
   warn again; a window that rolled over counts from nothing. A
   repeat of a reading keeps its first sighting's time, in memory and
   on disk alike, so a window expires a span after it was first seen at
   that use, and the same use reported after that is a new window that
   may warn again. The
   thresholds are configured in `settings.json` only; there is no
   Settings control for them.
   The warning is a toast, not a Notice: it belongs to the account, not
   to a Thread.
