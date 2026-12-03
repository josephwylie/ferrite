//! One feature view in a test window of its own, with no Cockpit (ADR
//! 0041's amendment of 2026-11-25). The test owns what the view reads: any
//! entity of its own, which it hands the view as a `Source` and notifies
//! when it changes, as the window's root does. What the view emits it hears
//! through `record`; what the last frame showed it reads off the frame
//! (`shows`, `fill`, `status_mark_in`); how often a part was built, the
//! frame budgets' measure, it reads from `builds`.

use std::{cell::RefCell, collections::HashMap, rc::Rc};

use gpui::{
    px, AppContext as _, Bounds, Context, Entity, EventEmitter, Hsla, Modifiers, Pixels, Render,
    ScaledPixels, TestAppContext, VisualTestContext, Window,
};

use crate::status_mark::Mark;

/// `build`'s view in a window of its own under the toolkit's root, as the
/// Cockpit's window mounts its content, the window active, its first frame
/// drawn.
pub fn mount<V: Render>(
    cx: &mut TestAppContext,
    build: impl FnOnce(&mut Window, &mut Context<V>) -> V,
) -> (Entity<V>, &mut VisualTestContext) {
    cx.update(crate::theme::init_components);
    let (root, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| build(window, cx));
        gpui::component::Root::new(view, window, cx)
    });
    let view = root.read_with(cx, |root, _| {
        root.view().clone().downcast::<V>().expect("the mounted view")
    });
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    (view, cx)
}

/// Every event of `view`'s, kept as `keep` maps it, in the order emitted.
pub struct Heard<T>(Rc<RefCell<Vec<T>>>);

impl<T> Heard<T> {
    /// What was heard since the last take.
    pub fn take(&self) -> Vec<T> {
        self.0.take()
    }
}

/// Hear what `view` emits from now on.
pub fn record<V, E, T>(
    cx: &mut VisualTestContext,
    view: &Entity<V>,
    keep: impl Fn(&E) -> T + 'static,
) -> Heard<T>
where
    V: EventEmitter<E>,
    E: 'static,
    T: 'static,
{
    let heard = Rc::new(RefCell::new(Vec::new()));
    let sink = heard.clone();
    cx.update(|_, cx| {
        cx.subscribe(view, move |_, event, _| sink.borrow_mut().push(keep(event)))
            .detach()
    });
    Heard(heard)
}

/// Whether the last frame drew what `selector` names.
pub fn shows(cx: &mut VisualTestContext, selector: &str) -> bool {
    cx.update(|window, _| window.debug_bounds(selector)).is_some()
}

/// The solid fill the last frame painted over the whole of what `selector`
/// names (the topmost quad laid on its box), opacity and all; `None` when
/// nothing fills it.
pub fn fill(cx: &mut VisualTestContext, selector: &str) -> Option<Hsla> {
    cx.update(|window, _| {
        let at = window.debug_bounds(selector)?;
        let scale = window.scale_factor();
        window
            .painted_quads()
            .into_iter()
            .rev()
            .filter(|quad| {
                let drawn = logical(quad.bounds, scale);
                (drawn.origin.x - at.origin.x).abs() <= px(1.)
                    && (drawn.origin.y - at.origin.y).abs() <= px(1.)
                    && (drawn.size.width - at.size.width).abs() <= px(1.)
                    && (drawn.size.height - at.size.height).abs() <= px(1.)
            })
            .find_map(|quad| quad.background.as_solid())
    })
}

/// The status mark the last frame drew inside what `selector` names: the
/// working ring, or a `DOT` in its hue; `None` where its slot is empty
/// (`status_mark`).
pub fn status_mark_in(cx: &mut VisualTestContext, selector: &str) -> Option<Mark> {
    cx.update(|window, _| {
        let at = window.debug_bounds(selector)?;
        if window
            .debug_bounds("working-ring")
            .is_some_and(|ring| at.contains(&ring.center()))
        {
            return Some(Mark::Working);
        }
        let scale = window.scale_factor();
        let dot = px(crate::theme::DOT);
        window
            .painted_quads()
            .into_iter()
            .rev()
            .find(|quad| {
                let drawn = logical(quad.bounds, scale);
                at.contains(&drawn.center())
                    && (drawn.size.width - dot).abs() <= px(1.)
                    && (drawn.size.height - dot).abs() <= px(1.)
            })
            .and_then(|quad| quad.background.as_solid())
            .map(|hue| {
                let hue = gpui::Rgba::from(hue);
                let byte = |channel: f32| (channel * 255.).round() as u32;
                Mark::Dot(byte(hue.r) << 16 | byte(hue.g) << 8 | byte(hue.b))
            })
    })
}

/// A painted primitive's box in the window's own pixels.
fn logical(bounds: Bounds<ScaledPixels>, scale: f32) -> Bounds<Pixels> {
    Bounds::new(
        gpui::point(px(bounds.origin.x.0 / scale), px(bounds.origin.y.0 / scale)),
        gpui::size(px(bounds.size.width.0 / scale), px(bounds.size.height.0 / scale)),
    )
}

thread_local! {
    static BUILDS: RefCell<HashMap<String, usize>> = RefCell::default();
}

/// One more build of `part` on this thread: a view's render, or a pass of
/// the work a frame budget counts. Each counted part calls it where it
/// builds.
pub fn built(part: impl Into<String>) {
    BUILDS.with(|builds| *builds.borrow_mut().entry(part.into()).or_default() += 1);
}

/// How many times `part` has been built on this thread.
pub fn builds(part: &str) -> usize {
    BUILDS.with(|builds| builds.borrow().get(part).copied().unwrap_or(0))
}

/// Press what `selector` names, at its centre, and let the window settle.
pub fn click(cx: &mut VisualTestContext, selector: &str) {
    let at = cx
        .update(|window, _| window.debug_bounds(selector))
        .unwrap_or_else(|| panic!("nothing drawn as {selector}"));
    cx.simulate_click(at.center(), Modifiers::none());
    cx.run_until_parked();
}

/// Bring the Settings row `selector` into reach, as the operator does: the
/// sidebar's page that holds it chosen, then the page scrolled until the
/// row stands inside the sheet, clear of the fade at its foot.
pub fn reach_setting(cx: &mut VisualTestContext, selector: &str) {
    use crate::frame::settings::PageKey;
    use gpui::{point, px, ScrollDelta, ScrollWheelEvent};
    let bounds = |cx: &mut VisualTestContext, selector: &str| cx.update(|window, _| window.debug_bounds(selector));
    if !PageKey::ALL.into_iter().any(|page| {
        click(cx, page.selector());
        shows(cx, selector)
    }) {
        panic!("no Settings page holds {selector}");
    }
    let card = bounds(cx, "settings-card").expect("the Settings sheet");
    let foot = card.bottom() - px(crate::theme::S7);
    for _ in 0..16 {
        let row = bounds(cx, selector).unwrap();
        let by = if row.bottom() > foot {
            foot - row.bottom()
        } else if row.top() < card.top() {
            card.top() - row.top()
        } else {
            return;
        };
        cx.simulate_event(ScrollWheelEvent {
            position: point(row.center().x, card.center().y),
            delta: ScrollDelta::Pixels(point(px(0.), by)),
            ..Default::default()
        });
        cx.run_until_parked();
    }
    panic!("{selector} never came into reach");
}
