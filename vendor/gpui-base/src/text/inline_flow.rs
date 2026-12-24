use std::{
    ops::Range,
    sync::{Arc, Mutex},
};

use gpui::{
    AbsoluteLength, AnyElement, App, AvailableSpace, Bounds, DefiniteLength, Element, ElementId,
    GlobalElementId, HighlightStyle, InspectorElementId, InteractiveElement as _, IntoElement,
    LayoutId, LineWrapper, ObjectFit, ParentElement as _, Pixels, SharedString, SharedUri, Size,
    StatefulInteractiveElement as _, Styled, StyledImage as _, TextStyle, TextWrap, WhiteSpace,
    Window, img, point, prelude::FluentBuilder as _, px, relative, size,
};

use crate::{
    GlobalState,
    text::{
        inline::InlineSelectionProjection,
        text_view::{LinkClickHandlerFn, handle_link_click},
    },
};

use super::{
    inline::{Inline, InlineState, ShapedRuns, shaped_runs},
    node::LinkMark,
    utils::image_source,
};

const IMAGE_LEN: usize = 1;

pub(super) struct InlineFlow {
    id: ElementId,
    items: Vec<InlineFlowItem>,
    link_click_handler: Option<Arc<LinkClickHandlerFn>>,
    // Ferrite: see `Inline::code_style`.
    code_font: Option<SharedString>,
    code_wash: Option<crate::text::style::InlineCodeWash>,
}

pub(super) enum InlineFlowItem {
    Element {
        element: Option<AnyElement>,
        size: Size<Pixels>,
        state: Arc<Mutex<InlineState>>,
    },
    Text {
        state: Arc<Mutex<InlineState>>,
        text: SharedString,
        links: Vec<(Range<usize>, LinkMark)>,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
    },
    Image {
        url: SharedUri,
        link: Option<LinkMark>,
        title: String,
        width: Option<DefiniteLength>,
        height: Option<DefiniteLength>,
    },
}

#[derive(Default)]
pub(crate) struct InlineFlowLayoutState {
    layout: Arc<Mutex<Option<InlineFlowLayout>>>,
}

#[derive(Default)]
struct InlineFlowLayout {
    wrap_width: Option<Pixels>,
    fragments: Vec<PositionedFragment>,
    size: Size<Pixels>,
}

#[derive(Clone)]
enum PositionedFragment {
    Text {
        item_ix: usize,
        origin: gpui::Point<Pixels>,
        size: Size<Pixels>,
        source_range: Range<usize>,
        text: SharedString,
        links: Vec<(Range<usize>, LinkMark)>,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
    },
    Image {
        item_ix: usize,
        origin: gpui::Point<Pixels>,
        size: Size<Pixels>,
    },
}

enum MeasureItem {
    Element {
        size: Size<Pixels>,
    },
    Text {
        text: SharedString,
        links: Vec<(Range<usize>, LinkMark)>,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
    },
    Image {
        url: SharedUri,
        width: Option<DefiniteLength>,
        height: Option<DefiniteLength>,
    },
}

struct LineFragmentLayout {
    item_ix: usize,
    kind: LineFragmentKind,
    size: Size<Pixels>,
    source_range: Range<usize>,
}

enum LineFragmentKind {
    Text {
        text: SharedString,
        links: Vec<(Range<usize>, LinkMark)>,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
    },
    Image,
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

impl InlineFlow {
    pub(super) fn new(
        id: impl Into<ElementId>,
        items: Vec<InlineFlowItem>,
        link_click_handler: Option<Arc<LinkClickHandlerFn>>,
    ) -> Self {
        Self {
            id: id.into(),
            items,
            link_click_handler,
            code_font: None,
            code_wash: None,
        }
    }

    /// Ferrite: inline code's family and ground, handed to every fragment.
    pub(super) fn code_style(
        mut self,
        font: Option<SharedString>,
        wash: Option<crate::text::style::InlineCodeWash>,
    ) -> Self {
        self.code_font = font;
        self.code_wash = wash;
        self
    }

    pub(super) fn has_elements(&self) -> bool {
        self.items
            .iter()
            .any(|item| matches!(item, InlineFlowItem::Element { .. }))
    }

    pub(super) fn render_links(
        mut self,
        renderer: Option<&Arc<super::text_view::LinkRendererFn>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let Some(renderer) = renderer else {
            return self;
        };
        let mut items = Vec::new();
        for item in self.items {
            let InlineFlowItem::Text {
                state,
                text,
                links,
                highlights,
            } = item
            else {
                items.push(item);
                continue;
            };
            let mut replacements = Vec::new();
            for (range, link) in &linked_runs(&links) {
                if replacements
                    .last()
                    .is_some_and(|(prior, _, _): &(Range<usize>, _, _)| prior.end > range.start)
                {
                    continue;
                }
                if let Some((size, element)) = renderer(
                    &link.url,
                    &text[range.clone()].to_owned().into(),
                    window,
                    cx,
                ) {
                    replacements.push((range.clone(), size, element));
                }
            }
            state.lock().unwrap().fragments.clear();
            if replacements.is_empty() {
                items.push(InlineFlowItem::Text {
                    state,
                    text,
                    links,
                    highlights,
                });
                continue;
            }
            let fragment = |range: Range<usize>| {
                InlineState::fragment(&state, range.clone(), text[range].to_string().into())
            };
            let push_text = |items: &mut Vec<InlineFlowItem>, range: Range<usize>| {
                if range.is_empty() {
                    return;
                }
                items.push(InlineFlowItem::Text {
                    state: fragment(range.clone()),
                    text: text[range.clone()].to_string().into(),
                    links: slice_ranges(&links, range.start, range.end, |r, l| (r, l.clone())),
                    highlights: slice_ranges(&highlights, range.start, range.end, |r, h| (r, *h)),
                });
            };
            let mut start = 0;
            for (range, size, element) in replacements {
                push_text(&mut items, start..range.start);
                items.push(InlineFlowItem::Element {
                    element: Some(element),
                    size,
                    state: fragment(range.clone()),
                });
                start = range.end;
            }
            push_text(&mut items, start..text.len());
        }
        self.items = items;
        self
    }

    fn image_element(
        ix: usize,
        url: &SharedUri,
        link: &Option<LinkMark>,
        _title: &str,
        size: Size<Pixels>,
        link_click_handler: Option<Arc<LinkClickHandlerFn>>,
    ) -> AnyElement {
        img(image_source(url))
            .id(ix)
            .object_fit(ObjectFit::Contain)
            .max_w(relative(1.))
            .w(size.width)
            .h(size.height)
            .when_some(link.clone(), |this, link| {
                let aux_link = link.clone();
                let aux_link_click_handler = link_click_handler.clone();
                this.cursor_pointer()
                    .on_click(move |event, window, cx| {
                        crate::TextSelection::end(window, cx);
                        cx.stop_propagation();
                        handle_link_click(
                            &link_click_handler,
                            link.url.clone(),
                            event.clone(),
                            window,
                            cx,
                        );
                    })
                    .on_aux_click(move |event, window, cx| {
                        crate::TextSelection::end(window, cx);
                        cx.stop_propagation();
                        handle_link_click(
                            &aux_link_click_handler,
                            aux_link.url.clone(),
                            event.clone(),
                            window,
                            cx,
                        );
                    })
            })
            .into_any_element()
    }
}

impl IntoElement for InlineFlow {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for InlineFlow {
    type RequestLayoutState = InlineFlowLayoutState;
    type PrepaintState = Vec<AnyElement>;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let measure_items = self.items.iter().map(MeasureItem::from).collect::<Vec<_>>();
        let line_height = window.line_height();
        let rem_size = window.rem_size();
        let image_sizes = measure_items
            .iter()
            .enumerate()
            .map(|(ix, item)| match item {
                MeasureItem::Image { url, width, height } => Some(measure_image_size(
                    ix,
                    url,
                    *width,
                    *height,
                    line_height,
                    rem_size,
                    window,
                    cx,
                )),
                MeasureItem::Element { size } => Some(*size),
                MeasureItem::Text { .. } => None,
            })
            .collect::<Vec<_>>();
        let layout_state = InlineFlowLayoutState::default();
        let layout_ref = layout_state.layout.clone();
        let code_font = self.code_font.clone();
        let code_pad = self.code_wash.map_or(Pixels::ZERO, |wash| wash.pad);
        // The measure closure runs during layout computation, outside this
        // element's text-style stack: capture the inherited style here.
        let text_style = window.text_style();

        let layout_id = window.request_measured_layout(Default::default(), {
            move |known_dimensions, available_space, window, _cx| {
                let wrap_width = if text_style.white_space == WhiteSpace::Normal {
                    known_dimensions.width.or(match available_space.width {
                        AvailableSpace::Definite(width) => Some(width),
                        _ => None,
                    })
                } else {
                    None
                };
                // One draw asks for the same width several times.
                if let Ok(state) = layout_ref.lock()
                    && let Some(layout) = &*state
                    && layout.wrap_width == wrap_width
                {
                    return layout.size;
                }
                let mut image_sizes = image_sizes.clone();
                if let Some(width) = wrap_width {
                    for (item, size) in measure_items.iter().zip(&mut image_sizes) {
                        if matches!(item, MeasureItem::Element { .. }) {
                            if let Some(size) = size {
                                size.width = size.width.min(width);
                            }
                        }
                    }
                }
                let layout = window.with_rem_size(Some(rem_size), |window| {
                    FlowMeasure {
                        items: &measure_items,
                        image_sizes: &image_sizes,
                        text_style: &text_style,
                        code_font: code_font.as_ref(),
                        code_pad,
                    }
                    .layout(wrap_width, window)
                });
                let size = layout.size;
                if let Ok(mut state) = layout_ref.lock() {
                    *state = Some(layout);
                }
                size
            }
        });

        (layout_id, layout_state)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let fragments = request_layout
            .layout
            .lock()
            .ok()
            .and_then(|layout| layout.as_ref().map(|layout| layout.fragments.clone()))
            .unwrap_or_default();
        let mut elements = Vec::with_capacity(fragments.len());
        for item in &self.items {
            if let InlineFlowItem::Text { state, .. } = item {
                state.lock().unwrap().fragments.clear();
            }
        }

        for fragment in fragments {
            match fragment {
                PositionedFragment::Text {
                    item_ix,
                    origin,
                    size: fragment_size,
                    source_range,
                    text,
                    links,
                    highlights,
                    ..
                } => {
                    let state = match &self.items[item_ix] {
                        InlineFlowItem::Text {
                            state,
                            text: source,
                            ..
                        } if source_range == (0..source.len()) => state.clone(),
                        InlineFlowItem::Text { state, .. } => {
                            InlineState::fragment(state, source_range.clone(), text.clone())
                        }
                        _ => unreachable!("text fragment belongs to text item"),
                    };
                    if let Ok(mut state) = state.lock() {
                        state.set_text(text);
                    }

                    let mut element = Inline::new(
                        elements.len(),
                        state,
                        links,
                        highlights,
                        self.link_click_handler.clone(),
                    )
                    .code_style(self.code_font.clone(), self.code_wash)
                    .into_any_element();
                    element.prepaint_as_root(
                        bounds.origin + origin,
                        size(
                            AvailableSpace::Definite(fragment_size.width),
                            AvailableSpace::Definite(fragment_size.height),
                        ),
                        window,
                        cx,
                    );
                    elements.push(element);
                }
                PositionedFragment::Image {
                    item_ix,
                    origin,
                    size: fragment_size,
                } => {
                    let mut element = match &mut self.items[item_ix] {
                        InlineFlowItem::Image {
                            url, link, title, ..
                        } => Self::image_element(
                            elements.len(),
                            url,
                            link,
                            title.as_str(),
                            fragment_size,
                            self.link_click_handler.clone(),
                        ),
                        InlineFlowItem::Element { element, state, .. } => {
                            let Some(element) = element.take() else {
                                continue;
                            };
                            let state = state.clone();
                            // A selection crossing the card copies its original link label/source.
                            gpui::div()
                                .id(("inline-link", item_ix))
                                .relative()
                                .w(fragment_size.width)
                                .h(fragment_size.height)
                                .child(element)
                                .child(
                                    gpui::canvas(
                                        |_, _, _| {},
                                        move |bounds, _, window, cx| {
                                            paint_card_find(&state, bounds, window, cx);
                                            let projection = InlineSelectionProjection::atomic(
                                                state.clone(),
                                                bounds,
                                            );
                                            let Some(view) =
                                                GlobalState::global(cx).text_view_state().cloned()
                                            else {
                                                if let Ok(mut state) = state.lock() {
                                                    state.selection = None;
                                                }
                                                return;
                                            };
                                            let (
                                                is_selectable,
                                                is_all_selected,
                                                document_range,
                                                points,
                                                ordinal,
                                            ) = {
                                                let view = view.read(cx);
                                                (
                                                    view.is_selectable(),
                                                    view.is_all_selected(),
                                                    view.selection_adapter.document_range(cx),
                                                    view.selection_adapter.selection_points(cx),
                                                    view.selection_adapter
                                                        .document_ordinal_for_source(
                                                            projection.source_root(),
                                                        ),
                                                )
                                            };
                                            if !is_selectable {
                                                if let Ok(mut state) = state.lock() {
                                                    state.selection = None;
                                                }
                                                return;
                                            }

                                            if is_all_selected {
                                                if let Ok(mut state) = state.lock() {
                                                    state.selection =
                                                        Some((0..state.text.len()).into());
                                                }
                                            } else if let Some(range) = document_range {
                                                projection.project_document_range(ordinal, range);
                                            } else if let Some((anchor, cursor)) = points {
                                                projection.project(anchor, cursor);
                                            } else if let Ok(mut state) = state.lock() {
                                                state.selection = None;
                                            }
                                            projection.record_retained_atomic(&view.read(cx).selection_adapter.handle(), ordinal, cx);
                                            view.update(cx, |view, _| {
                                                view.selection_adapter
                                                    .register_projection(projection)
                                            });
                                        },
                                    )
                                    .absolute()
                                    .inset_0(),
                                )
                                .into_any_element()
                        }
                        _ => continue,
                    };
                    element.prepaint_as_root(
                        bounds.origin + origin,
                        size(
                            AvailableSpace::Definite(fragment_size.width),
                            AvailableSpace::Definite(fragment_size.height),
                        ),
                        window,
                        cx,
                    );
                    elements.push(element);
                }
            }
        }

        elements
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        for element in prepaint {
            element.paint(window, cx);
        }
    }
}

/// Ferrite: a find's occurrences in an inline card's label (its slice of
/// the source run) wash the whole card, over it: the card paints its own
/// ground. The label counts like the text around it, so it is marked too.
fn paint_card_find(
    state: &Arc<Mutex<InlineState>>,
    bounds: Bounds<Pixels>,
    window: &mut Window,
    cx: &App,
) {
    let Some(view) = GlobalState::global(cx).text_view_state() else {
        return;
    };
    let view = view.read(cx);
    if view.find.is_none() {
        return;
    }
    let (root, offset) = InlineState::source_metadata(state);
    let Some(len) = state.lock().ok().map(|state| state.text.len()) else {
        return;
    };
    let Some(source) = root
        .upgrade()
        .and_then(|root| root.try_lock().ok().map(|root| root.text.clone()))
    else {
        return;
    };
    super::find::paint_marks(
        view,
        root.as_ptr() as usize,
        &source,
        offset..offset + len,
        bounds,
        |_| vec![bounds],
        window,
    );
}

impl From<&InlineFlowItem> for MeasureItem {
    fn from(item: &InlineFlowItem) -> Self {
        match item {
            InlineFlowItem::Element { size, .. } => MeasureItem::Element { size: *size },
            InlineFlowItem::Text {
                state: _,
                text,
                links,
                highlights,
                ..
            } => MeasureItem::Text {
                text: text.clone(),
                links: links.clone(),
                highlights: highlights.clone(),
            },
            InlineFlowItem::Image {
                url, width, height, ..
            } => MeasureItem::Image {
                url: url.clone(),
                width: *width,
                height: *height,
            },
        }
    }
}

impl MeasureItem {
    fn len(&self) -> usize {
        match self {
            MeasureItem::Text { text, .. } => text.len(),
            MeasureItem::Image { .. } | MeasureItem::Element { .. } => IMAGE_LEN,
        }
    }
}

/// What a flow's lines are measured by. A line is wrapped at the width of the
/// fragments it is drawn as (`line_fragments`), so it is never drawn wider
/// than the column it was wrapped in.
struct FlowMeasure<'a> {
    items: &'a [MeasureItem],
    image_sizes: &'a [Option<Size<Pixels>>],
    text_style: &'a TextStyle,
    code_font: Option<&'a SharedString>,
    code_pad: Pixels,
}

/// Where a line may end, in the order a line looks for one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum BreakKind {
    Word,
    /// Beside punctuation in a code word, for one wider than the column.
    CodeWord,
    /// Between any two characters, for a word wider than the column.
    Anywhere,
}

/// A place a line may end and the next one start.
struct Break {
    kind: BreakKind,
    at: usize,
    /// Where the line that ends here stops drawing: the spaces of the prose
    /// after it hang past the column.
    ink_end: usize,
    /// About how far into the unwrapped line the next line starts, and this
    /// one stops drawing: where to look for a line's end, not whether it fits.
    x: Pixels,
    ink_x: Pixels,
}

/// The breaks of one unwrapped line, collected character by character.
struct Breaks {
    found: Vec<Break>,
    prev: Option<char>,
    prev_hangs: bool,
    ink_started: bool,
    ink_end: usize,
    ink_x: Pixels,
}

impl Breaks {
    /// An element, as the character before the one after it.
    const ELEMENT: char = '\u{fffc}';

    fn new(start: usize) -> Self {
        Self {
            found: vec![Break {
                kind: BreakKind::Word,
                at: start,
                ink_end: start,
                x: Pixels::ZERO,
                ink_x: Pixels::ZERO,
            }],
            prev: None,
            prev_hangs: false,
            ink_started: false,
            ink_end: start,
            ink_x: Pixels::ZERO,
        }
    }

    /// `c`, drawn from `x`, is at `at`.
    fn push(&mut self, c: char, in_code: bool, at: usize, x: Pixels) {
        let after_space = self.prev == Some(' ');
        let kind = if !self.ink_started || c == ' ' {
            BreakKind::Anywhere
        } else if c == Self::ELEMENT || LineWrapper::is_word_char(c) {
            if after_space {
                BreakKind::Word
            } else {
                BreakKind::Anywhere
            }
        } else if in_code && !after_space {
            BreakKind::CodeWord
        } else {
            BreakKind::Word
        };
        self.push_break(kind, at, x);
        self.prev = Some(c);
        self.prev_hangs = c == ' ' && !in_code;
        self.ink_started |= c != ' ';
    }

    fn push_break(&mut self, kind: BreakKind, at: usize, x: Pixels) {
        if !self.prev_hangs {
            self.ink_end = at;
            self.ink_x = x;
        }
        if self.prev.is_some() {
            self.found.push(Break {
                kind,
                at,
                ink_end: self.ink_end,
                x,
                ink_x: self.ink_x,
            });
        }
    }

    fn end(mut self, at: usize, x: Pixels) -> Vec<Break> {
        self.push_break(BreakKind::Word, at, x);
        self.found
    }
}

impl FlowMeasure<'_> {
    fn layout(&self, wrap_width: Option<Pixels>, window: &mut Window) -> InlineFlowLayout {
        if self.items.iter().all(|item| item.len() == 0) {
            return InlineFlowLayout::default();
        }
        let line_height = self
            .text_style
            .line_height_in_pixels(window.rem_size());
        let mut fragments = Vec::new();
        let mut max_width = Pixels::ZERO;
        let mut y = Pixels::ZERO;

        for line_range in self.line_ranges(wrap_width, window) {
            let line_fragments = self.line_fragments(line_range, window);
            let actual_line_height = line_fragments
                .iter()
                .fold(line_height, |height, fragment| {
                    height.max(fragment.size.height)
                });
            let mut x = Pixels::ZERO;
            for fragment in line_fragments {
                let origin = point(x, y + (actual_line_height - fragment.size.height) / 2.);
                x += fragment.size.width;
                fragments.push(match fragment.kind {
                    LineFragmentKind::Text {
                        text,
                        links,
                        highlights,
                    } => PositionedFragment::Text {
                        item_ix: fragment.item_ix,
                        origin,
                        size: fragment.size,
                        source_range: fragment.source_range,
                        text,
                        links,
                        highlights,
                    },
                    LineFragmentKind::Image => PositionedFragment::Image {
                        item_ix: fragment.item_ix,
                        origin,
                        size: fragment.size,
                    },
                });
            }
            max_width = max_width.max(x);
            y += actual_line_height;
        }

        InlineFlowLayout {
            wrap_width,
            fragments,
            size: size(max_width, y),
        }
    }

    /// The items `range` reaches, each with where it starts and its own part
    /// of `range`.
    fn items_in(
        &self,
        range: Range<usize>,
    ) -> impl Iterator<Item = (usize, &MeasureItem, usize, Range<usize>)> {
        let mut item_end = 0;
        self.items
            .iter()
            .enumerate()
            .filter_map(move |(item_ix, item)| {
                let item_start = item_end;
                item_end += item.len();
                let start = range.start.max(item_start);
                let end = range.end.min(item_end);
                (start < end).then(|| {
                    let local = start - item_start..end - item_start;
                    (item_ix, item, item_start, local)
                })
            })
    }

    /// The pieces `range` is drawn as when it is one line.
    fn line_fragments(&self, range: Range<usize>, window: &mut Window) -> Vec<LineFragmentLayout> {
        let line_height = self
            .text_style
            .line_height_in_pixels(window.rem_size());
        self.items_in(range)
            .map(|(item_ix, item, _, local)| match item {
                MeasureItem::Text {
                    text,
                    links,
                    highlights,
                } => {
                    let text = SharedString::from(text[local.clone()].to_string());
                    let highlights =
                        slice_ranges(highlights, local.start, local.end, |range, style| {
                            (range, *style)
                        });
                    let links = slice_ranges(links, local.start, local.end, |range, link| {
                        (range, link.clone())
                    });
                    let width = self.shaped_width(text.clone(), &highlights, window);
                    LineFragmentLayout {
                        item_ix,
                        size: size(layout_unit(width), line_height),
                        kind: LineFragmentKind::Text {
                            text,
                            links,
                            highlights,
                        },
                        source_range: local,
                    }
                }
                MeasureItem::Image { .. } | MeasureItem::Element { .. } => {
                    let element = self.element_size(item_ix);
                    LineFragmentLayout {
                        item_ix,
                        size: size(layout_unit(element.width), element.height),
                        kind: LineFragmentKind::Image,
                        source_range: local,
                    }
                }
            })
            .collect()
    }

    fn line_width(&self, range: Range<usize>, window: &mut Window) -> Pixels {
        self.line_fragments(range, window)
            .iter()
            .fold(Pixels::ZERO, |width, fragment| width + fragment.size.width)
    }

    fn element_size(&self, item_ix: usize) -> Size<Pixels> {
        self.image_sizes[item_ix].expect("an element is measured before it is laid out")
    }

    fn shaped_runs(&self, text: &str, highlights: &[(Range<usize>, HighlightStyle)]) -> ShapedRuns {
        shaped_runs(
            text,
            highlights,
            self.text_style,
            self.code_font,
            self.code_pad,
        )
    }

    /// The width of `text` shaped as its `Inline` shapes it, unwrapped.
    fn shaped_width(
        &self,
        text: SharedString,
        highlights: &[(Range<usize>, HighlightStyle)],
        window: &mut Window,
    ) -> Pixels {
        let shaped = self.shaped_runs(&text, highlights);
        window
            .text_system()
            .shape_text_padded(
                text,
                self.text_style.font_size.to_pixels(window.rem_size()),
                &shaped.runs,
                &shaped.pads,
                None,
                TextWrap::Greedy,
                None,
            )
            .ok()
            .and_then(|lines| lines.first().map(|line| line.width()))
            .unwrap_or_default()
    }

    fn line_ranges(&self, wrap_width: Option<Pixels>, window: &mut Window) -> Vec<Range<usize>> {
        let mut hard_lines = Vec::new();
        let mut line_start = 0;
        let mut item_start = 0;
        for item in self.items {
            if let MeasureItem::Text { text, .. } = item {
                for (newline, _) in text.match_indices('\n') {
                    let newline = item_start + newline;
                    hard_lines.push(line_start..newline);
                    line_start = newline + 1;
                }
            }
            item_start += item.len();
        }
        hard_lines.push(line_start..item_start);

        let Some(wrap_width) = wrap_width else {
            return hard_lines;
        };
        let mut ranges = Vec::new();
        for hard_line in hard_lines {
            if hard_line.is_empty() {
                ranges.push(hard_line);
            } else {
                self.wrap(hard_line, wrap_width, window, &mut ranges);
            }
        }
        ranges
    }

    /// Break `hard_line` into the longest lines that fit `wrap_width`.
    fn wrap(
        &self,
        hard_line: Range<usize>,
        wrap_width: Pixels,
        window: &mut Window,
        ranges: &mut Vec<Range<usize>>,
    ) {
        let breaks = self.breaks(hard_line, window);
        // A column sized to its text may lose a layout unit to rounding.
        let wrap_width = wrap_width + LAYOUT_UNIT;
        let mut at = 0;
        while at + 1 < breaks.len() {
            let start = &breaks[at];
            let mut last_fit = |kind| {
                let column = start.x + wrap_width;
                let ends = (at + 1..breaks.len())
                    .take_while(|&end| breaks[end].ink_x <= column + wrap_width)
                    .filter(|&end| breaks[end].kind <= kind)
                    .collect::<Vec<_>>();
                let guess = ends.partition_point(|&end| breaks[end].ink_x <= column);
                last_fitting(ends.len(), guess.saturating_sub(1), |ix| {
                    let ink = start.at..breaks[ends[ix]].ink_end.max(start.at);
                    self.line_width(ink, window) <= wrap_width
                })
                .map(|ix| ends[ix])
            };
            let end = last_fit(BreakKind::Word)
                .or_else(|| last_fit(BreakKind::CodeWord))
                .or_else(|| last_fit(BreakKind::Anywhere))
                .unwrap_or(at + 1);
            ranges.push(start.at..breaks[end].at);
            at = end;
        }
    }

    /// Every place `hard_line` may break, from its start to its end. Its `x`s
    /// add up each character's own width, so that a word streamed into a long
    /// line shapes none of the text before it.
    fn breaks(&self, hard_line: Range<usize>, window: &mut Window) -> Vec<Break> {
        let font_size = self.text_style.font_size.to_pixels(window.rem_size());
        let mut breaks = Breaks::new(hard_line.start);
        let mut x = Pixels::ZERO;
        for (item_ix, item, item_start, local) in self.items_in(hard_line.clone()) {
            let MeasureItem::Text {
                text, highlights, ..
            } = item
            else {
                breaks.push(Breaks::ELEMENT, false, item_start, x);
                x += self.element_size(item_ix).width;
                continue;
            };
            let text = &text[local.clone()];
            let highlights = slice_ranges(highlights, local.start, local.end, |range, style| {
                (range, *style)
            });
            let mut code = highlights
                .iter()
                .filter(|(_, style)| style.fade_out == crate::text::style::INLINE_CODE_MARK)
                .map(|(range, _)| range)
                .peekable();
            let mut chars = text.char_indices().peekable();
            let mut run_end = 0;
            for run in self.shaped_runs(text, &highlights).runs {
                run_end += run.len;
                let mut face = window.text_system().line_wrapper(run.font, font_size);
                while let Some((ix, c)) = chars.next_if(|(ix, _)| *ix < run_end) {
                    while code.next_if(|code| code.end <= ix).is_some() {
                        x += self.code_pad;
                    }
                    if code.peek().is_some_and(|code| code.start == ix) {
                        x += self.code_pad;
                    }
                    let in_code = code.peek().is_some_and(|code| code.start <= ix);
                    breaks.push(c, in_code, item_start + local.start + ix, x);
                    x += face.width_for_char(c);
                }
            }
            x += self.code_pad * code.count() as f32;
        }
        breaks.end(hard_line.end, x)
    }
}

/// The last of `0..len` that `fits`. All before it must fit too. The nearer
/// it is to `guess`, the fewer are tried.
fn last_fitting(len: usize, guess: usize, mut fits: impl FnMut(usize) -> bool) -> Option<usize> {
    let mut open = 0..len;
    let mut next = guess;
    let mut step = 1;
    while !open.is_empty() {
        if !open.contains(&next) {
            next = open.start + open.len() / 2;
        }
        if fits(next) {
            open.start = next + 1;
            next += step;
        } else {
            open.end = next;
            next = next.saturating_sub(step);
        }
        step *= 2;
    }
    open.start.checked_sub(1)
}

/// The step a browser lays an inline box out in, 1/64px.
const LAYOUT_UNIT: Pixels = px(1. / 64.);

/// A fragment's advance as a browser lays an inline box out: its width
/// rounded up to the layout unit (Ferrite: the next fragment starts where
/// the browser's would).
fn layout_unit(width: Pixels) -> Pixels {
    LAYOUT_UNIT * (width / LAYOUT_UNIT).ceil()
}

#[allow(clippy::too_many_arguments)]
fn measure_image_size(
    ix: usize,
    url: &SharedUri,
    width: Option<DefiniteLength>,
    height: Option<DefiniteLength>,
    line_height: Pixels,
    rem_size: Pixels,
    window: &mut Window,
    cx: &mut App,
) -> Size<Pixels> {
    let intrinsic_size = if width.is_some() && height.is_some() {
        None
    } else {
        intrinsic_image_size(ix, url, width, height, window, cx)
    };
    image_size(width, height, intrinsic_size, line_height, rem_size)
}

fn intrinsic_image_size(
    ix: usize,
    url: &SharedUri,
    width: Option<DefiniteLength>,
    height: Option<DefiniteLength>,
    window: &mut Window,
    cx: &mut App,
) -> Option<Size<Pixels>> {
    let mut element = img(image_source(url))
        .id(ix)
        .object_fit(ObjectFit::Contain)
        .max_w(relative(1.))
        .when_some(width, |this, width| this.w(width))
        .when_some(height, |this, height| this.h(height))
        .into_any_element();
    let measured_size = element.layout_as_root(AvailableSpace::min_size(), window, cx);

    if measured_size.width <= Pixels::ZERO || measured_size.height <= Pixels::ZERO {
        None
    } else {
        Some(measured_size)
    }
}

fn image_size(
    width: Option<DefiniteLength>,
    height: Option<DefiniteLength>,
    intrinsic_size: Option<Size<Pixels>>,
    line_height: Pixels,
    rem_size: Pixels,
) -> Size<Pixels> {
    let base_size = AbsoluteLength::Pixels(line_height);
    match (width, height) {
        (Some(width), Some(height)) => size(
            width.to_pixels(base_size, rem_size),
            height.to_pixels(base_size, rem_size),
        ),
        (Some(width), None) => {
            let width = width.to_pixels(base_size, rem_size);
            let height = intrinsic_size
                .and_then(|intrinsic_size| {
                    (intrinsic_size.width > Pixels::ZERO && intrinsic_size.height > Pixels::ZERO)
                        .then(|| width * (intrinsic_size.height / intrinsic_size.width))
                })
                .unwrap_or(line_height);
            size(width, height)
        }
        (None, Some(height)) => {
            let height = height.to_pixels(base_size, rem_size);
            let width = intrinsic_size
                .and_then(|intrinsic_size| {
                    (intrinsic_size.width > Pixels::ZERO && intrinsic_size.height > Pixels::ZERO)
                        .then(|| height * (intrinsic_size.width / intrinsic_size.height))
                })
                .unwrap_or(height);
            size(width, height)
        }
        (None, None) => inline_image_size_for_line(intrinsic_size, line_height),
    }
}

fn inline_image_size_for_line(
    intrinsic_size: Option<Size<Pixels>>,
    line_height: Pixels,
) -> Size<Pixels> {
    let height = line_height * 0.75;
    let aspect_ratio = intrinsic_size
        .and_then(|intrinsic_size| {
            (intrinsic_size.width > Pixels::ZERO && intrinsic_size.height > Pixels::ZERO)
                .then(|| intrinsic_size.width / intrinsic_size.height)
        })
        .unwrap_or(1.);

    size((height * aspect_ratio).max(px(1.)), height.max(px(1.)))
}

fn slice_ranges<T, U>(
    ranges: &[(Range<usize>, T)],
    start: usize,
    end: usize,
    map: impl Fn(Range<usize>, &T) -> U,
) -> Vec<U> {
    ranges
        .iter()
        .filter_map(|(range, value)| {
            let clipped_start = range.start.max(start);
            let clipped_end = range.end.min(end);
            (clipped_start < clipped_end)
                .then(|| map((clipped_start - start)..(clipped_end - start), value))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_that_fits_is_found_from_any_guess_in_few_tries() {
        for len in 0..200 {
            for fitting in 0..=len {
                for guess in 0..len.max(1) {
                    let mut tries = 0;
                    let last = super::last_fitting(len, guess, |ix| {
                        tries += 1;
                        ix < fitting
                    });
                    assert_eq!(last, fitting.checked_sub(1));
                    let near = last.is_some_and(|last| last.abs_diff(guess) <= 1);
                    let most = if near { 4 } else { 16 };
                    assert!(tries <= most, "{tries} tries: {fitting} of {len} from {guess}");
                }
            }
        }
    }

    #[test]
    fn inline_image_without_explicit_size_scales_intrinsic_ratio_to_line_height() {
        let line_height = px(20.);
        let intrinsic_size = size(px(160.), px(40.));

        let measured = inline_image_size_for_line(Some(intrinsic_size), line_height);

        assert_eq!(measured, size(px(60.), px(15.)));
    }

    #[test]
    fn inline_image_without_intrinsic_size_uses_compact_square_fallback() {
        let measured = inline_image_size_for_line(None, px(20.));

        assert_eq!(measured, size(px(15.), px(15.)));
    }
}
