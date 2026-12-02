//! The animated art behind the Cockpit's content. The magnet repaints 12
//! times a second, and a view's redraw redraws every view above it: drawn
//! where it sits, it would rebuild the whole Cockpit each time. So, as the
//! loops overlay does for the loops above the Cockpit (ADR 0011), the view
//! laying the magnet out only marks its place ([`magnet`]): its box, clip
//! and opacity. [`ArtLayer`], a view of its own drawn under the Cockpit,
//! paints a magnet at each place on its own clock: a paint redraws the
//! layer and replays the cached Cockpit over it. Whatever the Cockpit draws
//! over a place lets it through, with no ground of its own.
//!
//! A view hosts its magnets by calling [`begin`] as it renders, as it does
//! for its loops. One reused from its cache keeps the places its last
//! render marked; one rendered again marks them afresh, and one no longer
//! drawn is forgotten. A magnet in a view that hosts none, or in a window
//! with no layer, paints a still frame where it sits.

use std::{cell::RefCell, collections::HashMap};

use gpui::{
    prelude::*, App, Bounds, ContentMask, Context, EntityId, IntoElement, Pixels, Window, WindowId,
};

use super::{
    clock::{ArtClock, ArtTime},
    field::Field,
    GlyphArt,
};
use crate::theme;

/// Where a view laid a magnet out.
#[derive(Clone, Copy, Debug)]
struct Place {
    bounds: Bounds<Pixels>,
    mask: ContentMask<Pixels>,
    opacity: f32,
}

/// The places each view of a window with a layer marked.
type Owners = HashMap<EntityId, Vec<Place>>;

thread_local! {
    static WINDOWS: RefCell<HashMap<WindowId, Owners>> = RefCell::default();
}

/// `f` on the places of a window that has a layer; `None` otherwise.
fn with_art<R>(window: WindowId, f: impl FnOnce(&mut Owners) -> R) -> Option<R> {
    WINDOWS.with(|windows| windows.borrow_mut().get_mut(&window).map(f))
}

/// `owner` starts rendering: the magnets it lays out now are its places,
/// so forget its last ones. `loops_overlay::begin` calls it for every view
/// that hosts loops.
pub fn begin(window: &Window, owner: EntityId) {
    with_art(window.window_handle().window_id(), |owners| {
        owners.insert(owner, Vec::new())
    });
}

/// The magnet behind New thread and the empty board, filling its parent:
/// its rings run up to the Composer centred over it. In a view that hosts
/// it under an [`ArtLayer`] it marks its place at prepaint; otherwise it
/// paints a still frame itself.
pub fn magnet() -> gpui::Canvas<bool> {
    gpui::canvas(
        |bounds, window, _| {
            let id = window.window_handle().window_id();
            let owner = window.current_view();
            let place = Place {
                bounds,
                mask: window.content_mask(),
                opacity: window.element_opacity(),
            };
            with_art(id, |owners| {
                owners.get_mut(&owner).map(|places| places.push(place))
            })
            .flatten()
            .is_some()
        },
        |bounds, marked, window, cx| {
            if !marked {
                let time = super::clock::held(cx).unwrap_or(super::field::STILL_TIME);
                composer_magnet(bounds, time, window).paint(bounds, window);
            }
        },
    )
    .absolute()
    .inset_0()
}

fn composer_magnet(bounds: Bounds<Pixels>, time: f64, window: &Window) -> GlyphArt {
    GlyphArt {
        field: Field::composer(
            f64::from(bounds.size.height),
            f64::from(window.viewport_size().height),
        ),
        canvas: theme::ART.magnet,
        time,
        zoom: 1.0,
    }
}

/// The view under the Cockpit that paints its magnets, on the art's clock.
pub struct ArtLayer {
    clock: ArtClock,
}

impl ArtLayer {
    /// `window`'s layer: from now on the magnets in it mark their places
    /// for it.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let id = window.window_handle().window_id();
        WINDOWS.with(|windows| windows.borrow_mut().insert(id, Owners::new()));
        cx.on_release(move |_, _| {
            WINDOWS.with(|windows| windows.borrow_mut().remove(&id));
        })
        .detach();
        Self {
            clock: ArtClock::new(window, cx),
        }
    }
}

impl Render for ArtLayer {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        #[cfg(test)]
        testing::LAYER_RENDERS.with(|renders| renders.set(renders.get() + 1));
        let time = self.clock.handle();
        gpui::canvas(
            |_, _, _| {},
            move |_, _, window, cx| paint_places(&time, window, cx),
        )
        .absolute()
        .inset_0()
    }
}

/// Every place a view drawn this frame marked, painted as it was laid out,
/// and the next paint asked for. A view not drawn this frame is forgotten:
/// drawn again, it renders afresh, for no cache outlives a frame without it.
fn paint_places(time: &ArtTime, window: &mut Window, cx: &mut App) {
    let id = window.window_handle().window_id();
    let places: Vec<Place> = with_art(id, |owners| {
        owners.retain(|owner, _| window.is_view_drawn(*owner));
        owners.values().flatten().copied().collect()
    })
    .unwrap_or_default();
    if places.is_empty() {
        return;
    }
    let now = time.now(cx);
    for place in places {
        window.with_element_opacity(Some(place.opacity), |window| {
            window.with_content_mask(Some(place.mask), |window| {
                composer_magnet(place.bounds, now, window).paint(place.bounds, window)
            })
        });
    }
    time.arm(window, cx);
}

#[cfg(test)]
mod testing {
    use std::cell::Cell;

    thread_local! {
        pub(super) static LAYER_RENDERS: Cell<usize> = const { Cell::new(0) };
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc, time::Duration};

    use gpui::{
        div, AnyView, Context, Entity, StyleRefinement, TestAppContext, VisualTestContext, Window,
    };

    use super::*;

    /// A cached view with a magnet in it, counting its renders.
    struct Pane {
        magnet: bool,
        renders: Rc<Cell<usize>>,
    }

    impl Render for Pane {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            begin(window, cx.entity_id());
            div()
                .relative()
                .size_full()
                .when(self.magnet, |pane| pane.child(magnet()))
        }
    }

    struct Shell {
        layer: Entity<ArtLayer>,
        pane: Entity<Pane>,
    }

    impl Render for Shell {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .relative()
                .size_full()
                .child(self.layer.clone())
                .child(
                    AnyView::from(self.pane.clone()).cached(StyleRefinement::default().size_full()),
                )
        }
    }

    /// A window with a layer under a pane showing a magnet, frontmost, the
    /// art running (in tests it stands still unless motion is driven).
    fn open(cx: &mut TestAppContext) -> (Entity<Pane>, Rc<Cell<usize>>, VisualTestContext) {
        crate::motion::testing::drive();
        let renders = Rc::new(Cell::new(0));
        let pane = cx.new(|_| Pane {
            magnet: true,
            renders: renders.clone(),
        });
        let window = cx.add_window({
            let pane = pane.clone();
            move |window, cx| Shell {
                layer: cx.new(|cx| ArtLayer::new(window, cx)),
                pane,
            }
        });
        let mut cx = VisualTestContext::from_window(window.into(), cx);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        (pane, renders, cx)
    }

    fn marked(cx: &mut VisualTestContext) -> usize {
        cx.update(|window, _| {
            with_art(window.window_handle().window_id(), |owners| {
                owners.values().map(Vec::len).sum()
            })
            .unwrap_or(0)
        })
    }

    fn layer_renders() -> usize {
        testing::LAYER_RENDERS.with(Cell::get)
    }

    /// Steps the display `frames` frames of 1/60s.
    fn frames(cx: &mut VisualTestContext, frames: usize) {
        for _ in 0..frames {
            cx.executor().advance_clock(Duration::from_micros(16_667));
            cx.update(|window, cx| window.simulate_next_frame(cx));
            cx.run_until_parked();
        }
    }

    #[gpui::test]
    fn a_paint_redraws_the_layer_and_not_the_view_under_it(cx: &mut TestAppContext) {
        let (_pane, renders, mut cx) = open(cx);
        assert_eq!(marked(&mut cx), 1, "the pane marks its magnet's place");
        let pane_renders = renders.get();
        let before = layer_renders();
        frames(&mut cx, 12);
        let painted = layer_renders() - before;
        assert!(
            (2..=3).contains(&painted),
            "every fifth frame at 60Hz paints the art: {painted} in 12"
        );
        assert_eq!(renders.get(), pane_renders, "the cached pane is replayed");
        assert_eq!(marked(&mut cx), 1, "a replayed pane keeps its place");
    }

    #[gpui::test]
    fn a_view_drawn_again_without_its_magnet_leaves_no_place(cx: &mut TestAppContext) {
        let (pane, _, mut cx) = open(cx);
        pane.update(&mut cx, |pane, cx| {
            pane.magnet = false;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!(marked(&mut cx), 0);
        // The frame asked for before comes, and paints nothing.
        frames(&mut cx, 12);
        let before = layer_renders();
        frames(&mut cx, 12);
        assert_eq!(
            layer_renders(),
            before,
            "with nothing to paint the clock stops"
        );
    }

    #[gpui::test]
    fn the_art_stands_still_in_a_window_in_the_background(cx: &mut TestAppContext) {
        let (_pane, _, mut cx) = open(cx);
        cx.deactivate_window();
        frames(&mut cx, 12);
        let before = layer_renders();
        frames(&mut cx, 12);
        assert_eq!(layer_renders(), before, "no paint while in the background");
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        frames(&mut cx, 12);
        assert!(layer_renders() > before, "it runs again at the front");
    }
}
