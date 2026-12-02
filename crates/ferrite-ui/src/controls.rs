//! The shared choice controls: a chooser and a segmented control, the
//! faces Settings drew first, used by Settings and the Factory alike. Each
//! is real buttons (tab stops, named for assistive technology, a hover
//! ground); the caller says what a press does and which menu opens.

use gpui::component::button::Button;
use gpui::component::Selectable;
use gpui::prelude::*;
use gpui::{div, px, rgb, App, Div, ElementId, SharedString};

use crate::components;
use crate::icons::{self, icon};
use crate::theme::*;

/// How a control stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Look {
    /// What it holds is invalid: its ring and value are `DANGER`.
    pub flagged: bool,
    /// As wide as its parent gives it, rather than as wide as its value.
    pub full_width: bool,
    /// Nothing to choose now: its value is `TEXT_2`.
    pub disabled: bool,
}

impl Look {
    fn ink(self) -> u32 {
        if self.flagged {
            DANGER
        } else if self.disabled {
            TEXT_2
        } else {
            TEXT
        }
    }
}

/// A choice from a list: the current value and a chevron in a
/// `LINE_2` ring, `SEL` under the pointer, named
/// `title: value` (the value alone with no title). As wide as its value
/// (at most `SETTINGS_MENU_MAX_W`), or full width. The caller hangs its
/// menu on it, anchored to it, the standing value checked.
pub fn chooser(
    id: impl Into<ElementId>,
    title: &str,
    selected: SharedString,
    look: Look,
    cx: &App,
) -> Button {
    let ink = look.ink();
    let ring: gpui::Hsla = if look.flagged {
        rgb(DANGER).into()
    } else {
        LINE_2.into()
    };
    let name = if title.is_empty() {
        selected.to_string()
    } else {
        format!("{title}: {selected}")
    };
    components::form_button(id, cx)
        .accessibility_label(name)
        .h(px(CTL_SM))
        .when(look.full_width, |chooser| chooser.w_full().min_w_0())
        .when(!look.full_width, |chooser| {
            chooser.max_w(px(SETTINGS_MENU_MAX_W))
        })
        .px(px(S5))
        .rounded(px(R_CTL))
        .border_1()
        .border_color(ring)
        .child(
            div()
                .flex()
                .items_center()
                .min_w_0()
                .gap(px(CH))
                .when(look.full_width, |row| row.w_full())
                .child(
                    div()
                        .debug_selector(|| "chooser-value".into())
                        .min_w_0()
                        .truncate()
                        .when(look.full_width, |value| value.flex_1())
                        .child(components::form_label(selected, ink)),
                )
                .child(icon(icons::CHEVRON_DOWN, ICON_SM, ink).flex_shrink_0()),
        )
}

/// A short choice side by side: its segments (`segment`) in a
/// `LINE_2` ring; full width, they share it.
pub fn segments(full_width: bool) -> Div {
    div()
        .flex()
        .items_center()
        .p(px(S1))
        .gap(px(S1))
        .rounded(px(R_CTL))
        .border_1()
        .border_color(LINE_2)
        .when(full_width, |track| track.w_full())
}

/// One segment: a tab stop, the chosen one lit `SEL`, the others
/// `HOVER` under the pointer. Selected as `{id}-{at}`.
pub fn segment(
    id: (&'static str, usize),
    label: impl Into<SharedString>,
    selected: bool,
    full_width: bool,
    cx: &App,
) -> Button {
    let (rest, hover, ink): (gpui::Hsla, gpui::Hsla, u32) = if selected {
        (SEL.into(), SEL.into(), TEXT)
    } else {
        (
            TRANSPARENT.into(),
            HOVER.into(),
            TEXT_2,
        )
    };
    components::faded_button(id, rest, hover, SEL.into(), rgb(ink).into(), cx)
        .tab_stop(true)
        .selected(selected)
        .toggled(selected)
        .debug_selector(move || format!("{}-{}", id.0, id.1))
        .h(px(CTL_XS))
        .px(px(S5))
        .rounded(px(R_CTL))
        .when(full_width, |segment| segment.flex_1().min_w_0())
        .child(
            components::text_ui()
                .font_weight(if selected { W_LABEL } else { W_BODY })
                .text_color(rgb(ink))
                .when(full_width, |label| label.truncate())
                .child(label.into()),
        )
}
