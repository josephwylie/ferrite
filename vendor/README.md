# Dependency patches

## GPUI Base

`gpui-base/` is the crates.io `gpui-base` **0.6.0** source from
[longbridge/gpui-kit](https://github.com/longbridge/gpui-kit/tree/94a313a72a2513aee2780240cd322d552b2395f0/crates/base),
upstream commit `94a313a72a2513aee2780240cd322d552b2395f0`.
Its Apache-2.0 license and upstream README are retained in that directory.

Rendering patches:

- `Inline` finds where a press begins a selection from the lines in view
  (`PlacedText::pressable`). Upstream asks the layout for the position of
  every character, each of which walks every glyph before it: a paragraph of
  1 MB on screen held a frame for minutes. Selection and copying of offscreen
  text are unchanged.

- `TextViewState` parses a small append on the UI thread (`MAX_SYNC_PARSE_BYTES`,
  counting the open last block it re-parses), so a streamed word is drawn in
  the frame that carried it. Upstream parses every append in the background
  and draws again when the parse lands. A larger append still does.

- `TextViewState` parses the first text it is given on the UI thread, up to
  `MAX_FIRST_PARSE_BYTES`. Upstream parses one over 4 KB in the background, so
  its first layout is empty: the transcript's list measured a long answer above
  what is read as nothing, and the wheel ran past it and those above it.

- `Blocks` (`text/seen_blocks.rs`) builds a view's top-level blocks only on
  screen. A view as tall as its content stands whole inside the transcript's
  list, and upstream builds, lays out and paints all of it each frame. An
  unchanged block off screen stands as the size it last had, and adds to the
  streamed text's count and the selection's run ordinals what it last added.
  A block with an image, a host's drawing or no source span is always built,
  and so is every block while there is a find or a selection, which read the
  text from what paints. So is a block that holds the focus
  (`Window::is_focus_drawn`, `gpui-pre`). Links in an unbuilt block are not
  tab stops.

- `Inline` drops a highlight that overlaps its predecessor, runs past the text
  or splits a character, instead of shaping runs that abort the app. A retained
  view re-parses off the main thread, so for a frame its text can trail
  highlights computed for the next revision.

- `TextView::link_renderer` lets Ferrite replace local file links with native
  inline attachment cards. The callback leaves ordinary links alone and never
  rewrites Markdown. `Inline` wraps each card as one box among the letters of its
  paragraph (`Atom`), scopes its interaction identity, and keeps its label in the
  source run, so a selection across it copies the label. A selected card is
  painted under a text style with the selection's colour as its
  `background_color`, so it can stay readable there. Remove this extension when
  upstream offers equivalent inline link rendering and selection support.

- A Markdown link or image carries its address twice: `url`, as upstream parses
  it, and `written`, as the source has it, where an escape makes the two differ
  (`address_as_written` in `text/format/markdown.rs`). CommonMark reads the `\.`
  of `[report](C:\repo\.worktrees\y\report.md)` as an escaped `.`, and only an
  application that can look at the disk knows it for a separator. So
  `link_renderer` and `on_link_click` get the whole `LinkMark`, and
  `TextViewState::images` gives the images, where upstream gives a URL.

- `text/inline_layout.rs` breaks the lines of every text a view draws and places
  its letters and atoms; `Inline` paints, selects, marks and links by that
  layout. Upstream wrapped through `gpui`'s `WrappedLine`, which shapes the whole
  paragraph again for each streamed word. Here each line is shaped as its own
  text. Where it ends is guessed from the widths of its characters, no further
  than two column widths on, so that a long run with no place to break costs
  each line no more than prose does. The guess is then tried as shaped, so no
  line is drawn wider than its column. All letters of a text stand on the
  baseline of its tallest font. Remove when upstream wraps by the line.

- `TextView::find` (`text/find.rs`) marks a find bar's occurrences: every
  `Inline` washes each occurrence of the needle under its glyphs, the active
  one more strongly, and the active one reports where it painted so Ferrite
  can scroll it into view. Occurrences are found in the whole source run (a
  run split by wraps or inline cards keeps one count; an inline card whose
  label holds one is washed whole) and numbered in paint order, which is
  document order, so Ferrite names the active one by its ordinal in
  `TextView::markdown_find_text` — the plain text with every run on a line
  of its own (`BlockTextKind::Runs`). The paint reports where the active one
  landed and the first one at or below the view's top (`FindReport`). A
  fenced block `code_block_view` draws as something else still counts its
  occurrences where it paints (`find::count_drawn`), so the runs after it
  keep their ordinals; the active one among them reports the drawing.
  `InputBaseState::set_find` (`input/editor/search.rs`) marks the same
  needle over a read-only input (Ferrite's bounded output viewer) in the
  same washes, scrolling the active occurrence into view and reporting
  where it painted. Ferrite's `cockpit/tests/find.rs` covers it (gpui-base
  is not a workspace member, so tests here would not run). Remove when
  upstream offers search highlighting in `TextView` and an outside find
  over an input.

- `TextView::code_block_view` lets Ferrite draw a fenced code block as
  something else (a ` ```mermaid ` fence as its diagram, ADR 0016): the
  callback receives the block and its native element (code, padding and
  actions) and returns what to draw in its place. The block stays in the
  document, so selection and copy keep its source. Remove when upstream
  offers custom code block rendering.

- `Inline` opens a link on a click: a press and a release on the same link
  within 4px of each other (`LINK_CLICK_SLOP`), the press remembered in an
  app global (`LinkPress`) by its URL, so a streaming answer that re-parses
  between press and release keeps it. Upstream decided at release from whether any selection
  existed, and registered the release handler only when none was painted.
  The window selection begins on every press, so a pixel of wobble was a
  selection that refused the link; and a link painted under a highlight had
  no release handler, so a tap (press and release with no frame between)
  did nothing. A click now clears the selection its press began; a second
  press of a multi-click selects without opening again. Ferrite's
  `cockpit/tests/link_clicks.rs` covers it. Remove when upstream decides a
  link click from its press.

- `ParsedUpdate` (`text/state.rs`) carries its parsed content boxed. The
  style knobs grew `ParsedContent` to ~10 KB, and the unbounded result
  channel builds a 31-slot block of updates on the stack in a debug build:
  a ~670 KB frame that overflowed the 512 KB dispatch worker stack on the
  first parse. A compile-time size assertion keeps it boxed. Keep while
  the knobs stay inline in `TextViewStyle`.

Markdown block spacing is centralized in `BlockNode::render_block`. The
configured paragraph gap applies to headings, paragraphs, code, quotes, lists,
tables, rules and custom blocks, including nested siblings and virtualized
documents. Loose list items share that gap; tight items and tight nested
continuations do not add a gap. The parser carries Markdown's list-spread flag
to its items. Ordered-list start values survive parsing, marker rendering and
source reconstruction instead of restarting at one. Final visible children have no trailing padding, and reference
definitions introduce no spacing. Code line spacing and
table cell padding remain independent. The Markdown parser also preserves hard
line breaks instead of dropping them. Ferrite's native geometry tests in
`rich.rs` cover block pairs, nesting, zero-gap overrides and hard breaks.

Quotes use a restrained 1px rail and italic text. Table header refinements reach
individual cells so header centering can override a data column's alignment.
Headings are bold at every level (upstream's H1 italic and underline were
removed). Ferrite opts into the existing adaptive horizontal-scroll table
renderer for narrow overflow; the track carries a debug selector for native
geometry acceptance.

Fenced code actions (language label, `Copy`, html `Preview`) render as a header
row above the code, in flow, rather than absolutely positioned over its first
line. Each list measures one marker column (the widest prefix, at least the
font size; a task checkbox is 1.375rem), so continuations and nested lists
indent by that width and a new digit (9 → 10) never moves an item's body.

`Inline` captures the inherited text style and rem size in `request_layout` and
measures under them, with the line height taken from that style. Upstream's
paragraphs with an image read `window.text_style()` inside the measured-layout
closure, which Taffy runs outside the element's style stack, so they were
shaped at the root style while selection hit-tested at the real one. Remove
when upstream captures the style itself.

Style knobs on `TextViewStyle`, all additive, every default reproducing the
look above (they join `PartialEq`, so a change re-keys selection layout):

- `with_heading(level, StyleRefinement)`: refined after the default size and
  weight (weight, ink, line height).
- `with_heading_spacing(above, below)`: space above a heading that follows a
  visible sibling (`NodeRenderOptions::after_sibling`, set by the document,
  root and blockquote loops; a first block gets none), and optionally the space
  below it in place of the paragraph gap.
- `with_strong(HighlightStyle)`: `**strong**` runs (default: bold weight).
- `with_link_underline(Option<Hsla>)`: the underline's ink (default: the link's).
- `with_inline_code_font(Option<SharedString>)` and
  `with_inline_code_wash(Option<InlineCodeWash>)`: inline code shaped in its own
  family, on a rounded ground painted per wrapped line under the glyphs (a
  glyph at a soft wrap is placed at the start of the next line, where it is
  drawn, not at the end of the earlier one). The
  code highlight then carries a zero `fade_out` marker (no pixel effect; it
  survives highlight merges) that `Inline` finds code runs by; with a wash the
  square highlight background is dropped.
- `DefaultToastMotion`: a global motion for toast stacks whose builder never
  called `.motion(..)`. The kit's notification list builds its stack without
  one; Ferrite sets a stack fanned out at rest (`ToastMotion::fanned`, its
  own field), each toast whole, as upstream lays it out under the pointer.
- `ToastStack` redraws the view that draws it when a measurement moves the
  stack (an item's height, the stack's width, the pointer entering it), where
  upstream called `cx.refresh_windows()`, which rebuilt every cached view in
  the window (every Pane, every transcript). An item's height that changes by
  a pixel or less is not re-measured: a toast sliding in rounds its fractional
  offset to 43px or 44px on alternate frames, and each flip re-targeted the
  stack. Ferrite's `cockpit/tests/render_performance.rs` covers it (a toast
  coming in rebuilds no Pane).
- `with_blockquote(StyleRefinement)`, `with_rule(StyleRefinement)`: refined after
  the defaults (a quote's `not_italic()` wins over the default italic).
- `with_list_markers(bullet, ordinal)`: marker refinements; their text
  refinement also measures the shared marker column.
- `with_link_underline_on_hover(bool)`: a link's underline is painted only
  while the pointer is on that link (`Inline::paint_underlines`); `<u>`
  underlines are unaffected. The inline keeps the hovered link's ordinal in its
  state and notifies only when the pointer moves onto another link or off one
  (leaving the text included), where upstream notified on every glyph crossed.
- `with_link_focus(Option<Hsla>)`: the ring round a link the keyboard has
  reached (`Inline::link_stops`). Every native link is a tab stop (key
  context `LinkStop`, its focus handle kept per URL and occurrence so a streamed
  insert never moves focus): an invisible, focusable element over the link's
  first line, so Tab reaches it,
  a focus ring shows it, and ⏎ or space clicks it through the view's
  `on_link_click` (a key click only: the pointer keeps its own press path).
- `with_numeric_columns_right(bool)`: a table column left at the default
  alignment whose non-empty body cells all read as numbers (`41`, `-3.5`,
  `12%`, `1,204`, `3.2k`, `$12`) is drawn right-aligned
  (`Table::display_align`); the source and a copy keep the column's own
  alignment.
- `with_list_item_gap(Pixels)`: the space between a tight list's items (a
  loose list's still stand the paragraph gap apart). `0` (the default) is
  upstream.
- `TextView::fresh(Option<TextFresh>)` (`text/fresh.rs`): text that appears
  past what the last frame painted (a streamed chunk) fades in from the
  view's ground over `fade` on `ease`, by a veil painted over its glyphs.
  Runs are counted in paint order, as a find counts them; the first frame
  fades nothing, and `None` (the default) lands any fade and forgets.
- `TextView::image_renderer` and `TextViewState::image_urls` let Ferrite replace
  block Markdown images with application-owned elements (local file resolution,
  aspect-fitted framing, fallback states, and lightbox gallery integration from
  the parsed AST). Returning `None` keeps the default framed image rendering.
  Remove when upstream offers custom image rendering.

- `with_image(StyleRefinement)` and `with_image_gap(Pixels)`: a block Markdown
  image is drawn in a frame refined by `with_image` (its width, border, ground),
  the picture filling the frame's width at its own proportions, and adjacent
  block images and captions inside a split paragraph are separated by
  `with_image_gap` (default `0`, reproducing upstream). The default draws no
  frame, exactly as upstream does. Images alone on their line inside a paragraph
  (a caption over a picture, or multiple images separated only by spaces on one
  line) are split out of the paragraph (`render_split`) and framed the same way;
  an image with text beside it on its line (a badge) is a text-sized atom of
  that line.

Ferrite's `rich.rs` `vendor_knob_tests` pin these through the real renderer
(this crate is not a workspace member, so its own tests do not run there).
Remove each knob when upstream offers an equivalent.

Native selection registration updates one participant at a time, then sweeps
and publishes once after the frame. `TextSelectionDocument` separates retained
logical text membership from viewport geometry; its owner wrapper replays the
visible registrations when a cached view reuses its scene. Each registration
names the view that painted it, and the wrapper drops one whose view is not in
the frame (`Window::is_view_drawn`), so any mix of redrawn and reused rows
keeps exactly the text on screen. Viewport unmounting
preserves selection, while logical eviction, source replacement, scope changes
and owner unmounting clear it. Only active endpoints pin native text states
beyond the host cache. Logical inline/UTF-8 positions preserve partial ranges
through reflow; paint and copy share their projection. Copy callbacks supply
never-mounted intermediate text. See
[ADR 0006](../docs/adr/0006-retained-transcript-rendering.md).
`splice_members` replaces one range of a document's members, so a streamed
word visits the members of its own row and not those of a long history.

Cargo applies this through the root `[patch.crates-io]`. Remove the patch when
an upstream release includes equivalent behavior. Registry cache markers and
the dependency's own lockfile are omitted. Source fixtures and the small test
and benchmark targets named by its unchanged manifest are retained.

`inline_layout.rs` advances each piece of a line (letters, an atom) by its width
rounded up to the layout unit, 1/64px, as a browser lays out an inline box, so
the letters after a link card start where the browser's would (`layout_unit`).

## GPUI Component

`gpui-component/` is the crates.io `gpui-component` **0.6.0** source (the
kit's components, from longbridge/gpui-kit). Its Apache-2.0 license and
upstream README are retained; its lockfile is omitted.

Patches (each change marked "Ferrite's patch"):

- A `Notification` card (the Server and update toasts) moves as Ferrite's own
  toasts do: in over `DefaultToastMotion::duration`, fading up while sliding
  its own height (measured as last laid out: the stack item has no definite
  height for a relative inset) out from under the edge it hangs on, clipped
  to its resting box; out over `exit_duration`, fading away while shrinking to 0.85. Both on
  the ease-out quart. Upstream hard-codes a 400ms rise from 96px and a 200ms
  rise out. The list's lifecycle clock reads the same `DefaultToastMotion`
  (`src/notification.rs`).
- `Notification::on_dismiss` (`src/notification.rs`) hears only the operator
  closing a toast (its close button, a middle-click, a click), never one going
  by itself or removed by its owner: what a toast reports can then outlive a
  toast that timed out. Upstream's `on_close` hears every close alike.
- `Button::tooltip_builder` (`src/button/button.rs`) sets the button's tooltip
  view, so a kit button wears Ferrite's measured tooltip
  (`ferrite_ui::menu::tooltip`) rather than the kit's default. Upstream keeps
  the field but sets it only from `tooltip(text)`.
- `notify` is the workspace's 9.0.0-rc.8 where upstream asks for 7
  (`Cargo.toml`), so the tree holds one.

Cargo applies them through the root `[patch.crates-io]`. Remove a patch when
upstream lets an app set the card's motion, tell an operator's close from a
timeout, or set a button's tooltip view.

Test-only changes, so the unit tests build from the published crate (CI runs
them): the published crate's tests read files from upstream's monorepo
(`themes/aurora.json`, `story/examples/fixtures/test.md`, `base/`). The first
two are copied from gpui-kit@`94a313a72a2513aee2780240cd322d552b2395f0` into
`tests/fixtures/`; the dock test reads `../gpui-base`, the vendored copy of
`base`. The notification tests advance the clock by the card's own motion
(`card_motion`) where upstream used its removed 400ms constant.

## GPUI

`gpui-pre/` is the crates.io `gpui-pre` **0.3.3** source (Zed's GPUI,
snapshot of zed@`5b055fa789a8b8d38ac951a6e0cde272f66b4495`); `gpui-pre-macos/`
is the crates.io `gpui-pre-macos` **0.3.3** source, its macOS platform. Their
Apache-2.0 licenses and upstream READMEs are retained. The manifests are
unchanged except that `gpui-pre`'s example targets are dropped with the
`examples/` tree (4.9MB of fixtures); registry cache markers and lockfiles are
omitted.

`gpui-pre-apple/` is the crates.io `gpui-pre-apple` **0.3.3** source (the same
snapshot), the Metal renderer and its shaders, vendored for the renderer
patches below. Its build script reads the scene types from `../gpui-pre`
instead of the gpui copy the published crate nests, so the shader header
follows the types the renderer is built against; that nested copy and the
lockfile are omitted.

Test-only change, so `gpui-pre`'s unit tests build (CI runs them): the files
they include from outside the crate live in `tests/fixtures/`.
`image/exif-orientation-rotate-180.jpg` is the published crate's (it was in
the dropped `examples/`); the IBM Plex Sans and Lilex regular faces and their
licenses are from zed@`5b055fa789a8b8d38ac951a6e0cde272f66b4495`
`assets/fonts/`, which the published crate does not ship.

Ferrite's design is drawn as HTML (`docs/design/ui-refresh/mockups/`), which
a browser lays out and paints. The patches make gpui place and round what it paints the way a
browser does, so the same CSS geometry lands on the same device pixels:

- **Layout units** (`taffy.rs`, `elements/text.rs`). Authored lengths are held
  to 1/64 of a logical pixel (truncated, as a `LayoutUnit` holds a CSS length)
  instead of being rounded to the device pixel before layout, and measured
  sizes (a text run's width) are rounded up to the next 1/64 instead of the
  next whole pixel. A text measure wraps and truncates with a layout unit of
  slack, so a run laid out at the width it measured never wraps on float error.
- **Hanging spaces** (`text_system/line_wrapper.rs`, `line_layout.rs`). A
  space after a line's first word never wraps the line: it hangs past the
  wrap width, as a browser hangs it, and the line breaks after it. Upstream
  counted it, so a word ending within a space of the edge went down to the
  next line with the space. Leading indentation still wraps as upstream's.
- **Truncation** (`elements/text.rs`, `text_system/line_wrapper.rs`). A
  truncating line is shaped whole first: kept whole when the shaped run fits,
  and otherwise cut from the end where its own glyph positions reach the
  budget less the ellipsis (`LineWrapper::truncate_line_end_shaped`), as a
  browser's `text-overflow: ellipsis` places it. Upstream sums per-character
  advances (no kerning), which cut a glyph early and left a gap before
  whatever sits beside the box. Wrapped, start and middle truncation keep
  upstream's cut.
- **Pixel snapping** (`taffy.rs`, `window.rs`). Snapping moved from the layout
  engine to `Window::layout_bounds`, on each node's absolute position after
  any element offset: a box's edges round to the whole *logical* pixel, half
  up (a browser's pixel-snapped rect); a run of text (`request_text_layout`,
  used by every text element) and any other measured leaf keeps its left
  edge's fraction and rounds only its top. Children are placed from their
  parents' unrounded origins. `Window::unsnapped_layout_bounds` exposes the
  unrounded box; a cached view, a `List` and `Anchored` lay out and place
  their separately laid-out children from it, and `Anchored` no longer rounds
  its offset.
- **Glyph quantization** (`window.rs`). A glyph's subpixel position rounds
  half up, as a browser's does (upstream rounds half toward zero).
- **Spans** (`text_system/line.rs`). A run of a line in a new style (ink,
  decorations, face) starts where the previous run's width, rounded up to the
  layout unit, ends — a browser lays each span out as its own inline box —
  and glyphs past a span's first lean a hair left, so a glyph exactly between
  two subpixel positions takes the lower, as a browser's summed advances do.
- **Transforms** (`window.rs`). `Window::with_transform_offset` moves what it
  lays out after its boxes are rounded, a box's edges then rounded again to
  the device pixel and a run of text moved exactly: a CSS `translate(..)`.
- **Scale** (`style.rs`, `styled.rs`, `elements/div.rs`, `window.rs`,
  `scene.rs`, `view.rs`). `Styled::scale` (`Style::scale`) scales what a
  div and its children paint about the div's centre, as a CSS `scale`
  (the menus' and sheets' 0.96 → 1 entrance). The div pushes
  `Window::with_element_scale` around its prepaint and paint, composed
  with any scale above it; every primitive inserted under it
  (`Window::insert_primitive`) has its box, clip, radii, borders, blur and
  strokes scaled after it is placed on the device pixel
  (`Primitive::scale_and_offset`), and so does a `paint_layer`'s bounds,
  or what is painted in the layer would order under what it covers. A
  sprite's raster is sampled into its scaled box. Layout, hitboxes and the
  content mask stack keep the unscaled box, so a scaled element answers
  the pointer where it rests; a cached view's key includes the scale; a
  `deferred` draw inside is not scaled. Factor 1 is a no-op, so a settled
  frame is unchanged.
- **SVG supersampling** (`svg_renderer.rs`). `SMOOTH_SVG_SCALE_FACTOR` is 1:
  icons rasterize at their device size, as a browser rasterizes inline SVG,
  rather than at twice it and filtered down.
- **Synthetic bold** (`gpui-pre-macos`, `text_system.rs`). A face the
  platform falls back to for a run asking for semibold or more, when the face
  is lighter than that, is drawn stroked and filled (Skia's fake bold: the
  size times 1/24 at 9px easing to 1/32 at 36px), as a browser draws it.
- **Fallback by PostScript name** (`gpui-pre-macos`, `open_type.rs`). A font
  fallback written `postscript:<name>` names one face exactly (the braille
  spinner's `AppleBraille-Outline6Dot`, whose family's faces share one
  weight).
- **Hover listener's view** (`elements/div.rs`, `window.rs`). An `on_hover`
  listener runs with `Window::hover_listener_view` naming the view that
  painted it, so a hover blend can notify that view alone instead of
  `Window::refresh`, which re-renders every cached view in the window (every
  transcript) on each pointer crossing.
- **A cached view that behaves like its parent's redraw** (`view.rs`,
  `window.rs`, `app.rs`). `ViewElement::tracking_reads` (on a cached
  `AnyView`) also redraws the view when any entity it read while it last
  rendered was notified since (`Window::notified_entities`; the reads are
  recorded exactly, so an entity something earlier in the frame had read —
  the kit Root — still counts), and when it is redrawn the cached views
  inside it keep their caches instead of being redrawn with it. A notify
  sent while the frame renders, before the view is reached, counts in that
  frame (`Window::view_changed`): it asks for no frame of its own. The
  Cockpit is cached this way under the loops overlay
  (`crates/ferrite/src/loops_overlay.rs`), and so are its nav and Panes
  inside it (`crates/ferrite/src/cockpit/parts.rs`).
- **A cached view at its content's size** (`view.rs`).
  `ViewElement::cached_at_content_size` caches a view whose composer does not
  know its size, `tracking_reads`: the frame that changes the view draws it
  in place and records its size, the next draws it into the cache at that
  size. Upstream's cached view is laid out from a style alone. A transcript's
  rows are cached this way.
- **A cached view follows focus moved while drawing** (`view.rs`,
  `window.rs`). `Window::focus` redraws every cached view, except when it is
  called during a draw. A view the focus left, or came to, is then redrawn in
  that same frame (`Window::focus_moved_through`): replayed, its field kept
  the input handler, and the next letter was typed into it. Ferrite's
  `cockpit/tests/find.rs` covers it. Remove when upstream redraws them.
- **Nested caches moved with a reused parent** (`window.rs`, `view.rs`,
  `text_system/line_layout.rs`). When a cached view's prepaint or paint is
  reused at a new place in the frame, the cached views inside it have the
  ranges they recorded moved with it (`PrepaintStateIndex::moved`,
  `PaintIndex::moved`, `LineLayoutIndex::moved`): upstream redraws every
  view inside a redrawn one, so its nested ranges never outlive a frame,
  but kept caches would next replay ranges that no longer hold them.
- **Deferred draws and opacity, for an overlay** (`window.rs`,
  `elements/deferred.rs`). `Window::drawing_deferred` says whether the
  element now laid out, prepainted or painted sits in a `deferred` draw
  (it paints after everything else); `Window::element_opacity` and
  `Window::with_element_opacity` are public, so an overlay redraws an
  element under the opacity it was painted with. `Window::deferred_priority`
  names the priority of the deferred draw now prepainted or painted, so the
  overlay draws a float's loop at that float's layer; `Window::is_view_drawn`
  (the frame being drawn) and `Window::drew_view` (the last frame) say
  whether a view is in the frame (`DispatchTree::contains_view`), so it
  drops the loops of a view no longer drawn.
- **Debug bounds kept by a reused view** (`window.rs`, `elements/div.rs`,
  test support only). A cached view's reused paint range carries its
  `debug_selector` bounds into the next frame, as a fresh paint would.
- **Cached views follow inherited opacity** (`view.rs`, `elements/div.rs`;
  upstream zed#65951, `8fa085e3`, hand-merged). A div applies its opacity
  in prepaint as well as paint, and a cached view's key includes the
  inherited opacity, so a view under a fading ancestor redraws instead of
  replaying the opacity it was painted at; replayed under a different
  opacity (an ancestor's hover, known only at paint), it redraws on the
  next frame. Remove when the vendored GPUI includes it.
- **Sprites batched by atlas texture** (`scene.rs`; upstream zed#65814,
  `b4ecc454`, the sort key only). Sprites of one draw order sort by their
  atlas texture rather than their tile, so a frame splits into fewer
  sprite batches. Upstream also moved `tile` first in the sprite structs;
  that needs the shaders to match, including the registry's Windows and
  Linux ones, so it is not taken. Remove when the vendored GPUI includes it.
- **Reused cached views keep what they read subscribed** (`view.rs`,
  `window.rs`, `app/entity_map.rs`; upstream zed#65952, `decd2399`,
  hand-merged). A deferred draw records the entities it reads, in prepaint
  and paint, and restores them when its prepaint is reused; a cached view
  adds what its paint reads (a `canvas` callback) to its recorded set; and
  restoring a recorded set skips entities released since. Upstream's
  scope stack for `detect_accessed_entities` is not taken: Ferrite's earlier
  patch to it already gives each scope exactly its own reads at the cost of
  those reads. Ferrite's `vendored_gpui` test in `ferrite-ui` carries
  upstream's. Remove when the vendored GPUI includes it.
- **The space a layout root was offered** (`window.rs`, `element.rs`).
  `Window::root_available_space` tells an element, while it requests layout,
  whether a size it remembers still holds.
- **Draws counted** (`window.rs`, test support only). `Window::debug_draws`.
- **Debug bounds on a window** (`window.rs`, test support only).
  `Window::debug_bounds` reads the last frame's `debug_selector` bounds,
  which upstream exposes only through `VisualTestContext`: the live
  reference capture drives a headless window that is no test context's and
  clicks what it finds there.
- **Debug text and focus on a window** (`window.rs`, `text_system/line.rs`,
  `key_dispatch.rs`, `elements/div.rs`, test support only). The frame keeps
  one paint-order log of its `debug_selector`s and of every line a
  `ShapedLine` or `WrappedLine` paints (its text and its box clipped to the
  content mask; a line fully clipped or under zero opacity is left out, and
  so is `ShapedLine::paint_again`, the same line drawn through another
  mask), and a reused paint range carries both. `Window::debug_text` reads the lines
  painted, from the element on, inside the last element of a selector.
  A dispatch node keeps its element's `debug_selector`, so
  `Window::focused_debug_selector` names the nearest one on the focused
  element's dispatch path. Without test support nothing is recorded: the
  only trace is `paint_line`'s unused text argument.
- **Image aspect ratio with fractional sizes** (`elements/img.rs`). When one
  axis of an `Img` is `Length::Auto` and the other is a fractional length (such
  as `.w_full()`), `Img::request_layout` leaves the auto axis `Auto` so Taffy
  resolves it from `style.aspect_ratio` instead of clobbering it with the raw
  unscaled pixel dimension. Remove when upstream fixes fractional image sizing.

- **A list held in place as items come above** (`elements/list.rs`). Older
  history is spliced in above what is read, in the middle of a fling. Upstream
  scrolled from the scroll top it had painted, so a wheel event after a splice
  jumped by the items that had come, and it took an item not yet measured for
  0px tall, so a fast scroll up ran past it. The wheel moves the list from
  where it stands now, and a scroll that ends above unmeasured items stays an
  offset over them until the next layout measures them (`measure_up_to`).
  `ListState::hold_item` puts an item at a height in the viewport, for rows
  that come between two that stay. Remove when upstream holds the place.
- **A spring reads the executor's clock** (`elements/animation.rs`). A
  spring element stepped by `Instant::now()`, so its tests' fake clock did
  not move it: it moved by the real time between two frames, and under
  about 25 microseconds `f32` rounds that step to nothing, which failed
  `test_spring_animation_preserves_velocity_when_retargeted` in CI. It
  reads `BackgroundExecutor::now`, as a synced animation does. The app's
  executor reads the same real clock, so nothing changes there.

The look (`docs/design/look/`) needs three things gpui does not draw: glass
that blurs what is behind it, the code-glyph art animated on the GPU, and
words that sharpen out of a blur as they stream in. Each renderer that knows
nothing of them keeps drawing what it drew: `Scene::batches` leaves the new
primitives out, and `Scene::all_batches`, which the Metal renderer reads,
places them in draw order among the rest.

- **Backdrop blur** (`scene.rs`, `window.rs`; `gpui-pre-apple`
  `metal_renderer.rs`, `shaders.metal`). `Window::paint_backdrop_blur(bounds,
  corner_radii, blur)` blurs what is already painted under a rounded box by a
  Gaussian of deviation `blur`, as CSS `backdrop-filter: blur(<blur>)`, faded
  by the element's opacity; the surface paints its tint after it. The Metal
  renderer ends the frame's pass, averages the box (clipped to its content
  mask) down 2x from a 6 device pixel deviation and 4x from 16, blurs it in
  two separable Gaussian passes mirrored at its edges and draws it back
  clipped to the corners. The two small textures each box blurs through are
  kept across frames by size and dropped after three frames with a blur that
  did not take them. Only a frame with a backdrop blur gives up a
  framebuffer-only drawable. Elsewhere (DirectX, wgpu) nothing is drawn for
  it, which leaves the tint.
- **Application shaders** (`scene.rs`, `window.rs`, `platform.rs`; Metal).
  `Window::paint_shader(bounds, &CustomShader, instance_count, uniforms,
  data, texture)` draws an application's own Metal Shading Language source,
  compiled the first time, as instanced quads in its element's place in the
  draw order; `CustomShader` documents what the shader is given.
  `PlatformWindow::draws_custom_shaders` and
  `PlatformHeadlessRenderer::draws_custom_shaders` default to `false`; where
  the answer is `false`, `paint_shader` paints nothing and returns `false` so
  its caller draws a fallback. The macOS window and the Metal headless
  renderer answer `true`. `Window::rasterized_glyph` hands such a shader a
  glyph's atlas tile.
- **Blurred glyphs** (`text_system.rs`, `window.rs`).
  `RenderGlyphParams::blur` (half device pixels) rasterizes a glyph blurred
  by a Gaussian over the platform's sharp raster, in common code: a platform
  text system only ever sees `blur` 0, so every platform draws them alike.
  `Window::paint_glyph_blurred` paints one, on whole device pixels and never
  subpixel-rendered; `paint_glyph` is it with no blur.
  `gpui-pre-windows`'s one test that spells out `RenderGlyphParams` gains
  the field.
- **A held key, to its actions** (`window.rs`). `Window::key_is_held` says
  while a key event is dispatched whether it is the key repeating. Bindings run
  before key listeners and are given no event, so an action could not tell.

Cargo applies them through the root `[patch.crates-io]`. Remove a patch when
an upstream release offers equivalent behaviour.

### Windows headless rendering

`gpui-pre-windows/` and `gpui-pre-platform/` are the crates.io
`gpui-pre-windows` and `gpui-pre-platform` **0.3.3** sources (the same
zed@`5b055fa` snapshot), vendored so `ferrite --headless` takes screenshots
on Windows as it does on macOS (ADR 0038, `skills/verify-ferrite`). Manifests
unchanged; registry cache markers and lockfiles omitted.

- **An off-screen DirectX renderer** (`gpui-pre-windows`,
  `directx_renderer.rs`, test support only). `DirectXHeadlessRenderer` draws a
  headless window's scenes with no window: the renderer's swap chain is
  optional, and without one the render target is a plain texture
  (`DirectXResources::offscreen`), never presented, read back by the existing
  `render_to_image`. It is the `PlatformHeadlessRenderer` macOS has in
  `MetalHeadlessRenderer`.
- **Real text when headless** (`gpui-pre-windows`, `platform.rs`). A headless
  `WindowsPlatform` shapes and rasterizes text with DirectWrite instead of
  `NoopTextSystem`, as macOS keeps CoreText headless, so captures draw words
  and lay them out by real metrics. It falls back to `NoopTextSystem` only
  when no DirectX device can be made.
- **The renderer handed out** (`gpui-pre-platform`, `gpui_platform.rs`).
  `current_headless_renderer` answers the DirectX renderer on Windows with
  test support, where it answered `None`.

Remove these when upstream gpui offers a headless renderer on Windows.

- **A weight from 450 to 500 takes the family's 400** (`gpui-pre-windows`,
  `direct_write.rs`, `make_font_from_font_collection`). DirectWrite answers
  a weight no face meets as CSS does, with the 500 face, where macOS's
  font-kit answers it with the family's 400; Ferrite's body text asks 450,
  so Windows drew Geist Mono Medium where macOS draws Regular. In that range
  the family's 400 of the same style now comes before DirectWrite's nearest,
  so one `Font` draws the same face on both. Remove it when gpui resolves a
  weight the same way on every platform.
- **Released textures given back** (`gpui-pre-windows`, `directx_atlas.rs`).
  A driver keeps the memory of released textures and of their uploads. After
  each 64 MB of textures the atlas lets go, it calls `IDXGIDevice3::Trim`.
  Without it, five rounds of dragging the Panel's edge over a five-page PDF
  and closing it left the window at 1.4 GB. Remove it when upstream trims.
- **Shaders compiled into a debug build** (`gpui-pre-windows`,
  `directx_renderer.rs`, `build_shader_blob`). Upstream's debug build opens
  its `.hlsl` files by the path of the checkout it was built in, so a worktree
  that starts with the main checkout's build drew with the main checkout's
  shaders. `include_str!` takes this checkout's. Remove it when upstream reads
  no path of its own as it runs.

## Taffy

`taffy/` is the crates.io `taffy` **0.13.0** source from
[DioxusLabs/taffy](https://github.com/DioxusLabs/taffy/tree/45a56299d366ddb383e593a1f0372158d00e8530),
upstream commit `45a56299d366ddb383e593a1f0372158d00e8530`.
The crate archive matches Cargo.lock SHA-256
`c034e05f6ee85a12daa63863c2245797715075c70649947aa0da54f3f2ab1d0f`.
Its MIT license is copied from that commit because the published archive
omits the license file. Its manifest, source, README, and declared examples
are retained; registry cache markers and its own lockfile are omitted.

Two source changes, both in flexbox:

- `resolved_minimum_main_size` uses `unwrap_or_else` instead of `unwrap_or`.
  The fallback recursively measures minimum content size, so eager evaluation
  did that work even when an explicit minimum or scroll-container minimum
  already supplied the result. Lazy evaluation preserves the chosen size and
  avoids the unused measurement. It also avoids populating measurement-cache
  entries from that unused traversal; required later measurements still run
  through Taffy's normal cache path. Layout and application checks must verify
  that skipping the unused measurement has no observable layout effect.
- `determine_container_main_size` multiplies a negative flex fraction by the
  same scaled shrink factor it divided by. Upstream divides by
  `max(1, shrink * basis)` and multiplies by `max(1, shrink) * basis`, so a
  non-shrinking item with a negative margin counted that margin times its own
  inner width: two 24px discs overlapping by 6px measured below zero, and
  their content-sized row collapsed to 0 under what sat beside it. A browser
  sums them to 42px, and `a_cards_avatars_stand_beside_its_words` holds it.

The root `[patch.crates-io]` applies this patch. Remove it when an upstream
release has both.
