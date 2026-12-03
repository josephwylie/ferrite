//! The status mark (the prototype's `.mk`): a state's dot, the working
//! ring turning, or a kind's icon, centred in an `ICON` × `MARK` slot. A
//! row at rest keeps the slot and draws nothing in it.

use std::time::Duration;

use gpui::prelude::*;
use gpui::{canvas, div, px, rgb, AnyElement, App, Div, Window};

use crate::{icons, loops_overlay, motion, theme};

/// What a status mark draws.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    /// A `DOT` in this hue.
    Dot(u32),
    /// The working ring.
    Working,
    /// An `ICON` glyph in this ink: what a row is rather than how it
    /// stands (a machine, a connector, a diff).
    Icon(&'static str, u32),
}

/// The mark's slot with `mark` centred in it; empty for none.
pub fn status_mark(mark: Option<Mark>) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .w(px(theme::ICON))
        .h(px(theme::MARK))
        .children(mark.map(|mark| match mark {
            Mark::Dot(hue) => dot(hue).into_any_element(),
            Mark::Working => working_ring(),
            Mark::Icon(glyph, ink) => icons::icon(glyph, theme::ICON, ink).into_any_element(),
        }))
}

/// A state's dot (the prototype's `.dt`): `DOT` across, painted in `hue`.
pub fn dot(hue: u32) -> Div {
    div()
        .debug_selector(|| "status-dot".into())
        .flex_shrink_0()
        .size(px(theme::DOT))
        .rounded_full()
        .bg(rgb(hue))
}

/// The working ring: a circle `S1` wider than a dot, its border 1px in
/// `WORK` (`icons::SPIN_RING`) and open on its right quarter, turning once
/// every `MOTION_SPIN_MS` and still under reduced motion. It is drawn at
/// that one size wherever a status mark stands — a sidebar row, a pull
/// request's row, the palette, the panel's rows — as the prototype's
/// `.d-working` is, a 9px box with its 1.5px border computed to 1px. The window's
/// loops overlay draws it (`loops_overlay`), so its turning redraws no
/// view.
pub fn working_ring() -> AnyElement {
    loops_overlay::hosted(|| Ring.into_any_element()).into_any_element()
}

#[derive(IntoElement, Clone, Copy)]
struct Ring;

impl RenderOnce for Ring {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let period = Duration::from_millis(theme::MOTION_SPIN_MS);
        let frame = motion::frame_loop(period, motion::LoopClock::Css, cx);
        let turn = frame.map_or(0.0, |frame| frame.phase);
        let leases = frame.is_some_and(|frame| frame.leases);
        let side = theme::DOT + theme::S1;
        div()
            .debug_selector(|| "working-ring".into())
            .relative()
            .flex_shrink_0()
            .size(px(side))
            .child(
                icons::icon(icons::SPIN_RING, side, theme::WORK).with_transformation(
                    gpui::Transformation::rotate(gpui::radians(turn * std::f32::consts::TAU)),
                ),
            )
            .child(
                canvas(
                    move |bounds, window, cx| {
                        // The next frame, only while the ring can be seen.
                        if leases && window.content_mask().bounds.intersects(&bounds) {
                            motion::lease_frame(window, cx);
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
    }
}
