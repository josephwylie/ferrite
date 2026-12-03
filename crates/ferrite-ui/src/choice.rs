//! A choice among a card's options, the prototype's `.opt` and `.radio`:
//! the question card's options and a form's; and an answer in a card's
//! menu of answers (the allow pop).

use gpui::component::button::{Button, ButtonVariants};
use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, App, ClickEvent, Div, ElementId, Hsla, Stateful, Window};

use crate::theme::*;
use crate::{components, menu, motion, pointer};

/// The `.radio`: a `RADIO` circle in a `RADIO_RING` `LINE_2` ring, picked
/// a `RADIO_RING_ON` `ACCENT` one. One pick of several (`many`) is the
/// same mark squared at `R_CAP`.
pub fn mark(picked: bool, many: bool) -> Div {
    let (ring, ink): (f32, Hsla) = if picked {
        (RADIO_RING_ON, rgb(ACCENT).into())
    } else {
        (RADIO_RING, LINE_2.into())
    };
    div()
        .flex_shrink_0()
        .size(px(RADIO))
        .map(|mark| if many { mark.rounded(px(R_CAP)) } else { mark.rounded_full() })
        .border(px(ring))
        .border_color(ink)
}

/// The `.opt`: `ROW` high at `R_CTL`, `S4` in, its `parts` (a mark, its
/// words) `S4` apart, 13 in `TEXT`; `HOVER` under the pointer over
/// `motion::HOVER_ROW` and at once for the keyboard's row (`cursor`),
/// `ACCENT_SOFT` picked. It grows when its words wrap. A tab stop; the
/// caller adds the press.
pub fn option(
    id: impl Into<ElementId>,
    picked: bool,
    cursor: bool,
    parts: impl IntoIterator<Item = AnyElement>,
    cx: &App,
) -> Button {
    let id = id.into();
    let key = pointer::hover_key(&id);
    let ground = if picked {
        ACCENT_SOFT.into()
    } else if cursor {
        HOVER.into()
    } else {
        motion::hover_blend(&key, TRANSPARENT.into(), HOVER.into())
    };
    components::button(id)
        .custom(pointer::button_variant(ground, rgb(TEXT).into(), ground, cx))
        .when(ground.a > 0.0, |row| row.bg(ground))
        .on_hover(motion::hover_row(key))
        .tab_stop(true)
        .w_full()
        .min_w_0()
        .h_auto()
        .min_h(px(ROW))
        .px(px(S4))
        .text_color(rgb(TEXT))
        .child(
            // The kit lays a button's children in a face of its own, at its
            // own size and spacing: the parts carry the option's.
            div()
                .flex()
                .items_center()
                .w_full()
                .min_w_0()
                .gap(px(S4))
                .whitespace_normal()
                .font_weight(W_BODY)
                .text_size(px(T_MD))
                .line_height(px(LH_LG))
                .children(parts),
        )
}

/// The row the operator types in (the prototype's `.opt.t3`, `Or type
/// your own answer…`): an option's row on `HOVER`, its words `TEXT_3`
/// until typed. The caller puts the field in it.
pub fn words_row() -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(S4))
        .w_full()
        .min_w_0()
        .h(px(ROW))
        .px(px(S4))
        .rounded(px(R_CTL))
        .bg(HOVER)
        .text_color(rgb(TEXT_3))
}

/// One answer in a card's menu of answers (the prototype's allow pop): a
/// float's row (`menu::item_row`) that `press` answers.
pub fn answer(
    id: impl Into<ElementId>,
    item: &menu::Item,
    cursor: bool,
    press: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    menu::item_row(id, item, cursor, false).on_click(press)
}
