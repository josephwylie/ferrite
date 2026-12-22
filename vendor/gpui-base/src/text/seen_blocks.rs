//! Ferrite: a document builds the blocks on screen, not its whole length.
//!
//! A view as tall as its content stands whole inside its host's scroller, so
//! most of a long answer is off screen. [`Blocks`] remembers each block it
//! has painted: where the block's source is, the size it stood at, and what it
//! added to the counts that run through the document. A block that is
//! unchanged and off screen then stands as that size and those counts. A
//! block is built when it is new, was on screen in the last frame, has come
//! into view, or holds the keyboard's focus.

use std::{cell::RefCell, ops::Range, rc::Rc, sync::Arc};

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId,
    InspectorElementId, IntoElement, LayoutId, Pixels, Size, Style, TextStyle, WeakFocusHandle, Window, point,
    px, size,
};

use super::{
    document::NodeRenderOptions,
    node::{BlockNode, NodeContext, Span},
};
use crate::global_state::GlobalState;

/// What a block's text added to its view's running counts.
#[derive(Clone, Copy, Default)]
struct Counts {
    fresh: usize,
    sources: usize,
}

impl Counts {
    /// The painting view's counts so far.
    fn so_far(cx: &App) -> Self {
        let Some(view) = GlobalState::global(cx).text_view_state() else {
            return Self::default();
        };
        let view = view.read(cx);
        Self {
            fresh: view.fresh_tally.borrow().counted(),
            sources: view.selection_adapter.sources(),
        }
    }

    fn since(self, before: Self) -> Self {
        Self {
            fresh: self.fresh - before.fresh,
            sources: self.sources - before.sources,
        }
    }

    /// Count blocks that stand unpainted, so later text keeps its place.
    fn skip(blocks: &[Option<SeenBlock>], cx: &mut App) {
        let skipped = blocks.iter().flatten().fold(Self::default(), |sum, block| Self {
            fresh: sum.fresh + block.counts.fresh,
            sources: sum.sources + block.counts.sources,
        });
        if let Some(view) = GlobalState::global(cx).text_view_state().cloned() {
            view.update(cx, |view, _| {
                view.fresh_tally.borrow_mut().skip(skipped.fresh);
                view.selection_adapter.skip_sources(skipped.sources);
            });
        }
    }
}

/// A block as it last painted. A view's text only ever grows in place, so
/// the same span is the same source.
#[derive(Clone, Copy)]
struct SeenBlock {
    span: Span,
    is_last: bool,
    size: Size<Pixels>,
    /// On screen, or holding the focus: built again in the next frame.
    stays: bool,
    /// The last frame built it, so the focus may have moved into it since.
    built: bool,
    counts: Counts,
}

/// Everything but the source that a block's size and counts depend on.
#[derive(Clone, PartialEq)]
pub(super) struct SeenAs {
    /// Changes when the text is replaced or restyled.
    pub(super) revision: usize,
    /// Build every block, on screen or not.
    pub(super) whole: bool,
    pub(super) counts_fresh: bool,
    pub(super) counts_sources: bool,
}

#[derive(Clone, PartialEq)]
struct Setting {
    seen_as: SeenAs,
    space: Size<AvailableSpace>,
    text_style: TextStyle,
    rem_size: Pixels,
    scale_factor: f32,
}

#[derive(Default)]
pub(super) struct SeenBlocks {
    setting: Option<Setting>,
    width: Pixels,
    /// What held the focus as the last frame was built.
    focus: Option<WeakFocusHandle>,
    blocks: Vec<Option<SeenBlock>>,
}

/// A document's top-level blocks, one under the other.
pub(super) struct Blocks {
    pub(super) blocks: Arc<Vec<BlockNode>>,
    pub(super) node_cx: NodeContext,
    pub(super) seen: Rc<RefCell<SeenBlocks>>,
    pub(super) seen_as: SeenAs,
}

pub(super) enum Piece {
    Built(usize, AnyElement, LayoutId),
    Standing(Range<usize>, LayoutId),
}

impl Blocks {
    /// The first and last blocks that show anything.
    fn ends(&self) -> (Option<usize>, Option<usize>) {
        (
            self.blocks.iter().position(BlockNode::is_visible),
            self.blocks.iter().rposition(BlockNode::is_visible),
        )
    }

    fn build(
        &self,
        ix: usize,
        (first, last): (Option<usize>, Option<usize>),
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let options = NodeRenderOptions {
            ix,
            is_last: Some(ix) == last,
            after_sibling: first.is_some_and(|first| ix > first),
            ..Default::default()
        };
        self.blocks[ix].render_block(options, &self.node_cx, window, cx)
    }

    /// The span to know block `ix` by; `None` for one always built, because
    /// its height can change while nothing else does.
    fn known_by(&self, ix: usize) -> Option<Span> {
        let block = &self.blocks[ix];
        (!block.settles_late(&self.node_cx)).then(|| block.span())?
    }
}

impl IntoElement for Blocks {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Blocks {
    type RequestLayoutState = (LayoutId, Vec<Piece>);
    /// The blocks to paint, in order.
    type PrepaintState = Vec<(usize, AnyElement)>;

    fn id(&self) -> Option<ElementId> {
        Some("document".into())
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
        let setting = Setting {
            seen_as: self.seen_as.clone(),
            space: window.root_available_space(),
            text_style: window.text_style(),
            rem_size: window.rem_size(),
            scale_factor: window.scale_factor(),
        };
        let ends = self.ends();
        let focus = window.focused(cx).map(|focus| focus.downgrade());
        let standing: Vec<Option<Size<Pixels>>> = {
            let mut seen = self.seen.borrow_mut();
            if seen.setting.as_ref() != Some(&setting) {
                seen.setting = Some(setting);
                seen.blocks.clear();
            }
            seen.blocks.resize(self.blocks.len(), None);
            let focus_moved = seen.focus != focus;
            seen.focus = focus;
            seen.blocks
                .iter()
                .enumerate()
                .map(|(ix, block)| {
                    let block = block.as_ref().filter(|block| {
                        !self.seen_as.whole
                            && !block.stays
                            && !(focus_moved && block.built)
                            && self.blocks[ix].span() == Some(block.span)
                            && block.is_last == (Some(ix) == ends.1)
                    })?;
                    Some(block.size)
                })
                .collect()
        };

        let mut pieces = Vec::new();
        let mut ix = 0;
        while ix < standing.len() {
            let start = ix;
            let mut stands = Size::<Pixels>::default();
            while let Some(Some(block)) = standing.get(ix) {
                stands.width = stands.width.max(block.width);
                stands.height += block.height;
                ix += 1;
            }
            if ix > start {
                // As words do, it asks a host that fits its text for the width
                // it had, and takes less where there is less.
                let layout =
                    window.request_measured_layout(Style::default(), move |_, space, _, _| {
                        let width = match space.width {
                            AvailableSpace::Definite(width) => stands.width.min(width),
                            AvailableSpace::MinContent => px(0.),
                            AvailableSpace::MaxContent => stands.width,
                        };
                        size(width, stands.height)
                    });
                pieces.push(Piece::Standing(start..ix, layout));
            } else {
                let mut element = self.build(ix, ends, window, cx);
                let layout = element.request_layout(window, cx);
                pieces.push(Piece::Built(ix, element, layout));
                ix += 1;
            }
        }
        let layout = window.request_layout(
            Style::default(),
            pieces.iter().map(|piece| match piece {
                Piece::Built(_, _, layout) | Piece::Standing(_, layout) => *layout,
            }),
            cx,
        );
        (layout, (layout, pieces))
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (layout, pieces): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let own = window.unsnapped_layout_bounds(*layout);
        let shift = bounds.top() - own.top();
        let screen = window.content_mask().bounds;
        let on_screen = |top: Pixels, height: Pixels| {
            top + shift < screen.bottom() && top + height + shift > screen.top()
        };
        let ends = self.ends();
        let mut built = Vec::new();
        // A height that no longer holds is right in the next frame.
        let mut moved = false;
        for piece in std::mem::take(pieces) {
            match piece {
                Piece::Built(ix, mut element, layout) => {
                    let at = window.unsnapped_layout_bounds(layout);
                    let focus_before = window.is_focus_drawn();
                    element.prepaint(window, cx);
                    let holds_focus = !focus_before && window.is_focus_drawn();
                    let stays = holds_focus || on_screen(at.top(), at.size.height);
                    built.push((ix, element, at.size, stays));
                }
                Piece::Standing(range, layout) => {
                    moved |= own.size.width != self.seen.borrow().width;
                    let mut top = window.unsnapped_layout_bounds(layout).top();
                    for ix in range {
                        let height = self.seen.borrow().blocks[ix].map_or(px(0.), |b| b.size.height);
                        if on_screen(top, height) {
                            let mut element = self.build(ix, ends, window, cx);
                            let layout = element.request_layout(window, cx);
                            let space = size(
                                AvailableSpace::Definite(own.size.width),
                                AvailableSpace::MinContent,
                            );
                            window.compute_layout(layout, space, cx);
                            let stands = window.unsnapped_layout_bounds(layout).size;
                            moved |= (stands.height - height).abs() > px(0.1);
                            element.prepaint_at(point(own.left(), top), window, cx);
                            built.push((ix, element, stands, true));
                        }
                        top += height;
                    }
                }
            }
        }
        if moved {
            window.request_animation_frame();
        }

        let mut seen = self.seen.borrow_mut();
        if seen.width != own.size.width {
            seen.width = own.size.width;
            seen.setting = None;
        }
        for block in seen.blocks.iter_mut().flatten() {
            block.built = false;
        }
        built
            .into_iter()
            .map(|(ix, element, size, stays)| {
                seen.blocks[ix] = self.known_by(ix).map(|span| SeenBlock {
                    span,
                    is_last: Some(ix) == ends.1,
                    size,
                    stays,
                    built: true,
                    counts: Counts::default(),
                });
                (ix, element)
            })
            .collect()
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        built: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut next = 0;
        for (ix, element) in built {
            Counts::skip(&self.seen.borrow().blocks[next..*ix], cx);
            let before = Counts::so_far(cx);
            element.paint(window, cx);
            if let Some(block) = &mut self.seen.borrow_mut().blocks[*ix] {
                block.counts = Counts::so_far(cx).since(before);
            }
            next = *ix + 1;
        }
        Counts::skip(&self.seen.borrow().blocks[next..], cx);
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, sync::Mutex, time::Duration};

    use gpui::{
        AppContext as _, Context, Entity, ParentElement as _, Render, Styled as _, TestAppContext,
        VisualTestContext, div,
    };

    use super::*;
    use crate::text::{TextFresh, TextView, TextViewState};

    const BLOCKS: usize = 40;

    struct Scroller {
        text: Entity<TextViewState>,
        width: Pixels,
        scrolled: Pixels,
        built: Arc<Mutex<Vec<usize>>>,
        fresh: Option<TextFresh>,
    }

    impl Render for Scroller {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let built = self.built.clone();
            div().w(self.width).h(px(200.)).overflow_hidden().child(
                // The text's host is as wide as its words, up to the width.
                div().mt(-self.scrolled).flex().flex_col().items_start().child(
                    div().max_w_full().child(
                        TextView::new(&self.text)
                            .selectable(true)
                            .fresh(self.fresh.clone())
                            .code_block_actions(move |block, _, _| {
                                built.lock().unwrap().push(block.code().trim().parse().unwrap());
                                div()
                            }),
                    ),
                ),
            )
        }
    }

    fn scroller<'a>(
        text: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<Scroller>, &'a mut VisualTestContext) {
        cx.update(crate::init);
        cx.add_window_view(|_, cx| Scroller {
            text: cx.new(|cx| TextViewState::markdown(text, cx)),
            width: px(400.),
            scrolled: px(0.),
            built: Arc::default(),
            fresh: None,
        })
    }

    fn numbered(blocks: Range<usize>) -> String {
        blocks.map(|ix| format!("```\n{ix}\n```\n\n")).collect()
    }

    fn text_size(scroller: &Entity<Scroller>, cx: &mut VisualTestContext) -> Size<Pixels> {
        scroller.read_with(cx, |scroller, cx| scroller.text.read(cx).bounds().size)
    }

    /// The blocks built since the last call, in order.
    fn built(scroller: &Entity<Scroller>, cx: &mut VisualTestContext) -> Vec<usize> {
        let built = scroller.read_with(cx, |scroller, _| scroller.built.clone());
        let built = std::mem::take(&mut *built.lock().unwrap());
        built
    }

    /// Changes `scroller`. The blocks built by the one frame that shows it.
    fn change(
        scroller: &Entity<Scroller>,
        cx: &mut VisualTestContext,
        change: impl FnOnce(&mut Scroller),
    ) -> Vec<usize> {
        built(scroller, cx);
        let before = cx.update(|window, _| window.debug_draws());
        scroller.update(cx, |scroller, cx| {
            change(scroller);
            cx.notify();
        });
        assert_eq!(cx.update(|window, _| window.debug_draws()), before + 1);
        built(scroller, cx)
    }

    fn append(scroller: &Entity<Scroller>, text: &str, cx: &mut VisualTestContext) {
        scroller.update(cx, |scroller, cx| {
            scroller.text.update(cx, |state, cx| state.push_str(text, cx));
        });
    }

    /// Draws `scroller` again. The blocks built since the last call, in order.
    fn frame(scroller: &Entity<Scroller>, cx: &mut VisualTestContext) -> Vec<usize> {
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.refresh();
            let _ = window.draw(cx);
        });
        scroller.read_with(cx, |scroller, cx| {
            let text = scroller.text.read(cx);
            assert_eq!(
                text.selection_adapter.sources(),
                text.parsed_content.document.blocks.len(),
                "a run's ordinal counts the blocks that stand"
            );
        });
        built(scroller, cx)
    }

    #[gpui::test]
    fn a_frame_builds_what_shows_and_what_changed(cx: &mut TestAppContext) {
        let (scroller, cx) = scroller(&numbered(0..BLOCKS), cx);
        frame(&scroller, cx);
        let shown = frame(&scroller, cx);
        assert!(shown.len() < BLOCKS / 2 && shown[0] == 0, "{shown:?}");
        let each = text_size(&scroller, cx).height / BLOCKS as f32;

        // Text that grows off screen builds the block it grew, once.
        append(&scroller, &numbered(BLOCKS..BLOCKS + 1), cx);
        let grown = frame(&scroller, cx);
        assert!(grown.contains(&BLOCKS), "{grown:?}");
        assert!((text_size(&scroller, cx).height - each * (BLOCKS + 1) as f32).abs() < each / 2.);
        assert_eq!(frame(&scroller, cx), shown);

        // What scrolls into view is built in the frame that shows it.
        let scrolled = change(&scroller, cx, |scroller| scroller.scrolled = each * 20.5);
        assert!(scrolled.contains(&20), "{scrolled:?}");
        frame(&scroller, cx);
        assert_eq!(frame(&scroller, cx)[0], 20);

        // A selection reads its text from every block.
        scroller.update(cx, |scroller, cx| {
            scroller.text.update(cx, |text, cx| text.select_all(cx));
        });
        frame(&scroller, cx);
        assert_eq!(frame(&scroller, cx).len(), BLOCKS + 1);
    }

    /// Another width wraps the words on more lines, on screen or not.
    #[gpui::test]
    fn another_width_measures_every_block_again(cx: &mut TestAppContext) {
        let (scroller, cx) = scroller(&format!("{}\n\n", "words ".repeat(40)).repeat(BLOCKS), cx);
        for _ in 0..3 {
            frame(&scroller, cx);
        }
        let wide = text_size(&scroller, cx).height;
        change(&scroller, cx, |scroller| scroller.width = px(200.));
        for _ in 0..3 {
            frame(&scroller, cx);
        }
        let narrow = text_size(&scroller, cx).height;
        assert!(narrow > wide * 1.5, "{wide:?} then {narrow:?}");

        // Whole, no block stands as a height it had.
        scroller.update(cx, |scroller, cx| {
            scroller.text.update(cx, |text, cx| text.select_all(cx));
        });
        frame(&scroller, cx);
        assert_eq!(text_size(&scroller, cx).height, narrow);
    }

    /// A prompt's bubble is as wide as its words, on screen or not.
    #[gpui::test]
    fn a_host_that_fits_its_text_keeps_its_width(cx: &mut TestAppContext) {
        let (scroller, cx) = scroller("a few words", cx);
        frame(&scroller, cx);
        let shown = text_size(&scroller, cx);
        assert!(shown.width > px(0.) && shown.width < px(400.), "{shown:?}");

        change(&scroller, cx, |scroller| scroller.scrolled = px(500.));
        for _ in 0..4 {
            frame(&scroller, cx);
            assert_eq!(text_size(&scroller, cx), shown, "off screen");
        }
        change(&scroller, cx, |scroller| scroller.scrolled = px(0.));
        assert_eq!(text_size(&scroller, cx), shown, "in the frame that shows it again");
    }

    /// What holds the keyboard's focus is drawn, or its keys go nowhere.
    #[gpui::test]
    fn a_block_that_holds_focus_stays_built(cx: &mut TestAppContext) {
        let link = |name: &str| format!("[{name}](https://{name}.example)\n\n");
        let (scroller, cx) = scroller(&(link("near") + &numbered(0..BLOCKS)), cx);
        let on_link = |cx: &mut VisualTestContext| {
            cx.update(|window, _| {
                window.context_stack().iter().any(|context| context.contains("LinkStop"))
            })
        };
        frame(&scroller, cx);
        cx.update(|window, cx| window.focus_next(cx));
        frame(&scroller, cx);
        assert!(on_link(cx));
        change(&scroller, cx, |scroller| scroller.scrolled = px(600.));
        for _ in 0..4 {
            frame(&scroller, cx);
            assert!(on_link(cx), "scrolled away");
        }

        // A link in a block built off screen, reached before it stands.
        append(&scroller, &link("far"), cx);
        cx.update(|window, cx| window.focus_next(cx));
        for _ in 0..4 {
            frame(&scroller, cx);
            assert!(on_link(cx), "reached off screen");
        }
    }

    /// The words that fade in are the new ones, wherever the text before
    /// them stands.
    #[gpui::test]
    fn a_streamed_word_fades_after_blocks_that_stand(cx: &mut TestAppContext) {
        // The first block holds more text than all that shows at the end.
        let first = "words ".repeat(40) + "\n\n";
        let (scroller, cx) = scroller(&(first + &numbered(0..BLOCKS) + "The last"), cx);
        let faded = Rc::new(Cell::new(0));
        let fresh = TextFresh {
            fade: Duration::from_secs(3600),
            ease: Rc::new(|progress| progress),
            paint: {
                let faded = faded.clone();
                Rc::new(move |_, _, _| faded.set(faded.get() + 1))
            },
            land: None,
        };
        change(&scroller, cx, |scroller| scroller.fresh = Some(fresh));
        let end = text_size(&scroller, cx).height - px(150.);
        change(&scroller, cx, |scroller| scroller.scrolled = end);
        frame(&scroller, cx);
        assert!(!frame(&scroller, cx).contains(&0), "the first block stands");
        append(&scroller, "word", cx);
        assert_eq!(faded.replace(0), 4);

        // Words that stood are not new when they are built again.
        let above = change(&scroller, cx, |scroller| scroller.scrolled = px(0.));
        assert!(above.contains(&0), "{above:?}");
        frame(&scroller, cx);
        assert_eq!(faded.get(), 0);
    }
}
