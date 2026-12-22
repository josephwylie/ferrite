---
status: accepted
date: 2026-12-03
---

# The look prototype is the reference

## Context

Ferrite's look was set a piece at a time: the terminal-native chrome
(ADR 0014), sans chrome and the content card (ADR 0033), T3 Code as the
transcript's reference (ADR 0038), and the UI refresh's canvas. The
operator then had the whole app drawn as one prototype and approved it,
with the rules they set while it was made (`docs/design/look/README.md`).

## Decision

- `docs/design/look/prototype.html` is the source of truth for how
  Ferrite looks and moves: every screen, every popup and the transcript.
  `docs/design/look/measured.md` holds the values read from its computed
  styles, and `crates/ferrite-ui/src/theme.rs` holds its tokens. The
  screenshots in `docs/design/look/shots/` are a convenience and go stale.
- Where the prototype contradicts an ADR, the prototype wins and the ADR
  is updated. The operator may overrule the prototype after using what it
  drew; the ADR that records it then wins. The side Panel is one: ADR
  0039's 2026-12-22 amendment.
- Where the prototype is silent, the operator's rules in the README hold.
  A surface it does not draw is built from the same tokens and controls,
  as sleek as what is drawn.
- The look changes; the feature set does not. Where the prototype guessed
  at wording, the app's wording wins.
- Ferrite is dark only.

## Consequences

- An ADR that sets how something looks or moves states what the
  prototype draws.
- `scripts/look/` measures the prototype and screenshots the app in the
  same states, side by side; `scripts/check_look_census.py` counts the
  design values written outside the theme.

Superseded: T3 Code as the transcript's reference (ADR 0038) and the UI
refresh's canvas as the build reference (ADR 0033); the prototype is both.
