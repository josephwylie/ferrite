//! The shared choice controls: a chooser and a segmented control, the
//! faces Settings drew first, used by Settings and the Factory alike. Each
//! is real buttons (tab stops, named for assistive technology, a hover
//! ground); the caller says what a press does and which menu opens.

use gpui::component::button::{Button, ButtonVariants};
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
    /// Nothing to choose now: its value is `TEXT_3`.
    pub disabled: bool,
}

impl Look {
    fn ink(self) -> u32 {
        if self.flagged {
            DANGER
        } else if self.disabled {
            TEXT_3
        } else {
            TEXT
        }
    }
}

/// A choice from a list, the prototype's `.btn` holding a value: the
/// current value and a chevron on the plain button face
/// (`components::text_button_face`), named `title: value` (the value alone
/// with no title); flagged, its ring and words are `DANGER`. As wide as its
/// value (at most `SETTINGS_MENU_MAX_W`), or full width. The caller hangs
/// its menu on it, anchored to it, the standing value checked.
pub fn chooser(
    id: impl Into<ElementId>,
    title: &str,
    selected: SharedString,
    look: Look,
    cx: &App,
) -> Button {
    let name = if title.is_empty() {
        selected.to_string()
    } else {
        format!("{title}: {selected}")
    };
    let ink = look.ink();
    components::text_button_face(id, components::ButtonKind::Plain, look.disabled, cx)
        .accessibility_label(name)
        .when(look.flagged, |chooser| {
            chooser
                .shadow(components::inset_ring(rgb(DANGER)))
                .text_color(rgb(DANGER))
        })
        .when(look.full_width, |chooser| chooser.w_full().min_w_0())
        .when(!look.full_width, |chooser| {
            chooser.max_w(px(SETTINGS_MENU_MAX_W))
        })
        .child(
            div()
                .flex()
                .items_center()
                .min_w_0()
                .gap(px(S3))
                .text_size(px(T_SM))
                .when(look.full_width, |row| row.w_full())
                .child(
                    div()
                        .debug_selector(|| "chooser-value".into())
                        .min_w_0()
                        .truncate()
                        .when(look.full_width, |value| value.flex_1())
                        .child(selected),
                )
                .child(icon(icons::CHEVRON_DOWN, ICON_SM, ink).flex_shrink_0()),
        )
}

/// A short choice side by side, the prototype's `.tabs`: its segments
/// (`segment`) `S1` apart; full width, they share it.
pub fn segments(full_width: bool) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(S1))
        .when(full_width, |track| track.w_full())
}

/// A tab, the prototype's `.tab`: `CTL` high, `S4` either side, `R_CTL`,
/// 13/500 `TEXT_3`, its words `TEXT` under the pointer over
/// `motion::HOVER_ROW`, the chosen one `SEL` with `TEXT`. A tab stop; one
/// of a row of choices (`segments`) or a tool's toggle.
pub fn tab(id: impl Into<ElementId>, label: impl IntoElement, selected: bool, cx: &App) -> Button {
    let id = id.into();
    let key = crate::pointer::hover_key(&id);
    let t = if selected { 1.0 } else { crate::motion::hover_t(&key) };
    let ink = crate::motion::mix(rgb(TEXT_3).into(), rgb(TEXT).into(), t);
    let ground: gpui::Hsla = if selected { SEL.into() } else { TRANSPARENT.into() };
    components::button(id)
        .custom(crate::pointer::button_variant(ground, ink, ground, cx))
        .when(selected, |tab| tab.bg(ground))
        .on_hover(crate::motion::hover_row(key))
        .tab_stop(true)
        .selected(selected)
        .toggled(selected)
        .h(px(CTL))
        .px(px(S4))
        .font_weight(W_LABEL)
        .text_color(ink)
        // A full line box over the kit's xsmall one: a label cut short keeps
        // its descenders.
        .child(div().min_w_0().text_size(px(T_MD)).line_height(px(LH_LG)).child(label))
}

/// One segment of `segments`: a `tab`, selected as `{id}-{at}`; full
/// width, the segments share the row.
pub fn segment(
    id: (&'static str, usize),
    label: impl Into<SharedString>,
    selected: bool,
    full_width: bool,
    cx: &App,
) -> Button {
    let label = div()
        .when(full_width, |label| label.truncate())
        .child(label.into());
    tab(id, label, selected, cx)
        .debug_selector(move || format!("{}-{}", id.0, id.1))
        .when(full_width, |segment| segment.flex_1().min_w_0())
}
