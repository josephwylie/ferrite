# The Ferrite look

`prototype.html` is the target look for Ferrite. It is one self-contained HTML file. Open it in a browser and use the bar along the top to move between screens. That bar belongs to the prototype, not to Ferrite.

`shots/` holds one reference screenshot per screen and popup, taken at 1440 by 900 at 2x. The prototype is the source of truth. The screenshots are a convenience and go stale if the prototype changes.

## Reaching a state by URL

| Parameter | Values |
| --- | --- |
| `screen` | `live` `thread` `steps` `attach` `agents` `agent` `rich` `ends` `menus` `details` `find` `approval` `question` `review` `draft` `launch` `board` `factory` `prs` `settings` `palette` `tokens` `map` |
| `panel` | `0` hides the side panel |
| `tab` | the side panel tab |
| `cm` | `slash` `at` `skill`, with `screen=menus` |
| `flair` | `off` stops the art |

Popups open by clicking their control: the `+` menu, the permissions menu, the usage ring, the model picker, the thread title, the `⋯` on an answer, the arrow beside Allow once, and Snooze or Park on a hovered sidebar row.

The `tokens` screen lists every colour, size, radius and row height. The `map` screen says where each feature lives.

## Rules the operator set

These were decided while the prototype was made. They hold wherever the prototype is silent.

- Sleek comes first. A surface that is not sleek gets redesigned, not shipped.
- Dark only. Flat grey ground, near-white text. Orange is rare: never on links, attachments or file names.
- Tight spacing. Sidebar rows are 28px and one line.
- One sidebar, organised exactly as Ferrite's is today.
- A thread is working, done or parked. There is no "needs you" state.
- The look changes. The feature set does not. Add no features.
- File names only, never full paths. An image the agent reads shows as a thumbnail. Every file the agent reads can be opened.
- Attachments are chips of one height.
- An image opens in a lightbox that grows from its thumbnail to the centre.
- Subagents are drawn as one-line step rows, with no badges and no cards.
- The transcript carries no plan card, no changed-files card, no art, no Rewind and no Fork. The next-step buttons have no box around them.
- The Cite and Scroll-to-end pills are squared, radius 6.
- Art is drawn in code glyphs. The launch screen, New thread and the empty board show one magnet, a single point dipole. Never two joined radials. On New thread and the empty board the rings sit tight to the composer.
- The sidebar, pickers and palette keep a faint still wash behind them, fainter behind text.
- The launch screen centres the wordmark over an Enter button, and Enter loads into the app.
- Controls are glass: a faint tint and a hairline. The Send arrow is the only solid control.
- No animation when a thread finishes.

## Motion

Read from the prototype's computed styles (`measured.md` has every transition). Where the prototype draws a surface at once, the timing here is the rule.

| What | Timing |
| --- | --- |
| Streamed text | 500ms `cubic-bezier(.165,.84,.44,1)`: each word sharpens from a 4px blur and rises 2px |
| Prompt bubble arriving | 450ms `cubic-bezier(.34,1.3,.64,1)`, scale from .92 at the right edge, 6px rise |
| Chevron | 200ms `cubic-bezier(.4,0,.2,1)` |
| Buttons | hover 150ms, press scales to .97 |
| Icon buttons, rows, tabs, Send | hover 120ms, press scales to .96 |
| Menus | 100ms in, 80ms out |
| Composer menus | 180ms `cubic-bezier(.165,.84,.44,1)` rise in |
| Popovers | 120ms in, 100ms out |
| Dialog | 200ms |
| Chips | 300ms `cubic-bezier(.2,.9,.3,1)` in, 160ms out |
| Lightbox | 260ms `cubic-bezier(.165,.84,.44,1)` |
| Launch | exits over 750ms, the app arrives at 720ms over 500ms |

## What the prototype leaves open

The operator settled these after approving the prototype.

- Everything drawn gets built, including the launch screen with its Enter button and the third crumb in the title when viewing a subagent.
- Where the prototype guessed at wording, the app's real wording wins. The permission mode names are the app's, not "Accept edits", "Plan" and "Bypass permissions".
- Subagent rows do not say whether the agent is Claude or Codex.
- The pinned prompt band and the minimap ticks are removed from the app.
- Narration, the prose an agent writes before more work in its turn, takes the answer's ink, not the prototype's `.t2`.
- Where the prototype contradicts an ADR, the prototype wins and the ADR is updated.
- The side panel is the exception. The operator used the prototype's and overruled it: its tabs, controls and what each tab holds are ADR 0039's. The prototype still sets its colours, sizes and type.
- Dark only. There is no light theme.

Not drawn. Each is built from the same tokens and controls, as sleek as what is drawn:

- The needs-you toast, the side panel tab menu and maximise, the sidebar hover card and multi-select, renaming a title in place, the Steer state, ghost-text prediction, the drop-files sheet, and the plan, form and browser-link request cards.
- Every rarely seen surface.

## Measuring and proving

`measured.md` holds every value read from the prototype's computed styles. `scripts/look/` holds the tools: one measures the prototype, one screenshots the app in the same states, one lays the two side by side, and `scripts/check_look_census.py` counts design values written outside the theme.
