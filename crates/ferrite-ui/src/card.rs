//! The card that presses, the prototype's `.task`: a Factory Task on its
//! lane. A feature crate calls it rather than pressing a raw `div` (ADR
//! 0044).

use gpui::component::button::Button;
use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, App, ElementId, SharedString};

use crate::{components, motion, pointer, theme};

/// A card that presses, the prototype's `.task`: `SURFACE` in a `LINE`
/// ring at `R_CARD`, as wide as its column and as tall as its parts, which
/// stack from its top left `S3` apart inside `S5`: its `title` (`W_LABEL`
/// on `LH_LG`, wrapping) over its `chips` (`components::chip`, `S2` apart,
/// wrapping). Under the pointer its ring steps to `LINE_2` at once, as the
/// prototype's does with no transition, and `held` keeps it there (the card
/// open beside the board). It takes no press scale, as `.task` does not.
pub fn card(
    id: impl Into<ElementId>,
    title: impl Into<SharedString>,
    chips: impl IntoIterator<Item = AnyElement>,
    held: bool,
    cx: &App,
) -> Button {
    let id = id.into();
    let key = pointer::hover_key(&id);
    let ring = if held || motion::hover_t(&key) > 0.0 {
        theme::LINE_2
    } else {
        theme::LINE
    };
    let ground = rgb(theme::SURFACE).into();
    components::blended(id, ground, ground, rgb(theme::TEXT).into(), cx)
        .on_hover(motion::hover_row(key))
        .w_full()
        .h_auto()
        .p(px(theme::S5))
        .rounded(px(theme::R_CARD))
        .shadow(components::inset_ring(ring))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .gap(px(theme::S3))
                .whitespace_normal()
                .text_size(px(theme::T_MD))
                .child(
                    div()
                        .font_weight(theme::W_LABEL)
                        .line_height(px(theme::LH_LG))
                        .child(title.into()),
                )
                .child(div().flex().flex_wrap().gap(px(theme::S2)).children(chips)),
        )
}
