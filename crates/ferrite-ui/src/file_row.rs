//! A file's row, the prototype's `.frow`: the Review's file list and the
//! lists it opens over its diff (search results, every file, the commits,
//! the bases).

use gpui::component::button::{Button, ButtonRounded, ButtonVariants};
use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, App, ElementId, Hsla};

use crate::{components, motion, pointer, theme};

/// How a file row stands. A caller names the state, never a colour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileRowState {
    /// `TEXT_2`, nothing under it.
    Rest,
    /// `TEXT`: what it names is shown under it (an open file).
    Open,
    /// `TEXT` on `SEL`: the row the keys act on.
    Picked,
}

impl FileRowState {
    /// The row's ink: its words', and a chevron's or mark's in it.
    pub fn ink(self) -> u32 {
        match self {
            FileRowState::Rest => theme::TEXT_2,
            FileRowState::Open | FileRowState::Picked => theme::TEXT,
        }
    }
}

/// The `.frow`: `ROW` high and the list's whole width, `S6` either side,
/// its parts `S4` apart in Geist Mono `T_SM`, inked as `state` says; a
/// `HOVER` ground under the pointer over `motion::HOVER_ROW`, `SEL` while
/// picked. No corners and no press scale: it is a band of the list.
/// `parts` fill it from its left; the caller adds the press.
pub fn file_row(
    id: impl Into<ElementId>,
    state: FileRowState,
    parts: impl IntoIterator<Item = AnyElement>,
    cx: &App,
) -> Button {
    let id = id.into();
    let key = pointer::hover_key(&id);
    let ground: Hsla = match state {
        FileRowState::Picked => theme::SEL.into(),
        _ => motion::mix(
            theme::TRANSPARENT.into(),
            theme::HOVER.into(),
            motion::hover_t(&key),
        ),
    };
    let ink: Hsla = rgb(state.ink()).into();
    components::button(id)
        .custom(pointer::button_variant(ground, ink, ground, cx))
        .when(ground.a > 0.0, |row| row.bg(ground))
        .on_hover(motion::hover_row(key))
        .rounded(ButtonRounded::None)
        .w_full()
        .h(px(theme::ROW))
        .px(px(theme::S6))
        .text_color(ink)
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(theme::S4))
                .whitespace_nowrap()
                .font_family(theme::FONT_CODE)
                .font_weight(theme::W_CODE)
                .text_size(px(theme::T_SM))
                .line_height(px(theme::LH_MD))
                .children(parts),
        )
}
