//! The glass pill that floats over the transcript: Cite over a selection,
//! Scroll to end over the foot (the prototype's `.citepill` and `.toend`).

use gpui::{prelude::*, px, rgb, App, ElementId, SharedString, Stateful, Window};

use crate::glass::{glass, Glass, GlassSurface};
use crate::{icons, theme};

/// How a pill's glyph and words sit: Cite leads its quote mark `S3` before
/// medium `TEXT` words, padded `S4` either side; Scroll to end leads its
/// chevron `S2` before `TEXT_2` words, padded `S3` before and `S4` after.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pill {
    Cite,
    ToEnd,
}

/// A glass pill: `CTL_SM` tall at `R_CTL`, the pill glass, `T_SM` words
/// after an `ICON_SM` glyph in `TEXT_2`. The caller adds the press and the
/// entrance.
pub fn glass_pill(
    id: impl Into<ElementId>,
    kind: Pill,
    glyph: Option<&'static str>,
    label: impl Into<SharedString>,
) -> Stateful<GlassSurface> {
    let pill = glass(Glass::Pill)
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .h(px(theme::CTL_SM))
        .rounded(px(theme::R_CTL))
        .font_family(theme::FONT_UI)
        .text_size(px(theme::T_SM))
        .line_height(px(theme::LH_SM))
        .whitespace_nowrap()
        .cursor_pointer();
    let pill = match kind {
        Pill::Cite => pill
            .gap(px(theme::S3))
            .px(px(theme::S4))
            .font_weight(theme::W_LABEL)
            .text_color(rgb(theme::TEXT)),
        Pill::ToEnd => pill
            .gap(px(theme::S2))
            .pl(px(theme::S3))
            .pr(px(theme::S4))
            .font_weight(theme::W_BODY)
            .text_color(rgb(theme::TEXT_2)),
    };
    pill.children(glyph.map(|glyph| icons::icon(glyph, theme::ICON_SM, theme::TEXT_2)))
        .child(label.into())
}

/// The Cite pill as a button: `press` cites the selection. With none the
/// selection is too long to cite, and the pill says so.
pub fn cite_button(
    id: impl Into<ElementId>,
    press: Option<impl Fn(&mut Window, &mut App) + 'static>,
) -> Stateful<GlassSurface> {
    match press {
        Some(press) => glass_pill(id, Pill::Cite, Some(icons::QUOTE), "Cite")
            .on_click(move |_, window, cx| press(window, cx)),
        None => glass_pill(id, Pill::Cite, None, "Shorten selection")
            .cursor_default()
            .opacity(theme::ICON_DISABLED_OPACITY)
            .tooltip(crate::menu::tooltip("Selection is too long to cite")),
    }
}
