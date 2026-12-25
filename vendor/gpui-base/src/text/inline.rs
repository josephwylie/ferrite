use std::{
    cell::RefCell,
    collections::HashMap,
    ops::Range,
    rc::Rc,
    sync::{Arc, Mutex},
};

use gpui::{
    AnyElement, App, AvailableSpace, BorderStyle, Bounds, BoxShadow, ClickEvent, ContentMask,
    CursorStyle, Edges, Element, ElementId, Entity, FocusHandle, Global, GlobalElementId, HighlightStyle,
    Hitbox, HitboxBehavior, InspectorElementId, InteractiveElement as _, IntoElement, LayoutId,
    MouseButton, MouseClickEvent, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement as _, Pixels, Point, Role, SharedString, Size, StatefulInteractiveElement as _,
    Styled as _, TextStyle, TextStyleRefinement, UnderlineStyle, WhiteSpace, Window, div, point, px, quad,
};

use crate::{
    GlobalState, TextSelection,
    input::Selection,
    text_selection::TextSelectionDocumentRange,
};

use super::{
    TextViewMultiClickKind,
    find::{Mark, marks},
    fresh::arriving,
    inline_image::InlineImage,
    inline_layout::{Atom, InlineLayout, InlineText, PlacedText, Span, char_range},
    node::LinkMark,
    selection::word_range_at,
    state::{LineSpan, TextViewState},
    style::{INLINE_CODE_MARK, InlineCodeWash},
    text_view::{LinkClickHandlerFn, LinkRendererFn, handle_link_click},
};

/// The state of one source run: a paragraph's text up to an image, a table
/// cell, a code block.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct InlineState {
    pub(super) text: SharedString,
    /// The part of `text` the last paint selected, for a copy to read.
    pub(super) selection: Option<Selection>,
}

impl InlineState {
    pub(super) fn selected_range(&self) -> Option<Range<usize>> {
        self.selection.as_ref().map(|s| s.start..s.end)
    }

    pub(super) fn clear_selection(&mut self) {
        self.selection = None;
    }

    pub(crate) fn set_text(&mut self, text: SharedString) {
        self.text = text;
    }
}

/// A source run and the part of the drawn text it is.
pub(super) type SourceRun = (Range<usize>, Arc<Mutex<InlineState>>);

/// What an [`Inline`] draws.
#[derive(Default)]
pub(super) struct InlineContent {
    pub(super) text: String,
    pub(super) links: Vec<(Range<usize>, LinkMark)>,
    pub(super) highlights: Vec<(Range<usize>, HighlightStyle)>,
    /// Everything but the images.
    runs: Vec<SourceRun>,
    images: Vec<(Range<usize>, InlineImage)>,
}

impl InlineContent {
    /// The text since the last image is the source run `state` keeps.
    pub(super) fn end_run(&mut self, state: &Arc<Mutex<InlineState>>) {
        let start = self.images.last().map_or(0, |(range, _)| range.end);
        let run = start..self.text.len();
        if run.is_empty() {
            return;
        }
        if let Ok(mut state) = state.lock() {
            state.set_text(self.text[run.clone()].to_string().into());
        }
        self.runs.push((run, state.clone()));
    }

    pub(super) fn push_image(&mut self, image: InlineImage) {
        let start = self.text.len();
        self.text.push('\u{fffc}');
        self.images.push((start..self.text.len(), image));
    }
}

/// An element among the letters.
enum InlineAtom {
    Image(InlineImage),
    /// What the application draws a link as.
    Card(Size<Pixels>, Option<AnyElement>),
}

/// Text that wraps, is selected, and opens its links: every text of a
/// `TextView`, its code blocks included.
pub(super) struct Inline {
    id: ElementId,
    text: SharedString,
    links: Rc<Vec<(Range<usize>, LinkMark)>>,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    runs: Rc<Vec<SourceRun>>,
    atoms: Vec<(Range<usize>, InlineAtom)>,
    link_click_handler: Option<Arc<LinkClickHandlerFn>>,
    code_font: Option<SharedString>,
    code_wash: Option<InlineCodeWash>,
    pretty: bool,
    /// Drawn per line (`PlacedText::underlines`), not by the shaped runs.
    underlines: Vec<(Range<usize>, UnderlineStyle)>,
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

/// Retains a source run's place in a layout, for selection updates after it
/// has left the painted viewport.
#[derive(Clone)]
pub(super) struct InlineSelectionProjection {
    state: Arc<Mutex<InlineState>>,
    /// The run's own text, and the part of `placed` it is.
    text: SharedString,
    range: Range<usize>,
    placed: PlacedText,
    document_ordinal: usize,
}

impl InlineSelectionProjection {
    pub(super) fn source_text(&self) -> SharedString {
        self.text.clone()
    }

    pub(super) fn source_root(&self) -> usize {
        source_root(&self.state)
    }

    pub(super) fn set_document_ordinal(&mut self, ordinal: usize) {
        self.document_ordinal = ordinal;
    }

    pub(super) fn document_ordinal(&self) -> usize {
        self.document_ordinal
    }

    pub(super) fn project(&self, anchor: Point<Pixels>, cursor: Point<Pixels>) {
        self.select(
            self.placed
                .selection_between(anchor, cursor)
                .and_then(|selected| part_of(&selected, &self.range)),
        );
    }

    /// Returns this run's UTF-8 position for a window point.
    pub(super) fn document_position_at(&self, point: Point<Pixels>) -> Option<usize> {
        self.placed.bounds.contains(&point).then_some(())?;
        let index = self.placed.index_at(point).unwrap_or_else(|index| index);
        (self.range.start..=self.range.end)
            .contains(&index)
            .then(|| index - self.range.start)
    }

    /// Applies a logical inline/byte range without depending on the layout
    /// that existed when the endpoints were first hit.
    pub(super) fn project_document_range(&self, ordinal: usize, range: TextSelectionDocumentRange) {
        self.select(selection_for_document_range(&self.text, ordinal, range));
    }

    fn select(&self, selection: Option<Selection>) {
        if let Ok(mut state) = self.state.lock() {
            state.selection = selection;
        }
    }
}

/// What names a source run in a view's tallies.
pub(super) fn source_root(state: &Arc<Mutex<InlineState>>) -> usize {
    Arc::as_ptr(state) as usize
}

/// The part of `selected` in `run`, in the run's own offsets.
fn part_of(selected: &Range<usize>, run: &Range<usize>) -> Option<Selection> {
    let start = selected.start.max(run.start);
    let end = selected.end.min(run.end);
    (start < end).then(|| (start - run.start..end - run.start).into())
}

fn selection_for_document_range(
    text: &str,
    ordinal: usize,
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
        .map(|(_, offset)| offset)
        .unwrap_or(0);
    let end = end
        .filter(|(position_ordinal, _)| *position_ordinal == ordinal)
        .map(|(_, offset)| offset)
        .unwrap_or(text.len());
    let range = char_range(text, start..end);
    (!range.is_empty()).then(|| range.into())
}

/// Ferrite: the wash under an inline code run, one quad per wrapped line of
/// it (`lines`, `PlacedText::letter_boxes`). A line's box starts at its first
/// glyph, `pad` past its left room, and ends past its right room
/// (`RunPadding`), so the wash covers both rooms evenly, `overhang` past them.
fn wash_bounds(lines: &[Bounds<Pixels>], wash: InlineCodeWash) -> Vec<Bounds<Pixels>> {
    lines
        .iter()
        .map(|line| {
            Bounds::from_corners(
                point(
                    line.left() - wash.pad - wash.overhang,
                    line.top() + wash.inset_y,
                ),
                point(line.right() + wash.overhang, line.bottom() - wash.inset_y),
            )
        })
        .collect()
}

/// Ferrite: `links` with the neighbours that are one link, split by their
/// other marks, joined.
pub(super) fn linked_runs(links: &[(Range<usize>, LinkMark)]) -> Vec<(Range<usize>, LinkMark)> {
    let mut runs: Vec<(Range<usize>, LinkMark)> = Vec::new();
    for (range, link) in links {
        if let Some((prior, mark)) = runs.last_mut() {
            if prior.end == range.start && mark == link {
                prior.end = range.end;
                continue;
            }
        }
        runs.push((range.clone(), link.clone()));
    }
    runs
}

impl Inline {
    pub(super) fn new(
        id: impl Into<ElementId>,
        content: InlineContent,
        link_click_handler: Option<Arc<LinkClickHandlerFn>>,
    ) -> Self {
        Self {
            id: id.into(),
            text: content.text.into(),
            links: Rc::new(content.links),
            highlights: content.highlights,
            runs: Rc::new(content.runs),
            atoms: content
                .images
                .into_iter()
                .map(|(range, image)| (range, InlineAtom::Image(image)))
                .collect(),
            link_click_handler,
            code_font: None,
            code_wash: None,
            pretty: false,
            underlines: Vec::new(),
        }
    }

    /// The text of one source run.
    pub(super) fn run(
        id: impl Into<ElementId>,
        state: Arc<Mutex<InlineState>>,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
    ) -> Self {
        let text = state
            .lock()
            .map(|state| state.text.clone())
            .unwrap_or_default();
        let mut inline = Self::new(id, InlineContent::default(), None);
        inline.runs = Rc::new(vec![(0..text.len(), state)]);
        inline.text = text;
        inline.highlights = highlights;
        inline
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

    /// Ferrite: see `InlineText::pretty`.
    pub(super) fn pretty(mut self, pretty: bool) -> Self {
        self.pretty = pretty;
        self
    }

    /// Draw the links `renderer` has an element for as that element.
    pub(super) fn with_cards(
        mut self,
        renderer: Option<&Arc<LinkRendererFn>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let Some(renderer) = renderer else {
            return self;
        };
        let mut cards: Vec<Range<usize>> = Vec::new();
        for (range, link) in linked_runs(&self.links) {
            if cards.last().is_some_and(|prior| prior.end > range.start) {
                continue;
            }
            let label = self.text[range.clone()].to_owned().into();
            if let Some((size, element)) = renderer(&link.url, &label, window, cx) {
                let card = InlineAtom::Card(size, Some(element));
                self.atoms.push((range.clone(), card));
                cards.push(range);
            }
        }
        if cards.is_empty() {
            return self;
        }
        self.atoms.sort_by_key(|(range, _)| range.start);
        let on_card = |range: &Range<usize>| {
            let card = cards.partition_point(|card| card.end <= range.start);
            cards.get(card).is_some_and(|card| card.start < range.end)
        };
        self.highlights.retain(|(range, _)| !on_card(range));
        self.links = Rc::new(
            self.links
                .iter()
                .filter(|(range, _)| !on_card(range))
                .cloned()
                .collect(),
        );
        self
    }

    /// `text` cut into what each part is shaped as: inline code in its own
    /// font, underlines kept apart.
    fn spans(&self, text_style: &TextStyle) -> (Vec<Span>, Vec<(Range<usize>, UnderlineStyle)>) {
        let mut spans = Vec::new();
        let mut underlines = Vec::new();
        let plain = |range: Range<usize>| Span {
            run: text_style.to_run(range.len()),
            range,
            code: false,
        };
        let mut end = 0;
        for (range, highlight) in &self.highlights {
            if !highlight_fits(&self.text, end, range) {
                continue;
            }
            if end < range.start {
                spans.push(plain(end..range.start));
            }
            end = range.end;
            let mut run = text_style.clone().highlight(*highlight).to_run(range.len());
            let code = highlight.fade_out == INLINE_CODE_MARK;
            if let Some(family) = self.code_font.as_ref().filter(|_| code) {
                run.font.family = family.clone();
            }
            if let Some(underline) = run.underline.take() {
                underlines.push((
                    range.clone(),
                    UnderlineStyle {
                        color: Some(underline.color.unwrap_or(run.color)),
                        ..underline
                    },
                ));
            }
            spans.push(Span {
                range: range.clone(),
                run,
                code,
            });
        }
        if end < self.text.len() {
            spans.push(plain(end..self.text.len()));
        }
        (spans, underlines)
    }

    /// Ferrite: each link is a tab stop. A transparent, focusable element
    /// sits over the link's first line; Tab lands on it, its ring says so,
    /// and ⏎ or space clicks it through the link handler. The pointer keeps
    /// its own press path (`paint`), and a press never focuses the stop.
    /// Each comes with where its link starts.
    fn link_stops(
        &self,
        id: Option<&GlobalElementId>,
        placed: &PlacedText,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<(usize, Bounds<Pixels>, AnyElement)> {
        let runs = linked_runs(&self.links);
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
        let mut stops = Vec::new();
        for (ix, ((range, link), handle)) in runs.iter().zip(handles).enumerate() {
            let label = self.text[range.clone()].trim_end();
            let inked = range.start..range.start + label.len();
            let Some(first_line) = placed.letter_boxes(inked).into_iter().next() else {
                continue;
            };
            let bounds = Bounds::from_corners(
                point(first_line.left() - px(2.), first_line.top()),
                point(first_line.right() + px(2.), first_line.bottom()),
            );
            let handler = self.link_click_handler.clone();
            let url = link.url.clone();
            let stop = div()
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
                .w(bounds.size.width)
                .h(bounds.size.height)
                .on_click(move |event, window, cx| {
                    if event.is_keyboard() {
                        handle_link_click(&handler, url.clone(), event.clone(), window, cx);
                    }
                })
                .into_any_element();
            stops.push((range.start, bounds, stop));
        }
        stops
    }

    /// Paints `wash` under every inline code run (the highlights carrying
    /// [`INLINE_CODE_MARK`]), one rounded quad per wrapped line of the run.
    fn paint_code_wash(&self, placed: &PlacedText, window: &mut Window) {
        let Some(wash) = self.code_wash else {
            return;
        };
        let (edges, ring) = match wash.ring {
            Some(ring) => (Edges::all(px(1.)), ring),
            None => (Edges::default(), gpui::transparent_black()),
        };
        for (range, highlight) in &self.highlights {
            if highlight.fade_out != INLINE_CODE_MARK {
                continue;
            }
            for bounds in wash_bounds(&placed.letter_boxes(range.clone()), wash) {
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

    /// Ferrite: where the enclosing view's find (`TextFind`) marks this text:
    /// as tall as the glyphs, or the whole of a card.
    fn find_marks(
        &self,
        placed: &PlacedText,
        cards: &[Bounds<Pixels>],
        view: &TextViewState,
        window: &Window,
    ) -> Vec<Mark> {
        if view.find.is_none() {
            return Vec::new();
        }
        let inset = ((placed.line_height() - placed.letter_height()) / 2.).max(px(0.));
        let mask = window.content_mask().bounds;
        self.runs
            .iter()
            .flat_map(|(run, state)| {
                marks(
                    view,
                    source_root(state),
                    &self.text[run.clone()],
                    placed.bounds,
                    mask,
                    |range| {
                        placed
                            .boxes(run.start + range.start..run.start + range.end)
                            .into_iter()
                            .map(|drawn| {
                                if cards.contains(&drawn) {
                                    return drawn;
                                }
                                Bounds::from_corners(
                                    point(drawn.left(), drawn.top() + inset),
                                    point(drawn.right(), drawn.bottom() - inset),
                                )
                            })
                            .collect()
                    },
                )
            })
            .collect()
    }

    fn paint_letters(&self, placed: &PlacedText, window: &mut Window, cx: &mut App) {
        for (origin, line) in visible_letters(placed, window) {
            let height = placed.line_height();
            let align = gpui::TextAlign::Left;
            let _ = line.paint_background(origin, height, align, None, window, cx);
            let _ = line.paint(origin, height, align, None, window, cx);
        }
    }

    /// Ferrite: each underline, one stroke per wrapped line, from its first
    /// glyph to the right edge of its last non-whitespace glyph, on the
    /// baseline offset gpui's own line painter uses.
    ///
    /// With `hover_only` (`TextViewStyle::with_link_underline_on_hover`),
    /// only the link under the pointer (`hovered`) is underlined; other
    /// underlines (`<u>`) always are.
    fn paint_underlines(
        &self,
        placed: &PlacedText,
        hover_only: bool,
        hovered: Option<usize>,
        window: &mut Window,
    ) {
        let overlaps =
            |a: &Range<usize>, b: &Range<usize>| a.start < b.end && b.start < a.end;
        for (range, style) in &self.underlines {
            if hover_only
                && self.links.iter().any(|(link, _)| overlaps(link, range))
                && !hovered.is_some_and(|link| overlaps(&self.links[link].0, range))
            {
                continue;
            }
            let inked = range.start..range.start + self.text[range.clone()].trim_end().len();
            for (origin, width) in placed.underlines(inked) {
                window.paint_underline(origin, width, style);
            }
        }
    }

    /// Selects each source run's part of what the view selects, registers it
    /// for the selections to come, and paints and returns what is selected.
    fn paint_selection(
        &self,
        id: Option<&GlobalElementId>,
        placed: &PlacedText,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Range<usize>> {
        let view = GlobalState::global(cx).text_view_state().cloned();
        let mut painted = Vec::new();
        let mut selected: Option<Range<usize>> = None;
        if let Some(view) = &view {
            let state = view.read(cx);
            let selectable = state.is_selectable();
            let adapter = &state.selection_adapter;
            let by_document = adapter.document_range(cx);
            // One range over every run, or each run's own by the document.
            let across = if state.is_all_selected() {
                Some(Some(0..self.text.len()))
            } else if let Some(click) = state.multi_click_selection() {
                Some(multi_click_range(&self.text, placed, click.pos, click.kind))
            } else if by_document.is_none() {
                Some(
                    adapter
                        .selection_points(cx)
                        .and_then(|(anchor, cursor)| placed.selection_between(anchor, cursor)),
                )
            } else {
                None
            };
            for (run, state) in self.runs.iter() {
                let text = SharedString::new(&self.text[run.clone()]);
                let adapter = &view.read(cx).selection_adapter;
                let ordinal = adapter.document_ordinal_for_source(source_root(state));
                let in_text = |part: &Selection| run.start + part.start..run.start + part.end;
                for retained in adapter.handle().retained_ranges(cx) {
                    let last = selection_for_document_range(&text, ordinal, retained.range.get())
                        .and_then(|part| placed.selection_rects(in_text(&part)).last().copied());
                    retained.record(ordinal, text.clone(), last);
                }
                let selection = match (&across, by_document) {
                    _ if !selectable => None,
                    (Some(across), _) => across.as_ref().and_then(|across| part_of(across, run)),
                    (None, Some(range)) => selection_for_document_range(&text, ordinal, range),
                    (None, None) => None,
                };
                if let Some(part) = selection.as_ref().map(in_text) {
                    let start = selected.map_or(part.start, |selected| selected.start);
                    selected = Some(start..part.end);
                }
                if let Ok(mut state) = state.lock() {
                    state.selection = selection;
                }
                if selectable {
                    let projection = InlineSelectionProjection {
                        state: state.clone(),
                        text,
                        range: run.clone(),
                        placed: placed.clone(),
                        document_ordinal: 0,
                    };
                    view.update(cx, |view, _| {
                        view.selection_adapter.register_projection(projection)
                    });
                }
            }
            if selectable {
                let shown = placed.pressable(window.content_mask().bounds);
                view.update(cx, |view, _| view.selection_adapter.register_inline(shown));
            }
            if let Some(selected) = selected.clone() {
                painted = placed.selection_rects(selected);
                let color = view.read(cx).text_view_style.selection();
                for rect in &painted {
                    window.paint_quad(quad(
                        *rect,
                        px(0.),
                        color,
                        Edges::default(),
                        gpui::transparent_black(),
                        BorderStyle::default(),
                    ));
                }
            }
        }
        if let Some(id) = id {
            TextSelection::note_painted(id, painted, window, cx);
        }
        selected
    }

    fn on_multi_click(
        &self,
        view: Entity<TextViewState>,
        placed: &PlacedText,
        hitbox: &Hitbox,
        window: &mut Window,
    ) {
        let current_view = window.current_view();
        let hitbox = hitbox.clone();
        let placed = placed.clone();
        let text = self.text.clone();
        let runs = self.runs.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if !phase.bubble() || !hitbox.is_hovered(window) || event.button != MouseButton::Left {
                return;
            }
            let kind = match event.click_count {
                2 => TextViewMultiClickKind::Word,
                3 => TextViewMultiClickKind::Paragraph,
                _ => return,
            };
            let Some(range) = multi_click_range(&text, &placed, event.position, kind) else {
                return;
            };

            // This renderer owns multi-click selection. Prevent the
            // window selection layer from handling the same press.
            GlobalState::suppress_text_selection(cx);

            let mut selected_text = String::new();
            for (run, state) in runs.iter() {
                let selection = part_of(&range, run);
                if let Some(part) = &selection {
                    selected_text.push_str(&text[run.clone()][part.start..part.end]);
                }
                if let Ok(mut state) = state.lock() {
                    state.selection = selection;
                }
            }
            view.update(cx, |state, cx| {
                state.set_multi_click_selection(event.position, kind, selected_text, cx);
            });
            cx.notify(current_view);
        });
    }

    /// Ferrite: a link opens on a click, a press and release on the same
    /// link within `LINK_CLICK_SLOP` of each other. The press is what
    /// decides, not whether a selection exists at release: the window
    /// selection begins on every press, so a pixel of wobble was a
    /// "selection" that refused the link, and a link painted under a
    /// highlight registered no release handler at all, so a tap (press
    /// and release with no frame between) on it did nothing. A press that
    /// wanders further is a drag and selects; one that starts elsewhere
    /// and ends on a link selects too.
    fn on_link_events(
        &self,
        placed: &PlacedText,
        hitbox: &Hitbox,
        hovered: Option<usize>,
        window: &mut Window,
    ) {
        window.on_mouse_event({
            let links = self.links.clone();
            let placed = placed.clone();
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
                    link_at(&placed, &links, event.position).map(|link| PressedLink {
                        url: links[link].1.url.clone(),
                        button: event.button,
                        position: event.position,
                    });
            }
        });
        if self.links.is_empty() {
            return;
        }
        // The view repaints only when the pointer moves onto another link or
        // off one, leaving the text included, so a hover underline goes when
        // the pointer does.
        window.on_mouse_event({
            let links = self.links.clone();
            let placed = placed.clone();
            let hitbox = hitbox.clone();
            let current_view = window.current_view();
            let mut hovered = hovered;
            move |event: &MouseMoveEvent, phase, window, cx| {
                if !phase.bubble() {
                    return;
                }
                let now = hitbox
                    .is_hovered(window)
                    .then(|| link_at(&placed, &links, event.position))
                    .flatten();
                if hovered != now {
                    hovered = now;
                    cx.notify(current_view);
                }
            }
        });
        window.on_mouse_event({
            let links = self.links.clone();
            let placed = placed.clone();
            let hitbox = hitbox.clone();
            let link_click_handler = self.link_click_handler.clone();
            move |event: &MouseUpEvent, phase, window, cx| {
                if !phase.bubble() || !hitbox.is_hovered(window) {
                    return;
                }
                let Some(pressed) = cx.default_global::<LinkPress>().0.take() else {
                    return;
                };
                let Some(link) = link_at(&placed, &links, event.position) else {
                    return;
                };
                let url = &links[link].1.url;
                if *url != pressed.url
                    || event.button != pressed.button
                    || (event.position - pressed.position).magnitude() > f64::from(LINK_CLICK_SLOP)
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
                handle_link_click(&link_click_handler, url.clone(), click, window, cx);
            }
        });
    }
}

/// The link at `position`, by its place in `links`.
fn link_at(
    placed: &PlacedText,
    links: &[(Range<usize>, LinkMark)],
    position: Point<Pixels>,
) -> Option<usize> {
    let index = placed.index_at(position).ok()?;
    links.iter().position(|(range, _)| range.contains(&index))
}

fn multi_click_range(
    text: &str,
    placed: &PlacedText,
    position: Point<Pixels>,
    kind: TextViewMultiClickKind,
) -> Option<Range<usize>> {
    placed.bounds.contains(&position).then_some(())?;
    let index = placed.index_at(position).ok()?;
    match kind {
        TextViewMultiClickKind::Word => word_range_at(text, index),
        TextViewMultiClickKind::Paragraph => Some(0..text.len()),
    }
}

/// The lines of letters that show through the content mask.
fn visible_letters<'a>(
    placed: &'a PlacedText,
    window: &Window,
) -> impl Iterator<Item = (Point<Pixels>, &'a gpui::ShapedLine)> + use<'a> {
    let mask = window.content_mask().bounds;
    let height = placed.line_height();
    placed
        .letters()
        .filter(move |(origin, _)| origin.y + height > mask.top() && origin.y < mask.bottom())
}

/// Whether a highlight can be shaped as a run after the runs ending at `ix`.
///
/// Shaping panics unless the runs tile the text exactly on char boundaries.
/// Highlights can be computed against a different revision of the text than
/// the one parsed (a retained view re-parses off the main thread), so a range
/// that overlaps its predecessor, runs past the end or splits a character is
/// dropped rather than trusted into a panic.
fn highlight_fits(text: &str, ix: usize, range: &Range<usize>) -> bool {
    ix <= range.start
        && range.start < range.end
        && text.is_char_boundary(range.start)
        && text.is_char_boundary(range.end)
}

impl IntoElement for Inline {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

/// The last layout measured: the one drawn.
type Measured = Rc<RefCell<Option<Rc<InlineLayout>>>>;

pub(super) struct InlinePrepaint {
    placed: PlacedText,
    hitbox: Hitbox,
    cards: Vec<Bounds<Pixels>>,
    /// The atoms and the links' tab stops, in the text's order, each with
    /// where it starts.
    children: Vec<(usize, AnyElement)>,
}

impl Element for Inline {
    type RequestLayoutState = Measured;
    type PrepaintState = Option<InlinePrepaint>;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let text_style = window.text_style();
        let rem_size = window.rem_size();
        let font_size = text_style.font_size.to_pixels(rem_size);
        let line_height =
            window.pixel_snap(text_style.line_height.to_pixels(font_size.into(), rem_size));
        let atoms = self
            .atoms
            .iter()
            .enumerate()
            .map(|(ix, (range, atom))| Atom {
                range: range.clone(),
                size: match atom {
                    InlineAtom::Image(image) => image.measure(ix, line_height, window, cx),
                    InlineAtom::Card(size, _) => *size,
                },
                shrinks: matches!(atom, InlineAtom::Card(..)),
            })
            .collect();
        let (spans, underlines) = self.spans(&text_style);
        self.underlines = underlines;
        let text = InlineText {
            text: self.text.clone(),
            spans,
            atoms,
            font_size,
            line_height,
            code_pad: self.code_wash.map_or(px(0.), |wash| wash.pad),
            pretty: self.pretty,
        };
        let wraps = text_style.white_space == WhiteSpace::Normal;
        let measured = Measured::default();
        let layout_id = window.request_text_layout(Default::default(), {
            let measured = measured.clone();
            move |known, available, window, _| {
                let width = known.width.or(match available.width {
                    AvailableSpace::Definite(width) => Some(width),
                    _ => None,
                });
                let wrap_width = width.filter(|_| wraps);
                // One draw asks several times, and an intrinsic size is not
                // worth shaping a wrapped paragraph as one line for.
                if let Some(layout) = &*measured.borrow()
                    && (wrap_width.is_none() || layout.wrap_width == wrap_width)
                {
                    return layout.size;
                }
                let layout = text.layout(wrap_width, window);
                let size = layout.size;
                measured.replace(Some(Rc::new(layout)));
                size
            }
        });
        (layout_id, measured)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        measured: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let layout = measured.borrow().clone()?;
        let placed = PlacedText::new(layout, bounds, window.text_style().text_align);

        // Report each line's extent so an ancestor TextView with `max_lines`
        // can snap its clip to a whole-line boundary. The state stack only
        // holds an entry during prepaint when that view set `max_lines`, so
        // this is a no-op otherwise.
        if let Some(text_view_state) = GlobalState::global(cx).text_view_state().cloned() {
            let state = text_view_state.read(cx);
            if state.max_lines.is_some()
                && let Ok(mut line_spans) = state.line_spans.lock()
            {
                line_spans.extend(placed.lines().map(|line| LineSpan {
                    top: line.top(),
                    bottom: line.bottom(),
                    line_height: line.size.height,
                }));
            }
        }

        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let mut children = self.link_stops(id, &placed, window, cx);
        let mut cards = Vec::new();
        for (ix, drawn) in placed.atoms() {
            let (range, atom) = &mut self.atoms[ix];
            let element = match atom {
                InlineAtom::Image(image) => {
                    image.element(ix, drawn.size, self.link_click_handler.clone())
                }
                InlineAtom::Card(_, element) => {
                    let Some(element) = element.take() else {
                        continue;
                    };
                    cards.push(drawn);
                    div()
                        .id(("inline-link", ix))
                        .w(drawn.size.width)
                        .h(drawn.size.height)
                        .child(element)
                        .into_any_element()
                }
            };
            children.push((range.start, drawn, element));
        }
        children.sort_by_key(|(start, ..)| *start);
        let children = children
            .into_iter()
            .map(|(start, drawn, mut element)| {
                element.prepaint_as_root(drawn.origin, drawn.size.map(Into::into), window, cx);
                (start, element)
            })
            .collect();
        Some(InlinePrepaint {
            placed,
            hitbox,
            cards,
            children,
        })
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(InlinePrepaint {
            placed,
            hitbox,
            cards,
            children,
        }) = prepaint
        else {
            return;
        };
        let hovered = hitbox
            .is_hovered(window)
            .then(|| link_at(placed, &self.links, window.mouse_position()))
            .flatten();
        let view = GlobalState::global(cx).text_view_state().cloned();
        let find = view.as_ref().and_then(|view| view.read(cx).find.clone());

        self.paint_code_wash(placed, window);
        // Ferrite: a find bar's occurrences, under the text and over a card,
        // which paints its own ground.
        let marks = view.as_ref().map_or_else(Vec::new, |view| {
            self.find_marks(placed, cards, view.read(cx), window)
        });
        let (over_cards, marks): (Vec<_>, Vec<_>) =
            marks.into_iter().partition(|mark| cards.contains(&mark.drawn));
        for mark in &marks {
            mark.paint(window);
        }
        // Ferrite: streamed words still arriving are the view's `TextFresh`
        // to paint, over the rest.
        let arriving = view.as_ref().and_then(|view| {
            let now = cx.background_executor().now();
            arriving(view.read(cx), &self.runs, |range| placed.boxes(range), now)
        });
        let arrived = match &arriving {
            Some(arriving) => {
                window
                    .divert_glyphs(arriving.regions(), |window| {
                        self.paint_letters(placed, window, cx)
                    })
                    .1
            }
            None => {
                self.paint_letters(placed, window, cx);
                Vec::new()
            }
        };
        // Ferrite: the active occurrence's glyphs, again in its ink.
        if let Some(find) = &find {
            for mark in marks.iter().filter(|mark| mark.active) {
                let mask = ContentMask { bounds: mark.bounds };
                window.with_content_mask(Some(mask), |window| {
                    for (origin, line) in visible_letters(placed, window) {
                        let _ = line.paint_inked(
                            origin,
                            placed.line_height(),
                            find.active_ink,
                            window,
                            cx,
                        );
                    }
                });
            }
        }
        let hover_only = view
            .as_ref()
            .is_some_and(|view| view.read(cx).text_view_style.link_underline_on_hover());
        self.paint_underlines(placed, hover_only, hovered, window);
        if let Some(arriving) = arriving {
            arriving.paint(&arrived, window);
        }

        let selected = self.paint_selection(id, placed, window, cx);
        let selectable = view.clone().filter(|view| view.read(cx).is_selectable());
        if hovered.is_some() {
            window.set_cursor_style(CursorStyle::PointingHand, hitbox);
        } else if selectable.is_some() {
            window.set_cursor_style(CursorStyle::IBeam, hitbox);
        }

        let on_selection = view.as_ref().map(|view| TextStyleRefinement {
            background_color: Some(view.read(cx).text_view_style.selection()),
            ..Default::default()
        });
        for (start, child) in children {
            let is_selected = selected.as_ref().is_some_and(|selected| selected.contains(start));
            let style = on_selection.clone().filter(|_| is_selected);
            window.with_text_style(style, |window| child.paint(window, cx));
        }
        for mark in &over_cards {
            mark.paint(window);
        }

        if let Some(view) = selectable {
            self.on_multi_click(view, placed, hitbox, window);
        }
        self.on_link_events(placed, hitbox, hovered, window);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::TextSelectionContentKey;

    /// "a `code` b" laid out as `RunPadding` lays it: each
    /// glyph 10 wide, the run's glyphs `pad` right, what follows `2 × pad`.
    /// The run's line box (`PlacedText::letter_boxes`) runs from its first glyph to
    /// the next glyph after it. The wash covers both rooms evenly: `pad`
    /// before the first code glyph, `pad` after the last one's advance.
    #[test]
    fn a_code_wash_insets_its_run_evenly() {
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
        // Wrapped: a continuation line has its room too.
        let next = Bounds::from_corners(point(pad, px(20.)), point(px(30.), px(40.)));
        assert_eq!(super::wash_bounds(&[line, next], wash)[1].left(), px(0.));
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

        // The range is logical byte offsets, so a new layout does
        // not affect the selected UTF-8 span.
        let selection = selection_for_document_range("aébc", 0, range).unwrap();
        assert_eq!(selection.start, 1);
        assert_eq!(selection.end, 5);
        assert!(selection_for_document_range("aébc", 1, range).is_none());
    }

    #[test]
    fn unbounded_document_range_covers_later_source_runs() {
        let range = TextSelectionDocumentRange::new(None, None);
        let selection = selection_for_document_range("later", 3, range).unwrap();

        assert_eq!(selection.start..selection.end, 0..5);
    }
}
