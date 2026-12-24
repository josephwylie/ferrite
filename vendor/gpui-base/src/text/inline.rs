use gpui::Corners;
use std::{
    collections::HashMap,
    ops::Range,
    rc::Rc,
    sync::{Arc, Mutex, Weak},
};

use gpui::{
    AnyElement, App, AvailableSpace, BorderStyle, Bounds, BoxShadow, ClickEvent, ContentMask,
    CursorStyle, Edges, Element, ElementId, FocusHandle, Global, GlobalElementId, Half, HighlightStyle, Hitbox,
    HitboxBehavior, InspectorElementId, InteractiveElement as _, IntoElement, LayoutId,
    MouseButton, MouseClickEvent, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    Role, SharedString, StatefulInteractiveElement as _, StyledText, Styled as _, TextLayout,
    Window, WrappedLineLayout, div, point, px, quad, size,
};

use crate::{
    GlobalState, TextSelection,
    input::Selection,
    text::TextViewMultiClickKind,
    text::node::LinkMark,
    text::selection::word_range_at,
    text::state::LineSpan,
    text::style::{INLINE_CODE_MARK, InlineCodeWash},
    text::text_view::{LinkClickHandlerFn, handle_link_click},
    text_selection::TextSelectionDocumentRange,
};

/// A inline element used to render a inline text and support selectable.
///
/// All text in TextView (including the CodeBlock) used this for text rendering.
pub(super) struct Inline {
    id: ElementId,
    text: SharedString,
    links: Rc<Vec<(Range<usize>, LinkMark)>>,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    styled_text: StyledText,
    link_click_handler: Option<Arc<LinkClickHandlerFn>>,
    // Ferrite: inline code's own family and rounded ground (`code_style`).
    code_font: Option<SharedString>,
    code_wash: Option<InlineCodeWash>,
    // Ferrite: underlines drawn per wrapped line, trimmed of trailing
    // whitespace, instead of by the shaped runs (`paint_underlines`).
    underlines: Vec<(Range<usize>, gpui::UnderlineStyle)>,

    state: Arc<Mutex<InlineState>>,
}

/// The inline text state, used RefCell to keep the selection state.
#[derive(Debug, Default)]
pub(crate) struct InlineState {
    hovered_index: Option<usize>,
    /// The text that actually rendering, matched with selection.
    pub(super) text: SharedString,
    pub(super) selection: Option<Selection>,
    // Wrapped/custom inline fragments retain offsets into the original run.
    pub(super) fragments: Vec<(Range<usize>, Arc<Mutex<InlineState>>)>,
    source: Option<InlineSource>,
}

/// Ferrite: how far a press may wander before it is a drag, not a link
/// click. A trackpad press and release rarely land on the same pixel; past
/// this the gesture selects instead (GPUI's own drag threshold is 2px).
const LINK_CLICK_SLOP: Pixels = px(4.);

/// Ferrite: the press a link click began with, kept until its release. It
/// is the app's, not an inline's: a streaming answer re-parses between press
/// and release, and the inline painted at release is a new one.
#[derive(Default)]
struct LinkPress(Option<PressedLink>);

impl Global for LinkPress {}

/// The link the latest press landed on, if it landed on one: what an
/// app's own press handler on a surface around the text (a right-click
/// menu) asks, since the inline under the pointer has recorded the press
/// by the time that handler runs.
pub fn pressed_link(cx: &App) -> Option<SharedString> {
    cx.try_global::<LinkPress>()?
        .0
        .as_ref()
        .map(|pressed| pressed.url.clone())
}

#[derive(Clone, Debug)]
struct PressedLink {
    url: SharedString,
    button: MouseButton,
    position: Point<Pixels>,
}

#[derive(Clone, Debug)]
struct InlineSource {
    root: Weak<Mutex<InlineState>>,
    offset: usize,
}

impl PartialEq for InlineState {
    fn eq(&self, other: &Self) -> bool {
        self.hovered_index == other.hovered_index
            && self.text == other.text
            && self.selected_range() == other.selected_range()
    }
}

impl InlineState {
    pub(super) fn source_metadata(state: &Arc<Mutex<Self>>) -> (Weak<Mutex<Self>>, usize) {
        state
            .lock()
            .ok()
            .and_then(|state| state.source.clone())
            .map(|source| (source.root, source.offset))
            .unwrap_or_else(|| (Arc::downgrade(state), 0))
    }

    pub(super) fn fragment(
        parent: &Arc<Mutex<Self>>,
        range: Range<usize>,
        text: SharedString,
    ) -> Arc<Mutex<Self>> {
        let (root, offset) = Self::source_metadata(parent);
        let child = Arc::new(Mutex::new(Self {
            text,
            source: Some(InlineSource {
                root,
                offset: offset + range.start,
            }),
            ..Default::default()
        }));
        if let Ok(mut parent) = parent.lock() {
            parent.fragments.push((range, child.clone()));
        }
        child
    }

    pub(super) fn selected_range(&self) -> Option<Range<usize>> {
        if self.fragments.is_empty() {
            return self.selection.as_ref().map(|s| s.start..s.end);
        }
        self.fragments
            .iter()
            .filter_map(|(range, state)| {
                let selected = state.lock().ok()?.selected_range()?;
                Some((range.start + selected.start)..(range.start + selected.end))
            })
            .reduce(|a, b| a.start.min(b.start)..a.end.max(b.end))
    }

    pub(super) fn clear_selection(&mut self) {
        self.selection = None;
        for (_, state) in &self.fragments {
            if let Ok(mut state) = state.lock() {
                state.clear_selection();
            }
        }
    }

    /// Save actually rendered text for selected text to use.
    pub(crate) fn set_text(&mut self, text: SharedString) {
        self.text = text;
    }
}

/// Retains an inline's laid-out glyph geometry for selection updates after the
/// inline has left the painted viewport.
#[derive(Clone)]
pub(super) struct InlineSelectionProjection {
    state: Arc<Mutex<InlineState>>,
    text: SharedString,
    geometry: InlineProjectionGeometry,
    bounds: Bounds<Pixels>,
    source_root: usize,
    source_offset: usize,
    document_ordinal: usize,
}

#[derive(Clone)]
enum InlineProjectionGeometry {
    Text {
        text_layout: TextLayout,
        line_height: Pixels,
    },
    Atomic,
}

impl InlineSelectionProjection {
    pub(super) fn new(
        state: Arc<Mutex<InlineState>>,
        text: SharedString,
        text_layout: TextLayout,
        line_height: Pixels,
        bounds: Bounds<Pixels>,
    ) -> Self {
        let (root, source_offset) = InlineState::source_metadata(&state);
        Self {
            state,
            text,
            geometry: InlineProjectionGeometry::Text {
                text_layout,
                line_height,
            },
            bounds,
            source_root: root.as_ptr() as usize,
            source_offset,
            document_ordinal: 0,
        }
    }

    pub(super) fn atomic(state: Arc<Mutex<InlineState>>, bounds: Bounds<Pixels>) -> Self {
        let (root, source_offset) = InlineState::source_metadata(&state);
        let text = state
            .lock()
            .map(|state| state.text.clone())
            .unwrap_or_default();
        Self {
            state,
            text,
            geometry: InlineProjectionGeometry::Atomic,
            bounds,
            source_root: root.as_ptr() as usize,
            source_offset,
            document_ordinal: 0,
        }
    }

    /// Ferrite: where each retained range (a cited passage) lies in this
    /// atomic projection, recorded unpainted: a cited passage is not marked.
    pub(super) fn record_retained_atomic(&self, handle: &crate::TextSelectionHandle, ordinal: usize, cx: &App) {
        for retained in handle.retained_ranges(cx) {
            let selected = selection_for_document_range(&self.text, ordinal, self.source_offset, retained.range.get()).is_some();
            retained.record(ordinal, self.source_offset, self.source_text(), selected.then_some(self.bounds));
        }
    }

    pub(super) fn source_text(&self) -> SharedString {
        let (root, _) = InlineState::source_metadata(&self.state);
        root.upgrade().and_then(|root| root.lock().ok().map(|state| state.text.clone())).unwrap_or_else(|| self.text.clone())
    }

    pub(super) fn source_root(&self) -> usize {
        self.source_root
    }

    pub(super) fn set_document_ordinal(&mut self, ordinal: usize) {
        self.document_ordinal = ordinal;
    }

    pub(super) fn document_ordinal(&self) -> usize {
        self.document_ordinal
    }

    pub(super) fn project(&self, anchor: Point<Pixels>, cursor: Point<Pixels>) {
        let selection = match &self.geometry {
            InlineProjectionGeometry::Text {
                text_layout,
                line_height,
            } => selection_for_points(&self.text, text_layout, anchor, cursor, *line_height),
            InlineProjectionGeometry::Atomic => {
                let center = self.bounds.center();
                let after = |point: Point<Pixels>| {
                    self.bounds.top() > point.y
                        || (self.bounds.bottom() > point.y && center.x >= point.x)
                };
                (after(anchor) != after(cursor)).then(|| (0..self.text.len()).into())
            }
        };
        if let Ok(mut state) = self.state.lock() {
            state.selection = selection;
        }
    }

    /// Returns this inline's UTF-8 position for a window point.
    pub(super) fn document_position_at(&self, point: Point<Pixels>) -> Option<usize> {
        self.bounds.contains(&point).then_some(())?;
        let offset = match &self.geometry {
            InlineProjectionGeometry::Text { text_layout, .. } => text_layout
                .index_for_position(point)
                .unwrap_or_else(|offset| offset),
            InlineProjectionGeometry::Atomic => {
                if point.x < self.bounds.center().x {
                    0
                } else {
                    self.text.len()
                }
            }
        };
        Some(self.source_offset + offset.min(self.text.len()))
    }

    /// Applies a logical inline/byte range without depending on the layout
    /// that existed when the endpoints were first hit.
    pub(super) fn project_document_range(&self, ordinal: usize, range: TextSelectionDocumentRange) {
        let selection =
            selection_for_document_range(&self.text, ordinal, self.source_offset, range);
        if let Ok(mut state) = self.state.lock() {
            state.selection = selection;
        }
    }
}

pub(super) fn selection_for_document_range(
    text: &str,
    ordinal: usize,
    source_offset: usize,
    range: TextSelectionDocumentRange,
) -> Option<Selection> {
    const OFFSET_MASK: u64 = u32::MAX as u64;
    let decode = |key: crate::TextSelectionContentKey| {
        (
            (key.value() >> 32) as usize,
            (key.value() & OFFSET_MASK) as usize,
        )
    };
    let start = range.start().map(decode);
    let end = range.end().map(decode);
    let start_ordinal = start.map(|(ordinal, _)| ordinal).unwrap_or(0);
    let end_ordinal = end.map(|(ordinal, _)| ordinal).unwrap_or(usize::MAX);
    if !(start_ordinal..=end_ordinal).contains(&ordinal) {
        return None;
    }
    let start = start
        .filter(|(position_ordinal, _)| *position_ordinal == ordinal)
        .map(|(_, offset)| offset.saturating_sub(source_offset))
        .unwrap_or(0);
    let end = end
        .filter(|(position_ordinal, _)| *position_ordinal == ordinal)
        .map(|(_, offset)| offset.saturating_sub(source_offset))
        .unwrap_or(text.len());
    let start = utf8_boundary_before(text, start.min(text.len()));
    let end = utf8_boundary_before(text, end.min(text.len()));
    (start < end).then(|| (start..end).into())
}

/// Ferrite: the wash under an inline code run, one quad per wrapped line of
/// it (`lines`, `code_line_bounds`). A line's box starts at its first glyph
/// and ends where the next glyph starts — past the run's right room on its
/// last line (`apply_padding_to_layout` moves the run's glyphs `pad` right
/// and what follows `2 × pad`). So the wash reaches `pad` before the run's
/// first glyph, on the line it starts on only (a continuation line has no
/// room before it), and covers both rooms evenly, `overhang` past them.
fn wash_bounds(lines: &[Bounds<Pixels>], wash: InlineCodeWash) -> Vec<Bounds<Pixels>> {
    lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let room = if index == 0 { wash.pad } else { px(0.) };
            Bounds::from_corners(
                point(
                    line.left() - room - wash.overhang,
                    line.top() + wash.inset_y,
                ),
                point(line.right() + wash.overhang, line.bottom() - wash.inset_y),
            )
        })
        .collect()
}

/// The per-line boxes a byte range occupies in a wrapped layout.
fn code_line_bounds(
    text: &str,
    text_layout: &TextLayout,
    range: Range<usize>,
    line_height: Pixels,
) -> Vec<Bounds<Pixels>> {
    line_bounds(
        text,
        range,
        line_height,
        text_layout.bounds().left(),
        |index| text_layout.position_for_index(index),
    )
}

/// `code_line_bounds` over a layout given as its `left` edge and its index
/// → `position`.
fn line_bounds(
    text: &str,
    range: Range<usize>,
    line_height: Pixels,
    left: Pixels,
    position: impl Fn(usize) -> Option<Point<Pixels>>,
) -> Vec<Bounds<Pixels>> {
    let mut lines: Vec<Bounds<Pixels>> = Vec::new();
    let range = char_range(text, range);
    let mut offset = range.start;
    for c in text[range].chars() {
        let next = offset + c.len_utf8();
        if let Some(mut pos) = position(offset) {
            let next_pos = position(next);
            // At a soft wrap the index resolves to the end of the earlier
            // line, but the glyph is drawn at the start of the next one.
            if let Some(next_pos) = next_pos.filter(|next_pos| next_pos.y > pos.y) {
                pos = point(left, next_pos.y);
            }
            let right = next_pos
                .filter(|next_pos| next_pos.y == pos.y)
                .map(|next_pos| next_pos.x)
                .unwrap_or(pos.x + line_height.half());
            let glyph = Bounds::from_corners(pos, point(right, pos.y + line_height));
            match lines.last_mut() {
                Some(line) if line.top() == pos.y => *line = line.union(&glyph),
                _ => lines.push(glyph),
            }
        }
        offset = next;
    }
    lines
}

/// Ferrite: where a press begins a selection: the visual rows of `lines`,
/// laid out from `origin`, inside `mask`. A row that breaks reaches half a
/// line height past its last glyph, so an empty one can be pressed too. Read
/// off the wrap boundaries: a position by index walks every glyph before it.
fn row_bounds(
    lines: &[Arc<WrappedLineLayout>],
    origin: Point<Pixels>,
    line_height: Pixels,
    mask: Bounds<Pixels>,
) -> Vec<Bounds<Pixels>> {
    let mut bounds = Vec::new();
    let mut top = origin.y;
    for (ix, line) in lines.iter().enumerate() {
        let wraps = &line.wrap_boundaries;
        let start = |row: usize| match row.checked_sub(1) {
            Some(wrap) => {
                line.unwrapped_layout.runs[wraps[wrap].run_ix].glyphs[wraps[wrap].glyph_ix].position.x
            }
            None => px(0.),
        };
        let rows = wraps.len() + 1;
        let first = ((mask.top() - top) / line_height).max(0.) as usize;
        let last = ((mask.bottom() - top) / line_height).ceil().max(0.) as usize;
        for row in first..last.min(rows) {
            let width = match row + 1 {
                next if next < rows => start(next) - start(row) + line_height.half(),
                _ if ix + 1 < lines.len() => {
                    line.unwrapped_layout.width - start(row) + line_height.half()
                }
                _ => line.unwrapped_layout.width - start(row),
            };
            let row = Bounds::new(
                point(origin.x, top + line_height * row as f32),
                size(width, line_height),
            )
            .intersect(&mask);
            if row.size.width > px(0.) && row.size.height > px(0.) {
                bounds.push(row);
            }
        }
        top += line_height * rows as f32;
    }
    bounds
}

/// Ferrite: the per-line spans an underline over `range` draws, as `(line
/// top, left, right)`, each ending at the right edge of its line's last
/// non-whitespace glyph — a wrapped link's underline never runs on under
/// the space it wrapped at. `position` is the layout's index → position
/// (at a soft wrap an index resolves to the end of the earlier line while
/// its glyph is drawn at `left` on the next).
fn underline_spans(
    text: &str,
    range: Range<usize>,
    left: Pixels,
    position: impl Fn(usize) -> Option<Point<Pixels>>,
) -> Vec<(Pixels, Pixels, Pixels)> {
    let mut spans: Vec<(Pixels, Pixels, Pixels)> = Vec::new();
    // The line being walked: its top, its first glyph's left, and the right
    // edge of its last non-whitespace glyph so far.
    let mut line: Option<(Pixels, Pixels, Option<Pixels>)> = None;
    let range = char_range(text, range);
    let mut offset = range.start;
    for c in text[range].chars() {
        let next = offset + c.len_utf8();
        if let Some(mut pos) = position(offset) {
            let next_pos = position(next);
            if let Some(next_pos) = next_pos.filter(|next_pos| next_pos.y > pos.y) {
                pos = point(left, next_pos.y);
            }
            let right = next_pos
                .filter(|next_pos| next_pos.y == pos.y)
                .map(|next_pos| next_pos.x);
            if line.is_some_and(|(top, _, _)| top != pos.y) {
                if let Some((top, start, Some(stop))) = line.take() {
                    spans.push((top, start, stop));
                }
            }
            let current = line.get_or_insert((pos.y, pos.x, None));
            if !c.is_whitespace() {
                if let Some(right) = right {
                    current.2 = Some(right);
                }
            }
        }
        offset = next;
    }
    if let Some((top, start, Some(stop))) = line {
        spans.push((top, start, stop));
    }
    spans
}

/// `range` clipped to `text` and moved back onto character boundaries. A
/// range counted against another frame's text (`FreshTally`'s runs are) can
/// start or end inside a character of this one's.
fn char_range(text: &str, range: Range<usize>) -> Range<usize> {
    let end = utf8_boundary_before(text, range.end.min(text.len()));
    let start = utf8_boundary_before(text, range.start.min(end));
    start..end
}

fn utf8_boundary_before(text: &str, mut offset: usize) -> usize {
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

impl Inline {
    pub(super) fn new(
        id: impl Into<ElementId>,
        state: Arc<Mutex<InlineState>>,
        links: Vec<(Range<usize>, LinkMark)>,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
        link_click_handler: Option<Arc<LinkClickHandlerFn>>,
    ) -> Self {
        let text = state
            .lock()
            .map(|state| state.text.clone())
            .unwrap_or_default();

        Self {
            id: id.into(),
            links: Rc::new(links),
            highlights,
            text: text.clone(),
            styled_text: StyledText::new(text),
            link_click_handler,
            code_font: None,
            code_wash: None,
            underlines: Vec::new(),
            state,
        }
    }

    /// Ferrite: shapes inline code runs (marked by [`INLINE_CODE_MARK`]) in
    /// `font` and paints `wash` under them.
    pub(super) fn code_style(
        mut self,
        font: Option<SharedString>,
        wash: Option<InlineCodeWash>,
    ) -> Self {
        self.code_font = font;
        self.code_wash = wash;
        self
    }

    /// Ferrite: each link is a tab stop. A transparent, focusable element
    /// sits over the link's first line; Tab lands on it, its ring says so,
    /// and ⏎ or space clicks it through the link handler. The pointer keeps
    /// its own press path (`paint`), and a press never focuses the stop.
    fn link_stops(
        &self,
        id: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        let mut runs: Vec<(Range<usize>, &LinkMark)> = Vec::new();
        for (range, link) in self.links.iter() {
            match runs.last_mut() {
                Some((prior, mark)) if prior.end == range.start && *mark == link => {
                    prior.end = range.end
                }
                _ => runs.push((range.clone(), link)),
            }
        }
        let Some(id) = id.filter(|_| !runs.is_empty()) else {
            return Vec::new();
        };
        // Keyed by the link's URL and which occurrence of it this is, so a
        // streamed-in link before the focused one leaves focus where it was.
        let mut seen: HashMap<SharedString, usize> = HashMap::new();
        let keys: Vec<(SharedString, usize)> = runs
            .iter()
            .map(|(_, link)| {
                let nth = seen.entry(link.url.clone()).or_default();
                *nth += 1;
                (link.url.clone(), *nth)
            })
            .collect();
        let handles = window.with_element_state::<HashMap<(SharedString, usize), FocusHandle>, _>(
            id,
            |handles, _| {
                let mut handles = handles.unwrap_or_default();
                handles.retain(|key, _| keys.contains(key));
                let ordered: Vec<FocusHandle> = keys
                    .iter()
                    .map(|key| {
                        handles
                            .entry(key.clone())
                            .or_insert_with(|| cx.focus_handle().tab_stop(true))
                            .clone()
                    })
                    .collect();
                (ordered, handles)
            },
        );
        let ring = GlobalState::global(cx)
            .text_view_state()
            .map(|state| {
                let style = &state.read(cx).text_view_style;
                style.link_focus().unwrap_or(style.link())
            })
            .unwrap_or_else(|| crate::Theme::global(cx).tokens.colors.primary);
        let text_layout = self.styled_text.layout();
        let line_height = text_layout.line_height();
        let left = bounds.left();
        let mut stops = Vec::new();
        for (ix, ((range, link), handle)) in runs.iter().zip(handles).enumerate() {
            let Some((top, start, stop)) = underline_spans(&self.text, range.clone(), left, |at| {
                text_layout.position_for_index(at)
            })
            .into_iter()
            .next() else {
                continue;
            };
            let handler = self.link_click_handler.clone();
            let url = link.url.clone();
            let mut stop = div()
                .id(("link-stop", ix))
                .track_focus(&handle)
                .key_context("LinkStop")
                .role(Role::Link)
                .aria_label(self.text[range.clone()].to_owned())
                .capture_any_mouse_down(|_, window, _| window.prevent_default())
                .focus_visible(move |style| {
                    style.shadow(vec![BoxShadow {
                        inset: true,
                        color: ring,
                        offset: point(px(0.), px(0.)),
                        blur_radius: px(0.),
                        spread_radius: px(1.5),
                    }])
                })
                .rounded(px(3.))
                .w(stop - start + px(4.))
                .h(line_height)
                .on_click(move |event, window, cx| {
                    if event.is_keyboard() {
                        handle_link_click(&handler, url.clone(), event.clone(), window, cx);
                    }
                })
                .into_any_element();
            stop.prepaint_as_root(
                point(start - px(2.), top),
                size(AvailableSpace::MinContent, AvailableSpace::MinContent),
                window,
                cx,
            );
            stops.push(stop);
        }
        stops
    }

    /// Get link at given mouse position.
    fn link_for_position(
        layout: &TextLayout,
        links: &Vec<(Range<usize>, LinkMark)>,
        position: Point<Pixels>,
    ) -> Option<LinkMark> {
        let offset = layout.index_for_position(position).ok()?;
        for (range, link) in links.iter() {
            if range.contains(&offset) {
                return Some(link.clone());
            }
        }

        None
    }

    /// Paint selected bounds for debug.
    #[allow(unused)]
    fn paint_selected_bounds(&self, bounds: Bounds<Pixels>, window: &mut Window, cx: &mut App) {
        window.paint_quad(gpui::PaintQuad {
            bounds,
            background: gpui::hsla(0.58, 0.85, 0.62, 0.01).into(),
            corner_radii: Corners::default(),
            border_color: gpui::transparent_black(),
            border_style: BorderStyle::default(),
            border_widths: gpui::Edges::all(px(0.)),
        });
    }

    fn layout_selections(
        &self,
        text_layout: &TextLayout,
        bounds: &Bounds<Pixels>,
        document_range: Option<TextSelectionDocumentRange>,
        ordinal: usize,
        source_offset: usize,
        window: &mut Window,
        cx: &mut App,
    ) -> (bool, bool, Option<Selection>) {
        let Some(text_view_state) = GlobalState::global(cx).text_view_state() else {
            return (false, false, None);
        };

        let text_view_state = text_view_state.read(cx);
        let is_selectable = text_view_state.is_selectable();
        if !is_selectable {
            return (false, false, None);
        }

        if text_view_state.is_all_selected() {
            return (is_selectable, true, Some((0..self.text.len()).into()));
        }

        if let Some(selection) = text_view_state.multi_click_selection() {
            return (
                is_selectable,
                true,
                selection_for_multi_click(
                    &self.text,
                    text_layout,
                    *bounds,
                    selection.pos,
                    selection.kind,
                )
                .map(Selection::from),
            );
        }

        if let Some(document_range) = document_range {
            return (
                is_selectable,
                true,
                selection_for_document_range(&self.text, ordinal, source_offset, document_range),
            );
        }

        let Some((selection_start, selection_end)) = text_view_state.selection_points(cx) else {
            return (is_selectable, false, None);
        };
        let line_height = window.line_height();

        (
            true,
            true,
            selection_for_points(
                &self.text,
                text_layout,
                selection_start,
                selection_end,
                line_height,
            ),
        )
    }

    /// Paints `wash` under every inline code run (the highlights carrying
    /// [`INLINE_CODE_MARK`]), one rounded quad per wrapped line of the run.
    /// Skipped when the paragraph lies wholly outside the content mask.
    fn paint_code_wash(&self, text_layout: &TextLayout, wash: InlineCodeWash, window: &mut Window) {
        let mask = window.content_mask().bounds;
        let visible = text_layout.bounds().intersect(&mask);
        if visible.size.width <= px(0.) || visible.size.height <= px(0.) {
            return;
        }
        let line_height = text_layout.line_height();
        for (range, highlight) in &self.highlights {
            if highlight.fade_out != INLINE_CODE_MARK {
                continue;
            }
            let lines = code_line_bounds(&self.text, text_layout, range.clone(), line_height);
            let (edges, ring) = match wash.ring {
                Some(ring) => (Edges::all(px(1.)), ring),
                None => (Edges::default(), gpui::transparent_black()),
            };
            for bounds in wash_bounds(&lines, wash) {
                window.paint_quad(quad(
                    bounds,
                    wash.radius,
                    wash.color,
                    edges,
                    ring,
                    BorderStyle::default(),
                ));
            }
        }
    }

    /// Ferrite: a wash under each occurrence of the enclosing view's find
    /// needle (`TextFind`), one quad per wrapped line as tall as the glyphs,
    /// over this inline's slice of its source run (`root`), `offset` into
    /// the run. Returns the active occurrence's marks.
    fn paint_find(
        &self,
        text_layout: &TextLayout,
        root: &Weak<Mutex<InlineState>>,
        offset: usize,
        window: &mut Window,
        cx: &App,
    ) -> Vec<Bounds<Pixels>> {
        let Some(view) = GlobalState::global(cx).text_view_state() else {
            return Vec::new();
        };
        let view = view.read(cx);
        if view.find.is_none() {
            return Vec::new();
        }
        let source = if std::ptr::eq(root.as_ptr(), Arc::as_ptr(&self.state)) {
            self.text.clone()
        } else {
            let Some(text) = root
                .upgrade()
                .and_then(|root| root.try_lock().ok().map(|root| root.text.clone()))
            else {
                return Vec::new();
            };
            text
        };
        let line_height = text_layout.line_height();
        let glyphs = text_layout
            .line_layouts()
            .first()
            .map_or(line_height, |line| line.unwrapped_layout.ascent + line.unwrapped_layout.descent);
        let inset = ((line_height - glyphs) / 2.).max(px(0.));
        super::find::paint_marks(
            view,
            root.as_ptr() as usize,
            &source,
            offset..offset + self.text.len(),
            text_layout.bounds(),
            |range| {
                code_line_bounds(&self.text, text_layout, range, line_height)
                    .into_iter()
                    .map(|line| {
                        Bounds::from_corners(
                            point(line.left(), line.top() + inset),
                            point(line.right(), line.bottom() - inset),
                        )
                    })
                    .collect()
            },
            window,
        )
    }

    /// Ferrite: the lines of this inline's slice of its source run (`root`,
    /// `offset` into it) still arriving (`TextFresh`).
    fn arriving(
        &self,
        text_layout: &TextLayout,
        root: &Weak<Mutex<InlineState>>,
        offset: usize,
        cx: &App,
    ) -> Option<super::fresh::Arriving> {
        let view = GlobalState::global(cx).text_view_state()?.read(cx);
        view.fresh.as_ref()?;
        let root_len = if std::ptr::eq(root.as_ptr(), Arc::as_ptr(&self.state)) {
            self.text.len()
        } else {
            root.upgrade()
                .and_then(|root| root.try_lock().ok().map(|root| root.text.len()))?
        };
        let line_height = text_layout.line_height();
        super::fresh::arriving(
            view,
            root.as_ptr() as usize,
            root_len,
            offset..offset + self.text.len(),
            |range| code_line_bounds(&self.text, text_layout, range, line_height),
            cx.background_executor().now(),
        )
    }

    /// Ferrite: each underline, one stroke per wrapped line, from its first
    /// glyph to the right edge of its last non-whitespace glyph, on the
    /// baseline offset gpui's own line painter uses.
    ///
    /// With `hover_only` (`TextViewStyle::with_link_underline_on_hover`),
    /// only the link under the pointer is underlined; other underlines
    /// (`<u>`) always are.
    fn paint_underlines(&self, text_layout: &TextLayout, hover_only: bool, window: &mut Window) {
        if self.underlines.is_empty() {
            return;
        }
        let hovered = hover_only
            .then(|| {
                let index = text_layout.index_for_position(window.mouse_position()).ok()?;
                self.links
                    .iter()
                    .find(|(range, _)| range.contains(&index))
                    .map(|(range, _)| range.clone())
            })
            .flatten();
        let overlaps =
            |a: &Range<usize>, b: &Range<usize>| a.start < b.end && b.start < a.end;
        let line_height = text_layout.line_height();
        let left = text_layout.bounds().left();
        for (range, style) in &self.underlines {
            if hover_only
                && self.links.iter().any(|(link, _)| overlaps(link, range))
                && !hovered.as_ref().is_some_and(|link| overlaps(link, range))
            {
                continue;
            }
            let Some(layout) = text_layout.line_layout_for_index(range.start) else {
                continue;
            };
            let metrics = &layout.unwrapped_layout;
            let baseline = (line_height - metrics.ascent - metrics.descent).half() + metrics.ascent;
            for (top, start, stop) in underline_spans(&self.text, range.clone(), left, |index| {
                text_layout.position_for_index(index)
            }) {
                window.paint_underline(
                    point(start, top + baseline + metrics.descent * 0.618),
                    stop - start,
                    style,
                );
            }
        }
    }

    /// Paint the selection background.
    fn paint_selection(
        selection: &Selection,
        text_layout: &TextLayout,
        bounds: &Bounds<Pixels>,
        window: &mut Window,
        color: gpui::Hsla,
    ) -> Vec<Bounds<Pixels>> {
        let rects = Self::selection_rects(selection, text_layout, bounds);
        for rect in &rects {
            window.paint_quad(quad(
                *rect,
                px(0.),
                color,
                Edges::default(),
                gpui::transparent_black(),
                BorderStyle::default(),
            ));
        }
        rects
    }

    /// Ferrite: the rectangles a selection covers, kept for what places
    /// itself by the selection (`TextSelection::painted_bounds`).
    fn selection_rects(
        selection: &Selection,
        text_layout: &TextLayout,
        bounds: &Bounds<Pixels>,
    ) -> Vec<Bounds<Pixels>> {
        let mut start = selection.start;
        let mut end = selection.end;
        if end < start {
            std::mem::swap(&mut start, &mut end);
        }
        let Some(start_position) = text_layout.position_for_index(start) else {
            return Vec::new();
        };
        let Some(end_position) = text_layout.position_for_index(end) else {
            return Vec::new();
        };

        let line_height = text_layout.line_height();
        let mut rects = Vec::new();
        if start_position.y == end_position.y {
            rects.push(Bounds::from_corners(
                start_position,
                point(end_position.x, end_position.y + line_height),
            ));
        } else {
            rects.push(Bounds::from_corners(
                start_position,
                point(bounds.right(), start_position.y + line_height),
            ));
            if end_position.y > start_position.y + line_height {
                rects.push(Bounds::from_corners(
                    point(bounds.left(), start_position.y + line_height),
                    point(bounds.right(), end_position.y),
                ));
            }
            rects.push(Bounds::from_corners(
                point(bounds.left(), end_position.y),
                point(end_position.x, end_position.y + line_height),
            ));
        }
        rects
    }
}

impl IntoElement for Inline {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

/// Whether a highlight can be shaped as a run after the runs ending at `ix`.
///
/// `StyledText::with_runs` panics unless the runs tile the text exactly on
/// char boundaries. Highlights can be computed against a different revision
/// of the text than the one parsed (a retained view re-parses off the main
/// thread), so a range that overlaps its predecessor, runs past the end or
/// splits a character is dropped rather than trusted into a panic.
pub(super) fn highlight_fits(text: &str, ix: usize, range: &Range<usize>) -> bool {
    ix <= range.start
        && range.start < range.end
        && text.is_char_boundary(range.start)
        && text.is_char_boundary(range.end)
}

/// Ferrite: what a text is shaped as. `Inline` draws it and `InlineFlow`
/// wraps by it, so a line is as wide drawn as it was wrapped.
pub(super) struct ShapedRuns {
    pub(super) runs: Vec<gpui::TextRun>,
    pub(super) pads: Vec<gpui::RunPadding>,
    /// Kept off `runs`, which an underline would split: `Inline` paints them
    /// per line, trimmed of the whitespace a wrap leaves at a line's end.
    pub(super) underlines: Vec<(Range<usize>, gpui::UnderlineStyle)>,
}

/// Ferrite: `text` cut into runs by `highlights`, its inline code
/// (`INLINE_CODE_MARK`) in `code_font` with `code_pad` either side.
pub(super) fn shaped_runs(
    text: &str,
    highlights: &[(Range<usize>, HighlightStyle)],
    text_style: &gpui::TextStyle,
    code_font: Option<&SharedString>,
    code_pad: Pixels,
) -> ShapedRuns {
    let mut runs = Vec::new();
    let mut pads = Vec::new();
    let mut underlines = Vec::new();
    let mut ix = 0;
    for (range, highlight) in highlights {
        if !highlight_fits(text, ix, range) {
            continue;
        }
        if ix < range.start {
            runs.push(text_style.to_run(range.start - ix));
        }
        let mut run = text_style.clone().highlight(*highlight).to_run(range.len());
        if highlight.fade_out == INLINE_CODE_MARK {
            if let Some(family) = code_font {
                run.font.family = family.clone();
            }
            if code_pad > px(0.) {
                pads.push(gpui::RunPadding {
                    range: range.clone(),
                    pad: code_pad,
                });
            }
        }
        if let Some(underline) = run.underline.take() {
            underlines.push((
                range.clone(),
                gpui::UnderlineStyle {
                    color: Some(underline.color.unwrap_or(run.color)),
                    ..underline
                },
            ));
        }
        runs.push(run);
        ix = range.end;
    }
    if ix < text.len() {
        runs.push(text_style.to_run(text.len() - ix));
    }
    ShapedRuns {
        runs,
        pads,
        underlines,
    }
}

impl Element for Inline {
    type RequestLayoutState = ();
    type PrepaintState = (Hitbox, Vec<AnyElement>);

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_element_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let shaped = shaped_runs(
            &self.text,
            &self.highlights,
            &window.text_style(),
            self.code_font.as_ref(),
            self.code_wash.map_or(px(0.), |wash| wash.pad),
        );
        self.underlines = shaped.underlines;
        self.styled_text = StyledText::new(self.text.clone())
            .with_runs(shaped.runs)
            .with_padding(shaped.pads);
        let (layout_id, _) =
            self.styled_text
                .request_layout(global_element_id, inspector_id, window, cx);

        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.styled_text
            .prepaint(id, inspector_id, bounds, &mut (), window, cx);

        // Report this element's laid-out extent so an ancestor TextView with
        // `max_lines` can snap its clip to a whole-line boundary. The state
        // stack only holds an entry during prepaint when that view set
        // `max_lines`, so this is a no-op otherwise.
        if let Some(text_view_state) = GlobalState::global(cx).text_view_state().cloned() {
            let state = text_view_state.read(cx);
            if state.max_lines.is_some()
                && let Ok(mut line_spans) = state.line_spans.lock()
            {
                line_spans.push(LineSpan {
                    top: bounds.top(),
                    bottom: bounds.bottom(),
                    line_height: window.line_height(),
                });
            }
        }

        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let stops = self.link_stops(id, bounds, window, cx);
        (hitbox, stops)
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let current_view = window.current_view();
        let (hitbox, stops) = prepaint;
        let (source_root, source_offset) = InlineState::source_metadata(&self.state);
        let retained_source = source_root.upgrade().and_then(|root| root.lock().ok().map(|root| root.text.clone())).unwrap_or_else(|| self.text.clone());
        let Ok(mut state) = self.state.lock() else {
            return;
        };

        let text_layout = self.styled_text.layout().clone();
        // Ferrite: a rounded ground under each inline code run, under the text.
        if let Some(wash) = self.code_wash {
            self.paint_code_wash(&text_layout, wash, window);
        }
        // Ferrite: a find bar's occurrences, under the text, and the active
        // one's glyphs drawn again in its ink over its mark.
        let current = self.paint_find(&text_layout, &source_root, source_offset, window, cx);
        // Ferrite: streamed words still arriving are the view's `TextFresh`
        // to paint, over the rest.
        let arriving = self.arriving(&text_layout, &source_root, source_offset, cx);
        let styled_text = &mut self.styled_text;
        let mut paint_text =
            |window: &mut Window| styled_text.paint(global_id, None, bounds, &mut (), &mut (), window, cx);
        let arrived = match &arriving {
            Some(arriving) => window.divert_glyphs(arriving.regions(), paint_text).1,
            None => {
                paint_text(window);
                Vec::new()
            }
        };
        if let Some(ink) = GlobalState::global(cx)
            .text_view_state()
            .and_then(|view| view.read(cx).find.as_ref().map(|find| find.active_ink))
        {
            for mark in current {
                window.with_content_mask(Some(ContentMask { bounds: mark }), |window| {
                    text_layout.paint_inked(ink, window, cx)
                });
            }
        }
        let hover_only = GlobalState::global(cx)
            .text_view_state()
            .is_some_and(|state| state.read(cx).text_view_style.link_underline_on_hover());
        self.paint_underlines(&text_layout, hover_only, window);
        if let Some(arriving) = arriving {
            arriving.paint(&arrived, window);
        }

        let (document_range, ordinal, source_offset) = GlobalState::global(cx)
            .text_view_state()
            .map(|state| {
                let state = state.read(cx);
                (
                    state.selection_adapter.document_range(cx),
                    state
                        .selection_adapter
                        .document_ordinal_for_source(source_root.as_ptr() as usize),
                    source_offset,
                )
            })
            .unwrap_or((None, 0, 0));

        if let Some(view) = GlobalState::global(cx).text_view_state() {
            let handle = view.read(cx).selection_adapter.handle();
            for retained in handle.retained_ranges(cx) {
                let selected = selection_for_document_range(&self.text, ordinal, source_offset, retained.range.get());
                let last = selected.as_ref().and_then(|selected| {
                    Self::selection_rects(selected, &text_layout, &bounds).last().copied()
                });
                retained.record(ordinal, source_offset, retained_source.clone(), last);
            }
        }

        // layout selections
        let (is_selectable, is_selection, selection) = self.layout_selections(
            &text_layout,
            &bounds,
            document_range,
            ordinal,
            source_offset,
            window,
            cx,
        );

        state.selection = selection;

        if is_selection || is_selectable {
            window.set_cursor_style(CursorStyle::IBeam, &hitbox);
        }

        // link cursor pointer
        let mouse_position = window.mouse_position();
        if let Some(_) = Self::link_for_position(&text_layout, &self.links, mouse_position) {
            window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
        }

        let mut painted = Vec::new();
        if let Some(selection) = &state.selection {
            let color = GlobalState::global(cx)
                .text_view_state()
                .map(|state| state.read(cx).text_view_style.selection())
                .unwrap_or_else(|| crate::Theme::global(cx).tokens.colors.selection);
            painted = Self::paint_selection(selection, &text_layout, &bounds, window, color);
        }
        if let Some(id) = global_id {
            crate::TextSelection::note_painted(id, painted, window, cx);
        }

        // Projection construction reads the same state for its logical source
        // metadata, so release the paint-time guard first.
        let hovered_index = state.hovered_index;
        drop(state);

        for stop in stops.iter_mut() {
            stop.paint(window, cx);
        }

        if is_selectable {
            if let Some(text_view_state) = GlobalState::global(cx).text_view_state().cloned() {
                let text_bounds = row_bounds(
                    &text_layout.line_layouts(),
                    text_layout.bounds().origin,
                    text_layout.line_height(),
                    window.content_mask().bounds,
                );
                let projection = InlineSelectionProjection::new(
                    self.state.clone(),
                    self.text.clone(),
                    text_layout.clone(),
                    window.line_height(),
                    bounds,
                );
                text_view_state.update(cx, |state, _| {
                    state.selection_adapter.register_inline(text_bounds);
                    state.selection_adapter.register_projection(projection);
                });
            }

            window.on_mouse_event({
                let hitbox = hitbox.clone();
                let text_layout = text_layout.clone();
                let inline_state = self.state.clone();
                let text = self.text.clone();
                let text_view_state = GlobalState::global(cx).text_view_state().cloned();
                move |event: &MouseDownEvent, phase, window, cx| {
                    if !phase.bubble()
                        || !hitbox.is_hovered(window)
                        || event.button != MouseButton::Left
                    {
                        return;
                    }

                    let kind = match event.click_count {
                        2 => TextViewMultiClickKind::Word,
                        3 => TextViewMultiClickKind::Paragraph,
                        _ => return,
                    };

                    let Some(range) = selection_for_multi_click(
                        &text,
                        &text_layout,
                        hitbox.bounds,
                        event.position,
                        kind,
                    ) else {
                        return;
                    };

                    let selected_text = text[range.clone()].to_string();

                    // This renderer owns multi-click selection. Prevent the
                    // window selection layer from handling the same press.
                    GlobalState::suppress_text_selection(cx);

                    if let Ok(mut inline_state) = inline_state.lock() {
                        inline_state.selection = Some(range.into());
                    }
                    if let Some(text_view_state) = &text_view_state {
                        text_view_state.update(cx, |state, cx| {
                            state.set_multi_click_selection(
                                event.position,
                                kind,
                                selected_text,
                                cx,
                            );
                        });
                    }
                    cx.notify(current_view);
                }
            });
        }

        // mouse move, update hovered link
        // Ferrite: the hovered link (its ordinal in `links`) is kept in the
        // inline's state, so the view repaints only when the pointer moves
        // onto another link or off one — leaving the text included, so a
        // hover underline goes when the pointer does.
        window.on_mouse_event({
            let hitbox = hitbox.clone();
            let text_layout = text_layout.clone();
            let links = self.links.clone();
            let inline_state = self.state.clone();
            let mut hovered_index = hovered_index;
            move |event: &MouseMoveEvent, phase, window, cx| {
                if !phase.bubble() {
                    return;
                }
                let inside = hitbox.is_hovered(window);
                if !inside && hovered_index.is_none() {
                    return;
                }

                let current = hovered_index;
                let updated = inside
                    .then(|| text_layout.index_for_position(event.position).ok())
                    .flatten()
                    .and_then(|index| links.iter().position(|(range, _)| range.contains(&index)));
                if current != updated {
                    hovered_index = updated;
                    if let Ok(mut state) = inline_state.lock() {
                        state.hovered_index = updated;
                    }
                    cx.notify(current_view);
                }
            }
        });

        // Ferrite: a link opens on a click, a press and release on the same
        // link within `LINK_CLICK_SLOP` of each other. The press is what
        // decides, not whether a selection exists at release: the window
        // selection begins on every press, so a pixel of wobble was a
        // "selection" that refused the link, and a link painted under a
        // highlight registered no release handler at all, so a tap (press
        // and release with no frame between) on it did nothing. A press that
        // wanders further is a drag and selects; one that starts elsewhere
        // and ends on a link selects too.
        window.on_mouse_event({
            let links = self.links.clone();
            let text_layout = text_layout.clone();
            let hitbox = hitbox.clone();
            move |event: &MouseDownEvent, phase, window, cx| {
                // Every press forgets the last one; the inline under it
                // records it if it lands on a link.
                if phase.capture() {
                    cx.default_global::<LinkPress>().0 = None;
                    return;
                }
                if event.click_count > 1 || !hitbox.is_hovered(window) {
                    return;
                }
                cx.default_global::<LinkPress>().0 =
                    Self::link_for_position(&text_layout, &links, event.position).map(|link| {
                        PressedLink {
                            url: link.url,
                            button: event.button,
                            position: event.position,
                        }
                    });
            }
        });
        window.on_mouse_event({
            let links = self.links.clone();
            let text_layout = text_layout.clone();
            let hitbox = hitbox.clone();
            let link_click_handler = self.link_click_handler.clone();

            move |event: &MouseUpEvent, phase, window, cx| {
                if !phase.bubble() || !hitbox.is_hovered(window) {
                    return;
                }
                let Some(pressed) = cx.default_global::<LinkPress>().0.take() else {
                    return;
                };
                let Some(link) = Self::link_for_position(&text_layout, &links, event.position)
                else {
                    return;
                };
                if link.url != pressed.url
                    || event.button != pressed.button
                    || (event.position - pressed.position).magnitude()
                        > f64::from(LINK_CLICK_SLOP)
                {
                    return;
                }
                // The press began a selection at the link; a click leaves
                // nothing highlighted (the press already let go of any
                // earlier highlight). Other buttons never selected.
                if event.button == MouseButton::Left {
                    TextSelection::clear(window, cx);
                }
                cx.stop_propagation();
                let click = ClickEvent::Mouse(MouseClickEvent {
                    down: MouseDownEvent {
                        button: pressed.button,
                        position: pressed.position,
                        modifiers: event.modifiers,
                        click_count: event.click_count,
                        first_mouse: false,
                    },
                    up: event.clone(),
                });
                handle_link_click(&link_click_handler, link.url, click, window, cx);
            }
        });
    }
}

/// Computes selection from the complete laid-out glyph band, regardless of
/// which portion of the inline was visible while it was painted.
fn selection_for_points(
    text: &str,
    text_layout: &TextLayout,
    selection_start: Point<Pixels>,
    selection_end: Point<Pixels>,
    line_height: Pixels,
) -> Option<Selection> {
    // Every glyph in a painted element has a valid position even when an
    // ancestor clips it. Copy derives from InlineState.selection, so clipping
    // this walk would drop selected, scrolled-out text.
    let mut selection: Option<Selection> = None;
    let mut offset = 0;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let Some(pos) = text_layout.position_for_index(offset) else {
            offset += c.len_utf8();
            continue;
        };

        let next_offset = offset + c.len_utf8();
        let mut char_width = line_height.half();
        if let Some(next_pos) = text_layout.position_for_index(next_offset) {
            if next_pos.y == pos.y {
                char_width = next_pos.x - pos.x;
            }
        }

        if point_in_text_selection(pos, char_width, selection_start, selection_end, line_height) {
            if selection.is_none() {
                selection = Some((offset..offset).into());
            }

            if let Some(selection) = selection.as_mut() {
                selection.end = next_offset;
            }
        }

        offset = next_offset;
    }

    selection
}

fn selection_for_multi_click(
    text: &str,
    text_layout: &TextLayout,
    bounds: Bounds<Pixels>,
    pos: Point<Pixels>,
    kind: TextViewMultiClickKind,
) -> Option<std::ops::Range<usize>> {
    if !bounds.contains(&pos) {
        return None;
    }

    let offset = text_layout.index_for_position(pos).ok()?;

    match kind {
        TextViewMultiClickKind::Word => word_range_at(text, offset),
        // Known limitation: a paragraph maps to a single Inline run here. When a
        // paragraph embeds an inline image it is split into multiple Inline runs,
        // so triple-click only selects the run on the clicked side of the image.
        TextViewMultiClickKind::Paragraph => (!text.is_empty()).then_some(0..text.len()),
    }
}

/// Check if a `pos` is within a `bounds`, considering multi-line selections.
fn point_in_text_selection(
    pos: Point<Pixels>,
    char_width: Pixels,
    selection_start: Point<Pixels>,
    selection_end: Point<Pixels>,
    line_height: Pixels,
) -> bool {
    let point_in_line = |point: Point<Pixels>| point.y >= pos.y && point.y < pos.y + line_height;
    let top = selection_start.y.min(selection_end.y);
    let bottom = selection_start.y.max(selection_end.y);
    let x = pos.x + char_width.half();

    // Out of the vertical bounds
    if pos.y + line_height <= top || pos.y > bottom {
        return false;
    }

    // Treat the selection as single-line when both drag points fall within the
    // same rendered line, even if their y coordinates differ inside that line.
    if point_in_line(selection_start) && point_in_line(selection_end) {
        let left = selection_start.x.min(selection_end.x);
        let right = selection_start.x.max(selection_end.x);
        return x >= left && x <= right;
    }

    let (top_point, bottom_point) = if selection_start.y < selection_end.y {
        (selection_start, selection_end)
    } else {
        (selection_end, selection_start)
    };
    let is_top_line = point_in_line(top_point);
    let is_bottom_line = point_in_line(bottom_point);

    if is_top_line {
        return x >= top_point.x;
    } else if is_bottom_line {
        return x <= bottom_point.x;
    } else {
        return true;
    }
}

#[cfg(test)]
mod tests {
    use super::{
        InlineSelectionProjection, InlineState, highlight_fits, point_in_text_selection,
        selection_for_document_range, underline_spans,
    };
    use crate::{TextSelectionContentKey, text_selection::TextSelectionDocumentRange};
    use gpui::{
        Bounds, FontId, GlyphId, LineLayout, Pixels, Point, ShapedGlyph, ShapedRun, WrapBoundary,
        WrappedLineLayout, point, px,
    };
    use std::sync::{Arc, Mutex};

    /// "a `code` b" laid out as `apply_padding_to_layout` lays it: each
    /// glyph 10 wide, the run's glyphs `pad` right, what follows `2 × pad`.
    /// The run's line box (`code_line_bounds`) runs from its first glyph to
    /// the next glyph after it. The wash covers both rooms evenly: `pad`
    /// before the first code glyph, `pad` after the last one's advance.
    #[test]
    fn a_code_wash_insets_its_run_evenly() {
        use gpui::Pixels;
        let pad = px(5.);
        let advance = px(10.);
        // "a " then the run "code" from index 2, then " b".
        let x = |index: usize| -> Pixels {
            let shift = if index >= 6 {
                pad + pad
            } else if index >= 2 {
                pad
            } else {
                px(0.)
            };
            advance * index as f32 + shift
        };
        let line = Bounds::from_corners(point(x(2), px(0.)), point(x(6), px(20.)));
        let wash = super::InlineCodeWash {
            color: gpui::red(),
            radius: px(4.),
            overhang: px(0.),
            pad,
            inset_y: px(1.),
            ring: None,
        };
        let bounds = super::wash_bounds(&[line], wash)[0];
        let first_glyph = x(2);
        let last_glyph_end = x(5) + advance;
        assert_eq!(first_glyph - bounds.left(), pad, "the left room");
        assert_eq!(bounds.right() - last_glyph_end, pad, "the right room");
        // Wrapped: a continuation line has no room before it.
        let next = Bounds::from_corners(point(px(0.), px(20.)), point(px(30.), px(40.)));
        assert_eq!(super::wash_bounds(&[line, next], wash)[1].left(), px(0.));
    }

    #[test]
    fn a_wrapped_underline_ends_at_its_last_non_space_glyph() {
        // "ab cd" wrapped after "ab ": a, b, space on line 0 (x 0/5/10, the
        // line ending at 13), c, d on line 1 at the left edge. An index at
        // the wrap resolves to the end of the earlier line.
        let text = "ab cd";
        let at = |index: usize| -> Option<Point<Pixels>> {
            Some(match index {
                0 => point(px(0.), px(0.)),
                1 => point(px(5.), px(0.)),
                2 => point(px(10.), px(0.)),
                3 => point(px(13.), px(0.)),
                4 => point(px(5.), px(20.)),
                _ => point(px(10.), px(20.)),
            })
        };
        let spans = underline_spans(text, 0..text.len(), px(0.), at);
        assert_eq!(
            spans,
            vec![(px(0.), px(0.), px(10.)), (px(20.), px(0.), px(10.))],
            "the first line's stroke stops at `b`'s right edge, not the space's"
        );
    }

    /// Two lines, the first of `glyphs` glyphs 10 wide wrapped every 4.
    fn wrapped(glyphs: usize) -> [Arc<WrappedLineLayout>; 2] {
        let line = |len: usize| {
            let glyphs = (0..len).map(|index| ShapedGlyph {
                id: GlyphId(0),
                position: point(px(10. * index as f32), px(0.)),
                index,
                is_emoji: false,
            });
            Arc::new(WrappedLineLayout {
                unwrapped_layout: Arc::new(LineLayout {
                    width: px(10. * len as f32),
                    len,
                    runs: vec![ShapedRun { font_id: FontId(0), glyphs: glyphs.collect() }],
                    ..Default::default()
                }),
                wrap_boundaries: (4..len)
                    .step_by(4)
                    .map(|glyph_ix| WrapBoundary { run_ix: 0, glyph_ix })
                    .collect(),
                wrap_width: Some(px(40.)),
            })
        };
        [line(glyphs), line(2)]
    }

    #[test]
    fn a_selection_begins_on_the_rows_in_view() {
        let row = |top: f32, bottom: f32, right: f32| {
            Bounds::from_corners(point(px(5.), px(top)), point(px(right), px(bottom)))
        };
        let rows = |top: f32, bottom: f32| {
            let mask = Bounds::from_corners(point(px(0.), px(top)), point(px(500.), px(bottom)));
            super::row_bounds(&wrapped(10), point(px(5.), px(100.)), px(20.), mask)
        };
        let all = [row(100., 120., 55.), row(120., 140., 55.), row(140., 160., 35.), row(160., 180., 25.)];
        assert_eq!(rows(0., 500.), all);
        assert_eq!(rows(130., 150.), [row(130., 140., 55.), row(140., 150., 35.)]);
        assert_eq!(rows(0., 100.), []);
        assert_eq!(rows(180., 500.), []);
    }

    /// One long word fills the screen for as many frames as it is scrolled
    /// through, whatever its length.
    #[test]
    fn the_rows_in_view_of_a_megabyte_are_found_at_once() {
        let lines = wrapped(1 << 20);
        let mask = Bounds::from_corners(point(px(0.), px(1e6)), point(px(500.), px(1e6 + 800.)));
        let started = std::time::Instant::now();
        assert_eq!(super::row_bounds(&lines, point(px(0.), px(0.)), px(20.), mask).len(), 40);
        assert!(started.elapsed() < std::time::Duration::from_millis(50));
    }

    /// A veil's range is counted against the text an earlier frame painted
    /// (`FreshTally`), so it can split a character of this frame's. The box
    /// moves back to that character's start; the paint does not panic.
    #[test]
    fn a_range_that_splits_a_character_is_boxed_from_its_start() {
        // "a→b": `a` at byte 0, `→` at 1..4, `b` at 4; each glyph 10 wide.
        let text = "a→b";
        let at = |index: usize| -> Option<Point<Pixels>> {
            let x = match index {
                0 => 0.,
                1 => 10.,
                4 => 20.,
                _ => 30.,
            };
            Some(point(px(x), px(0.)))
        };
        let boxes = |range| super::line_bounds(text, range, px(20.), px(0.), at);
        let line = |left: f32, right: f32| {
            Bounds::from_corners(point(px(left), px(0.)), point(px(right), px(20.)))
        };
        assert_eq!(boxes(0..2), vec![line(0., 10.)], "the run ends before `→`");
        assert_eq!(boxes(2..5), vec![line(10., 30.)], "the next takes `→` whole");
    }

    #[test]
    fn highlights_that_do_not_fit_the_text_are_skipped() {
        // Highlights for "10 tool calls · 2" applied to the previous
        // revision's "9 tool calls · 2": the dot's range splits the `·`.
        let text = "9 tool calls · 2";
        assert!(!highlight_fits(text, 0, &(14..16)));
        assert!(!highlight_fits(text, 0, &(0..99)));
        assert!(!highlight_fits(text, 2, &(0..2)), "overlaps its predecessor");
        assert!(highlight_fits(text, 0, &(13..15)));
        assert!(highlight_fits(text, 13, &(13..15)));
    }

    #[test]
    fn document_range_preserves_utf8_bytes_across_reflow() {
        let range = TextSelectionDocumentRange::new(
            Some(TextSelectionContentKey::new(1)),
            Some(TextSelectionContentKey::new(5)),
        );

        // The range is logical byte offsets, so a replacement TextLayout does
        // not affect the selected UTF-8 span.
        let selection = selection_for_document_range("aébc", 0, 0, range).unwrap();
        assert_eq!(selection.start, 1);
        assert_eq!(selection.end, 5);
        assert!(selection_for_document_range("aébc", 1, 0, range).is_none());
    }

    #[test]
    fn document_range_uses_original_source_offsets_for_wrapped_fragments() {
        let range = TextSelectionDocumentRange::new(
            Some(TextSelectionContentKey::new(1)),
            Some(TextSelectionContentKey::new(4)),
        );

        // Reflow splits `aébc` after `é`. Each visual fragment keeps its
        // original byte offset, so both receive their respective selection.
        let first = selection_for_document_range("aé", 0, 0, range).unwrap();
        assert_eq!(first.start, 1);
        assert_eq!(first.end, 3);
        let second = selection_for_document_range("bc", 0, 3, range).unwrap();
        assert_eq!(second.start, 0);
        assert_eq!(second.end, 1);
    }

    #[test]
    fn atomic_projection_uses_its_original_source_offset() {
        let root = Arc::new(Mutex::new(InlineState {
            text: "before link after".into(),
            ..Default::default()
        }));
        let card = InlineState::fragment(&root, 7..11, "link".into());
        let projection = InlineSelectionProjection::atomic(
            card.clone(),
            Bounds::from_corners(point(px(0.), px(0.)), point(px(100.), px(20.))),
        );
        let range = TextSelectionDocumentRange::new(
            Some(TextSelectionContentKey::new(8)),
            Some(TextSelectionContentKey::new(10)),
        );

        projection.project_document_range(0, range);
        assert_eq!(card.lock().unwrap().selected_range(), Some(1..3));
    }

    #[test]
    fn unbounded_document_range_covers_later_source_fragments() {
        let range = TextSelectionDocumentRange::new(None, None);
        let selection = selection_for_document_range("later", 3, 64, range).unwrap();

        assert_eq!(selection.start..selection.end, 0..5);
    }

    #[test]
    fn test_point_in_text_selection() {
        let line_height = px(20.);
        let char_width = px(10.);
        let start = point(px(50.), px(50.));
        let end = point(px(150.), px(150.));

        // First line but haft line height, true
        // | p --------|
        // | selection |
        // |-----------|
        assert!(point_in_text_selection(
            point(px(50.), px(40.)),
            char_width,
            start,
            end,
            line_height
        ));

        // First line in selection, true
        // | p --------|
        // | selection |
        // |-----------|
        assert!(point_in_text_selection(
            point(px(50.), px(50.)),
            char_width,
            start,
            end,
            line_height
        ));
        // First line, but left out of selection, false
        // p |-----------|
        //   | selection |
        //   |-----------|
        assert!(!point_in_text_selection(
            point(px(40.), px(50.)),
            char_width,
            start,
            end,
            line_height
        ));
        // First line but right out of selection, true
        // |-----------| p
        // | selection |
        // |-----------|
        assert!(point_in_text_selection(
            point(px(160.), px(50.)),
            char_width,
            start,
            end,
            line_height
        ));

        // Middle line in selection, true
        // |-----------|
        // |     p     |
        // |-----------|
        assert!(point_in_text_selection(
            point(px(100.), px(70.)),
            char_width,
            start,
            end,
            line_height
        ));
        // Middle line, but left out of selection, true
        //   |-----------|
        // p | selection |
        //   |-----------|
        assert!(point_in_text_selection(
            point(px(40.), px(70.)),
            char_width,
            start,
            end,
            line_height
        ));
        // Middle line, but right out of selection, true
        // |-----------|
        // | selection | p
        // |-----------|
        assert!(point_in_text_selection(
            point(px(160.), px(70.)),
            char_width,
            start,
            end,
            line_height
        ));

        // Last line in selection, true
        // |-----------|
        // | selection |
        // |------- p -|
        assert!(point_in_text_selection(
            point(px(100.), px(140.)),
            char_width,
            start,
            end,
            line_height
        ));
        // Last line, but left out of selection, true
        //
        //   |-----------|
        //   | selection |
        // p |-----------|
        assert!(point_in_text_selection(
            point(px(40.), px(140.)),
            char_width,
            start,
            end,
            line_height
        ));
        // Last line, but right out of selection, false
        // |-----------|
        // | selection |
        // |-----------| p
        assert!(!point_in_text_selection(
            point(px(160.), px(140.)),
            char_width,
            start,
            end,
            line_height
        ));

        // Out of vertical bounds (top), false
        //       p
        // |-----------|
        // | selection |
        // |-----------|
        assert!(!point_in_text_selection(
            point(px(100.), px(20.)),
            char_width,
            start,
            end,
            line_height
        ));
        // Out of vertical bounds (bottom), false
        // |-----------|
        // | selection |
        // |-----------|
        //       p
        assert!(!point_in_text_selection(
            point(px(100.), px(160.)),
            char_width,
            start,
            end,
            line_height
        ));
    }

    #[test]
    fn test_point_in_text_selection_reversed_drag_direction() {
        let line_height = px(20.);
        let char_width = px(10.);

        // Mouse down on lower line then drag upward to x=150.
        // Top line should follow current mouse x, bottom line should keep anchor x.
        let start = point(px(80.), px(150.));
        let end = point(px(150.), px(50.));

        // On top line, selection starts from top cursor x (150), so x=140 should be excluded.
        assert!(!point_in_text_selection(
            point(px(140.), px(50.)),
            char_width,
            start,
            end,
            line_height
        ));
        assert!(point_in_text_selection(
            point(px(150.), px(50.)),
            char_width,
            start,
            end,
            line_height
        ));

        // On bottom line, selection ends at anchor x (80), so x=90 should be excluded.
        assert!(point_in_text_selection(
            point(px(75.), px(140.)),
            char_width,
            start,
            end,
            line_height
        ));
        assert!(!point_in_text_selection(
            point(px(80.), px(140.)),
            char_width,
            start,
            end,
            line_height
        ));
    }

    #[test]
    fn test_point_in_text_selection_same_visual_line_with_different_y() {
        let line_height = px(20.);
        let char_width = px(10.);
        let start = point(px(100.), px(55.));
        let end = point(px(60.), px(58.));

        assert!(!point_in_text_selection(
            point(px(40.), px(50.)),
            char_width,
            start,
            end,
            line_height
        ));
        assert!(point_in_text_selection(
            point(px(70.), px(50.)),
            char_width,
            start,
            end,
            line_height
        ));
        assert!(!point_in_text_selection(
            point(px(110.), px(50.)),
            char_width,
            start,
            end,
            line_height
        ));
    }

    #[test]
    fn test_point_in_text_selection_same_visual_line_with_reversed_y() {
        let line_height = px(20.);
        let char_width = px(10.);
        let start = point(px(60.), px(58.));
        let end = point(px(100.), px(55.));

        assert!(!point_in_text_selection(
            point(px(40.), px(50.)),
            char_width,
            start,
            end,
            line_height
        ));
        assert!(point_in_text_selection(
            point(px(70.), px(50.)),
            char_width,
            start,
            end,
            line_height
        ));
        assert!(!point_in_text_selection(
            point(px(110.), px(50.)),
            char_width,
            start,
            end,
            line_height
        ));
    }
}
