## Art

Hand-written from the prototype's `flair()` code (prototype.html, the block after `/* ---------- flair`). The table above lists where every instance sits and how big it is. All lengths are CSS px.

### What it is

A grid of monospace code glyphs painted on a 2D canvas. Each cell gets one glyph from a fixed string, and a scalar field `a` in 0..1 sets its alpha. Cells with `a < .05` are skipped. Nothing else is drawn: the shape is only in which cells are bright.

### Glyphs and grid

- Glyph string, 96 characters, read cyclically:
  `ferrite.thread.worktree.agent.async.await.diff.const.let.return.build.commit.branch.<>/{}[]=+:;@`
- Font: `500 {s}px "Geist Mono"`, `textBaseline = top`, glyph drawn at the cell's top-left. `s` is the canvas's `data-s`, default 10.
- Cell: width `cw = s * .66`, height `ch = s * 1.2`. Columns `ceil(W / cw)`, rows `max(1, floor(H / ch + .2))`. The field is sampled at the cell's top-left `(col * cw, row * ch)`, not its centre.
- The canvas backing store is `min(2, devicePixelRatio)` times the CSS size.
- Per row `y`: `off = floor(hash(y, 9) * 96)`, so each row starts at a different place in the string; glyph for column `x` is `STREAM[(x + off) % 96]`.
- Per row `y`: `hot = hash(y, 4) < .34`. About a third of rows may carry colour.
- `hash(x, y) = fract(sin(x * 127.1 + y * 311.7) * 43758.5453)`.
- `sm(a, b, x)` is smoothstep with `t = clamp((x - a) / (b - a), 0, 1)`, `t * t * (3 - 2t)`. Several calls pass `a > b`, which makes it a falling edge.

### Colour

- Three inks: tone 0 `--steel #c9c9c9`, tone 1 `--oxide #eb935c`, tone 2 `--link` (also `#eb935c` in the warm look the prototype shows). So the art is grey with rare orange.
- Tone per glyph: on a hot row with `a > .3`, characters 0 to 6 of the string (`ferrite`) take tone 1 and characters 64 to 76 (`build.commit.`) take tone 2. Every other glyph is tone 0. (`data-ink` would override this; no canvas sets it.)
- Alpha: `b = a ^ .75`; grey glyphs paint at `b`, orange ones at `min(1, b * 1.2)`. The canvas's own CSS opacity multiplies on top (see the instance table).

### Frame timing

- One `requestAnimationFrame` loop for all canvases, but a paint happens only when 70 ms have passed since the last one: about 14 fps.
- Animated canvases paint with `t = t0 + performance.now() / 1000` seconds (`t0` from the URL parameter `t`, default 0).
- Still canvases (`data-still`: every wash) paint once, with `t = 7`, and never again.
- `flair=off` hides every canvas.

### Field: the magnet (`mag`), a single point dipole

Inputs: cell `(x, y)`, canvas `W, H`, time `t`, centre height `cy`, and a `clear(dx, dy)` mask that is 0 where something sits on the centre.

```
dx = x - W * .5            // centre is the canvas's horizontal middle
y0 = y - cy
dy = y0 * .78              // squashes the loops vertically
r  = hypot(dx, dy) + 1
c  = r^3 / (dx^2 + 40)     // dipole field-line label: constant along one line (r = k sin^2 θ, axis vertical)
g  = W * .17               // spacing between drawn lines, in units of c
dx2 = |dx| + 7             // the same label 7 px further out, to measure how fast c changes here
c2 = (dx2^2 + dy^2)^1.5 / (dx2^2 + 40)
line = (.5 + .5 * cos(c / g * 2π - t * .35))^9          // thin bright bands at c = n*g, drifting outward
     * sm(.42, .2, |c2 - c| / g)                         // drop the band where it would be too thin to draw
a = min(1, line * sm(2.4, .1, c / W) * clear(dx, y0) * 1.15)   // far loops fade out
    * (.75 + .25 * hash(floor(x / 7), floor(y / 12) + floor(t * .6)))  // per 7x12 block flicker, re-rolled every 1.67 s
```

The `+ 40` keeps `c` finite on the axis. The bands move because of `- t * .35` (one band spacing every 18 s).

### The three magnet instances

- **New thread and empty board** (`data-f="field"`, canvas class `flair full`, CSS opacity .8, no mask, glyph 10 px, animated). `cy = (H - .08 * innerHeight) * .5`, the middle of the `.empty` column above its 8vh bottom padding, which is where the composer centres. `clear` is a rounded box hugging the composer: `sm(0, 1, (hypot(max(|dx| - 330, 0), max(|dy + 6| - 74, 0)) - 6) / 26)`. That is a 660 x 148 box centred 6 px above `cy`, clear inside, then a 6 px gap and a 26 px ramp, so the rings sit tight to the composer. The board uses the same box although its content is a heading and four rows.
- **Launch** (`data-f="boot"`, class `flair full`, opacity 1, no mask, glyph 10 px, animated). `cy = H * .5`. `clear` is an ellipse around the wordmark: `sm(0, 1, (hypot(dx * .5, dy) - 90) / 50)`, i.e. 180 px half-width, 90 px half-height, ramp 50 px vertically and 100 px horizontally. On top, a reveal front grows from the centre: `a *= sm(0, 1, (age * W * .6 - c * .6) / 140)` with `age` in seconds since the canvas first painted (plus the URL parameter `age`). Lines with `c` below `age * W` light first, so the loops draw outward over about 2.5 s at 1424 px wide.
- **Leaving the launch screen**: the canvas runs `pull` (to `scale(3.4)`, `opacity 0`) over 750 ms `cubic-bezier(.7, 0, .84, 0)` while the wordmark runs `word-out` (to `scale(1.12)`, opacity 0, letter-spacing .02em) over 500 ms `cubic-bezier(.5, 0, .75, 0)`. At 720 ms the app renders New thread and the window runs `arrive` (from opacity 0, `scale(1.015)`) over 500 ms `cubic-bezier(.165, .84, .44, 1)`.

### Field: the still wash (`sheet`)

No shape: a sheet of code text, brighter and dimmer in soft drifts and worn through in places.

```
n(fx, fy) = value noise: hash at the four integer corners, blended with smoothstep weights
drift = n(x / 90 + t * .02, y / 70) * .65 + n(x / 34 + 5, y / 26 + 2) * .35
worn  = n(x / 22 + 9, y / 15 + 4) * .7 + n(x / 9 + 2, y / 7 + 6) * .3
a = (.18 + .82 * sm(.25, .8, drift)) * sm(.3, .48, worn)
```

Every wash is still, so `t = 7` and the pattern is fixed. How the washes differ from the magnet:

- They have no shape and never move.
- They sit under their surface's content (`z-index` 1 on the content, the canvas absolutely fills the surface).
- They are much fainter, set only by CSS opacity on the canvas: sidebar .09 with 9 px glyphs; popovers and pickers (`#pop`) .07 with 8 px glyphs; palette .07 with 9 px glyphs; composer menus and the details card .05 with 8 px glyphs; the dimmed veil behind Settings and the palette .10 with 10 px glyphs. The `.wash` base opacity .24 is always overridden.
- "Fainter behind text" (README) is not drawn by any code: the wash is uniform under the text. The overall low opacity is the only thing that keeps text clear.

### Porting to a shader

Per cell: compute `a` from the formulas above at the cell's top-left, skip below .05, pick the glyph by `(col + off(row)) % 96`, pick tone by `hot(row)`, `a` and the glyph index, then draw the glyph from a Geist Mono 500 atlas at `s` px with alpha `a^.75` (×1.2 for orange) times the instance opacity. Re-evaluate at most every 70 ms for the animated instances; evaluate the washes once.

## Ambiguous or broken in the prototype

- **The README Motion table disagrees with the CSS** in four rows (see Against the README Motion table): streamed words run `word-in` 500 ms `cubic-bezier(.165,.84,.44,1)` with a 4 px blur and 2 px rise, not a 400 ms linear fade (a later rule overrides the earlier `.w` fade); menus and pickers (`.pop`) have no entrance or exit at all, and composer menus rise in over 180 ms; the Cite pill and popover fade in over 120 ms but vanish at once; dialogs (Settings, palette) have no animation, only the pane behind them runs `arrive` 320 ms.
- **The toast draws in the wrong place.** `.toast` asks for `position: absolute; top: 8px; right: 8px`, but `.pane>:not(canvas){position:relative}` is more specific and wins, so the toast (`toast=1`) falls into the pane's flow below the composer, at the bottom left. The details card, find bar and Scroll to end got an explicit `.pane>…{position:absolute}` fix; the toast did not. The feature map says toasts sit top right. The `toast` state shows the broken placement as drawn.
- **Two `.chip` rules collide.** The factory's `.chip` (20 high, radius 10) is overridden by the later attachment `.chip` (24 high, radius 6, padding 0 2 0 8, `chip-in` animation), so task-card chips are 24 high with radius 6 and replay `chip-in` on every render.
- **Composer attachment chips** have padding `0 2 0 8` (an image chip `0 2 0 3`) because the remove button sits at the end; only sent chips get `padding-right: 8`.
- **Button hover is 150 ms, not 120 ms.** The late "glass" `.btn` rule sets `background-color .15s, box-shadow .15s, scale .12s`, and its press scale is .97 (the earlier `.96` is overridden). Icon buttons and Send keep .96.
- **The hover row under an answer** (`.hact.left`) is 18 high and static; under a prompt it is 22 high and absolutely placed.
- **Dead CSS** (full list under Rules that draw nothing): the sheet's "section label 12 above" describes `.sect`, which never draws, and `.trow` (two-line sidebar row) has a builder `two()` that is never called. The shelves that do draw (Working, Snoozed, Parked) have no top margin.
- **Undocumented URL parameters**: `pop=<name>` opens a popup at load (it fails for `snooze`, whose control is hidden until hover, and for `msg`, which has no `data-pop`), `toast=1`, `shelf=working|snoozed|parked`, `t` and `age` (art time), `pulse` (read, never used).
- **Looks other than warm** (`data-look="cool"` and `"blend"`) are defined but nothing selects them. Only warm is measured.
- **The tokens screen misstates its own mixes**: it labels line 9%, line-2 16%, hover 5%, sel 9%, while the CSS mixes 7%, 13%, 4.5% and 8%. The measured values follow the CSS.
- **`--link` equals `--oxide`** (`#eb935c`) in the warm look, although the README says orange never goes on links. Links in the drawn screens do not use `--link`; file names use the text colour.
- **Fallback glyphs**: Geist Mono has no `⌘` or `⏎`, so every key cap draws them with a system font (see Fonts). The provider badge asks for Geist Mono 600, which the page never loads, so Chromium synthesises it from Medium.
- **Fonts come from the network.** With no network the prototype silently renders in system faces.
- **The still washes paint once, possibly before Geist Mono loads**, so a cold load can leave them in a fallback mono. The measuring scripts repaint after the fonts load.
- **`.kbd` is declared twice**; the second rule (mono 11/500) wins over the first (mono 11/400).
