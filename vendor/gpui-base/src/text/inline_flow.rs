use std::{
    ops::Range,
    sync::{Arc, Mutex},
};

use gpui::{
    AbsoluteLength, AnyElement, App, AvailableSpace, Bounds, DefiniteLength, Element, ElementId,
    GlobalElementId, HighlightStyle, InspectorElementId, InteractiveElement as _, IntoElement,
    LayoutId, LineFragment as WrapLineFragment, ObjectFit, ParentElement as _, Pixels, ShapedLine,
    SharedString, SharedUri, Size, StatefulInteractiveElement as _, Styled, StyledImage as _,
    TextRun, TextStyle, WhiteSpace, Window, img, point, prelude::FluentBuilder as _, px, relative,
    size,
};

use crate::{
    GlobalState,
    text::{
        inline::InlineSelectionProjection,
        text_view::{LinkClickHandlerFn, handle_link_click},
    },
};

use super::{
    inline::{Inline, InlineState},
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
            let mut linked_runs: Vec<(Range<usize>, LinkMark)> = Vec::new();
            for (range, link) in &links {
                if let Some((prior, mark)) = linked_runs.last_mut() {
                    if prior.end == range.start && mark == link {
                        prior.end = range.end;
                        continue;
                    }
                }
                linked_runs.push((range.clone(), link.clone()));
            }
            for (range, link) in &linked_runs {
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
                    layout_flow(
                        &measure_items,
                        &image_sizes,
                        &text_style,
                        wrap_width,
                        code_font.as_ref(),
                        code_pad,
                        window,
                    )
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
                                            projection.paint_retained_atomic(&view.read(cx).selection_adapter.handle(), ordinal, window, cx);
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

fn layout_flow(
    items: &[MeasureItem],
    image_sizes: &[Option<Size<Pixels>>],
    text_style: &TextStyle,
    wrap_width: Option<Pixels>,
    code_font: Option<&SharedString>,
    code_pad: Pixels,
    window: &mut Window,
) -> InlineFlowLayout {
    let rem_size = window.rem_size();
    // Ferrite's patch: the line height on the device pixel, as `StyledText`
    // sets its lines; upstream rounds it to the logical pixel.
    let line_height = window.pixel_snap(text_style.line_height_in_pixels(rem_size));
    let total_len = items.iter().map(MeasureItem::len).sum::<usize>();
    if total_len == 0 {
        return InlineFlowLayout::default();
    }

    let line_ranges = line_ranges(
        items,
        image_sizes,
        text_style,
        wrap_width,
        code_font,
        code_pad,
        window,
    );
    let font_size = text_style.font_size.to_pixels(rem_size);
    let mut fragments = Vec::new();
    let mut max_width = Pixels::ZERO;
    let mut y = Pixels::ZERO;

    for line_range in line_ranges {
        let mut line_fragments = Vec::new();
        let mut line_width = Pixels::ZERO;
        let mut actual_line_height = line_height;
        let mut item_start = 0;

        for (item_ix, item) in items.iter().enumerate() {
            let item_end = item_start + item.len();
            if item_end <= line_range.start {
                item_start = item_end;
                continue;
            }
            if item_start >= line_range.end {
                break;
            }

            match item {
                MeasureItem::Text {
                    text,
                    links,
                    highlights,
                } => {
                    let local_start = line_range.start.max(item_start) - item_start;
                    let local_end = line_range.end.min(item_end) - item_start;
                    if local_start < local_end {
                        let subtext = SharedString::from(text[local_start..local_end].to_string());
                        let highlights =
                            slice_ranges(highlights, local_start, local_end, |range, style| {
                                (range, *style)
                            });
                        let links = slice_ranges(links, local_start, local_end, |range, link| {
                            (range, link.clone())
                        });
                        let runs = runs_for_highlights(
                            &subtext,
                            text_style,
                            highlights.clone(),
                            code_font,
                        );
                        let shaped_line = shape_line(subtext.clone(), font_size, &runs, window);
                        // Each code run in the fragment lays its padding
                        // out either side, as its `Inline` will.
                        let pads = highlights
                            .iter()
                            .filter(|(_, style)| is_code(style))
                            .count() as f32;
                        let width = layout_unit(shaped_line.width() + code_pad * 2. * pads);
                        line_width += width;
                        line_fragments.push(LineFragmentLayout {
                            item_ix,
                            kind: LineFragmentKind::Text {
                                text: subtext,
                                links,
                                highlights,
                            },
                            size: size(width, line_height),
                            source_range: local_start..local_end,
                        });
                    }
                }
                MeasureItem::Image { .. } | MeasureItem::Element { .. } => {
                    if line_range.start <= item_start && item_end <= line_range.end {
                        let mut size = image_sizes[item_ix]
                            .expect("image size should be measured before layout");
                        size.width = layout_unit(size.width);
                        line_width += size.width;
                        actual_line_height = actual_line_height.max(size.height);
                        line_fragments.push(LineFragmentLayout {
                            item_ix,
                            kind: LineFragmentKind::Image,
                            size,
                            source_range: 0..IMAGE_LEN,
                        });
                    }
                }
            }

            item_start = item_end;
        }

        let mut x = Pixels::ZERO;
        for fragment in line_fragments {
            let origin = point(x, y + (actual_line_height - fragment.size.height) / 2.);
            let positioned = match fragment.kind {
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
            };
            x += fragment.size.width;
            fragments.push(positioned);
        }

        max_width = max_width.max(line_width);
        y += actual_line_height;
    }

    InlineFlowLayout {
        fragments,
        size: size(max_width, y),
    }
}

/// A fragment's advance as a browser lays an inline box out: its width
/// rounded up to the layout unit, 1/64px (Ferrite: the next fragment
/// starts where the browser's would).
fn layout_unit(width: Pixels) -> Pixels {
    px((f32::from(width) * 64.0).ceil() / 64.0)
}

/// Ferrite: whether a highlight marks inline code (`INLINE_CODE_MARK`).
fn is_code(style: &HighlightStyle) -> bool {
    style.fade_out == crate::text::style::INLINE_CODE_MARK
}

/// A text item's slice as wrap fragments: its text, with a zero-length
/// `code_pad` element either side of each code run in it. The wrapper
/// measures in the prose face alone, so each code word goes in as an
/// element of its width in the code face, and each code space as a prose
/// space plus the difference. A code word wider than the line stays text,
/// so the wrapper can still break inside it.
fn text_wrap_fragments<'a>(
    text: &'a str,
    highlights: &[(Range<usize>, HighlightStyle)],
    range: Range<usize>,
    code_pad: Pixels,
    code_width: &mut impl FnMut(&str, &HighlightStyle) -> Option<Pixels>,
    space_width: Pixels,
) -> Vec<WrapLineFragment<'a>> {
    let mut fragments = Vec::new();
    let mut at = range.start;
    for (code, style) in highlights.iter().filter(|(_, style)| is_code(style)) {
        if code.end < range.start || code.start > range.end {
            continue;
        }
        let start = code.start.max(range.start);
        let end = code.end.min(range.end);
        if start < at || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
            continue;
        }
        if at < start {
            fragments.push(WrapLineFragment::text(&text[at..start]));
        }
        if code_pad > Pixels::ZERO && code.start >= range.start {
            fragments.push(WrapLineFragment::element(code_pad, 0));
        }
        for piece in text[start..end].split_inclusive(' ') {
            let word = piece.trim_end_matches(' ');
            if !word.is_empty() {
                fragments.push(match code_width(word, style) {
                    Some(width) => WrapLineFragment::element(width, word.len()),
                    None => WrapLineFragment::text(word),
                });
            }
            for _ in word.len()..piece.len() {
                fragments.push(WrapLineFragment::text(" "));
                let width = code_width(" ", style).unwrap_or(space_width);
                fragments.push(WrapLineFragment::element(width - space_width, 0));
            }
        }
        if code_pad > Pixels::ZERO && code.end <= range.end {
            fragments.push(WrapLineFragment::element(code_pad, 0));
        }
        at = end;
    }
    if at < range.end {
        fragments.push(WrapLineFragment::text(&text[at..range.end]));
    }
    fragments
}

fn line_ranges(
    items: &[MeasureItem],
    image_sizes: &[Option<Size<Pixels>>],
    text_style: &TextStyle,
    wrap_width: Option<Pixels>,
    code_font: Option<&SharedString>,
    code_pad: Pixels,
    window: &mut Window,
) -> Vec<Range<usize>> {
    let total_len = items.iter().map(MeasureItem::len).sum::<usize>();
    let mut hard_lines = Vec::new();
    let mut line_start = 0;
    let mut item_start = 0;

    for item in items {
        if let MeasureItem::Text { text, .. } = item {
            for (newline, _) in text.match_indices('\n') {
                let newline = item_start + newline;
                hard_lines.push(line_start..newline);
                line_start = newline + 1;
            }
        }
        item_start += item.len();
    }
    hard_lines.push(line_start..total_len);

    let Some(wrap_width) = wrap_width else {
        return hard_lines;
    };
    let rem_size = window.rem_size();
    let font_size = text_style.font_size.to_pixels(rem_size);
    let mut wrapper = window
        .text_system()
        .line_wrapper(text_style.font(), font_size);
    let text_system = window.text_system().clone();
    let shaped_width = |text: &str, run: TextRun| {
        text_system
            .shape_line(SharedString::from(text.to_owned()), font_size, &[run], None)
            .width()
    };
    let space_width = shaped_width(" ", text_style.to_run(1));
    let mut code_width = |text: &str, highlight: &HighlightStyle| {
        let mut run = text_style.clone().highlight(*highlight).to_run(text.len());
        if let Some(family) = code_font {
            run.font.family = family.clone();
        }
        Some(shaped_width(text, run)).filter(|width| *width <= wrap_width)
    };
    let mut ranges = Vec::new();

    for hard_line in hard_lines {
        let mut item_start = 0;
        let wrap_fragments = items
            .iter()
            .enumerate()
            .flat_map(|(ix, item)| {
                let item_end = item_start + item.len();
                let fragments = if item_end <= hard_line.start || item_start >= hard_line.end {
                    Vec::new()
                } else {
                    match item {
                        MeasureItem::Text {
                            text, highlights, ..
                        } => {
                            let start = hard_line.start.max(item_start) - item_start;
                            let end = hard_line.end.min(item_end) - item_start;
                            if start < end {
                                text_wrap_fragments(
                                    text,
                                    highlights,
                                    start..end,
                                    code_pad,
                                    &mut code_width,
                                    space_width,
                                )
                            } else {
                                Vec::new()
                            }
                        }
                        MeasureItem::Image { .. } | MeasureItem::Element { .. } => {
                            if hard_line.start <= item_start && item_end <= hard_line.end {
                                vec![WrapLineFragment::element(
                                    image_sizes[ix]
                                        .expect("image size should be measured before wrapping")
                                        .width,
                                    IMAGE_LEN,
                                )]
                            } else {
                                Vec::new()
                            }
                        }
                    }
                };
                item_start = item_end;
                fragments
            })
            .collect::<Vec<_>>();

        let boundaries = wrapper
            .wrap_line(&wrap_fragments, wrap_width)
            .map(|boundary| hard_line.start + boundary.ix.min(hard_line.len()))
            .collect::<Vec<_>>();
        let mut start = hard_line.start;

        for end in boundaries {
            if start < end {
                ranges.push(start..end);
            }
            start = end;
        }

        if start < hard_line.end || hard_line.is_empty() {
            ranges.push(start..hard_line.end);
        }
    }

    ranges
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

fn runs_for_highlights(
    text: &str,
    default_style: &TextStyle,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    code_font: Option<&SharedString>,
) -> Vec<TextRun> {
    let mut runs = Vec::new();
    let mut ix = 0;

    for (range, highlight) in highlights {
        if !super::inline::highlight_fits(text, ix, &range) {
            continue;
        }
        if ix < range.start {
            runs.push(default_style.clone().to_run(range.start - ix));
        }
        let mut run = default_style
            .clone()
            .highlight(highlight)
            .to_run(range.len());
        // Ferrite: measure inline code in the family it paints in.
        if let Some(family) = code_font.filter(|_| {
            highlight.fade_out == crate::text::style::INLINE_CODE_MARK
        }) {
            run.font.family = family.clone();
        }
        runs.push(run);
        ix = range.end;
    }

    if ix < text.len() {
        runs.push(default_style.to_run(text.len() - ix));
    }

    runs
}

fn shape_line(
    text: SharedString,
    font_size: Pixels,
    runs: &[TextRun],
    window: &mut Window,
) -> ShapedLine {
    window.text_system().shape_line(text, font_size, runs, None)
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
