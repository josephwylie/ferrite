//! Inline chips in prose (the prototype's `.fchip`): a link to a file or to
//! a Thread is a chip `CTL_XS` high on `GLASS` in a `LINE_2` ring at
//! `R_CHIP`, `S3` in at its sides: an `ICON_SM` icon and, `S2` after it, the
//! name in `T_SM` mono `TEXT`, each scaled with the reading size. Under the
//! pointer its fill goes to `GLASS_HOVER`. It stands at the top of its line,
//! which it grows to `file_chip_line`, as the prototype's does. The native
//! Markdown flow reserves the size the renderer returns and wraps the chip
//! atomically, so the name is measured in the face and size it is drawn in.
use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, App, Div, Pixels, SharedString, Size, Window};

use ferrite_ui::{icons, theme};

/// What a chip says: its icon and accent, the name, and a `:line` that never
/// gives way to an ellipsis.
pub(crate) struct Chip<'a> {
    pub icon: &'static str,
    pub ink: u32,
    pub name: &'a str,
    pub location: &'a str,
}

/// A chip's metrics at prose size `size`.
struct Metrics {
    text: Pixels,
    icon: f32,
    gap: Pixels,
    pad: Pixels,
    height: Pixels,
}

impl Metrics {
    fn at(size: Pixels) -> Self {
        let size = f32::from(size);
        Self {
            text: px(theme::tx_scaled(theme::T_SM, size)),
            icon: theme::tx_scaled(theme::ICON_SM, size),
            gap: px(theme::tx_scaled(theme::S2, size)),
            pad: px(theme::tx_scaled(theme::S3, size)),
            height: px(theme::tx_scaled(theme::CTL_XS, size)),
        }
    }
}

impl Chip<'_> {
    /// The line a chip stands on at prose size `size`, never shorter than
    /// the prose's own `line`.
    pub(crate) fn line(size: Pixels, line: Pixels) -> Pixels {
        line.max(px(theme::file_chip_line(f32::from(size))))
    }

    /// The chip's own height at prose size `size`.
    pub(crate) fn height(size: Pixels) -> Pixels {
        Metrics::at(size).height
    }

    /// The chip's width: its pads, the icon, its gap, the name and the
    /// location each shaped whole and rounded up with 1px to spare, so a
    /// name that fits is never ellipsized. Clamped to
    /// `INLINE_FILE_MIN_W`…`INLINE_FILE_MAX_W`.
    pub(crate) fn width(&self, size: Pixels, window: &mut Window) -> Pixels {
        let metrics = Metrics::at(size);
        let mut face = window.text_style();
        face.font_family = theme::FONT_CODE.into();
        face.font_weight = theme::W_BODY;
        face.font_style = gpui::FontStyle::Normal;
        let shaped = |text: &str| {
            if text.is_empty() {
                return px(0.);
            }
            window
                .text_system()
                .shape_line(
                    SharedString::from(text.to_owned()),
                    metrics.text,
                    &[face.to_run(text.len())],
                    None,
                )
                .width()
                .ceil()
        };
        let text = shaped(self.name) + shaped(self.location) + px(1.);
        (metrics.pad * 2. + px(metrics.icon) + metrics.gap + text)
            .ceil()
            .clamp(px(theme::INLINE_FILE_MIN_W), px(theme::INLINE_FILE_MAX_W))
    }

    /// The chip drawn `width` wide at the top of a line `line` tall, or as
    /// wide as its owner where that is less, its name ellipsized. It is not
    /// interactive: its owner wraps it in the press.
    pub(crate) fn face(&self, size: Pixels, width: Pixels, line: Pixels) -> Div {
        let metrics = Metrics::at(size);
        div().w(width).max_w_full().h(line).child(
            div()
                .flex()
                .items_center()
                .gap(metrics.gap)
                .w_full()
                .h(metrics.height)
                // The prototype's ring is inside its edge; this hairline
                // takes room, so the pad gives it back.
                .px(metrics.pad - px(theme::HAIRLINE_W))
                .min_w_0()
                .rounded(px(theme::R_CHIP))
                .bg(theme::GLASS)
                .border_1()
                .border_color(theme::LINE_2)
                .font_family(theme::FONT_CODE)
                .font_weight(theme::W_BODY)
                .text_size(metrics.text)
                .line_height(metrics.text)
                .text_color(rgb(self.ink))
                .whitespace_nowrap()
                .not_italic()
                .hover(|style| style.bg(theme::GLASS_HOVER))
                .child(icons::icon(self.icon, metrics.icon, self.ink))
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .child(SharedString::from(self.name.to_owned())),
                        )
                        .when(!self.location.is_empty(), |name| {
                            name.child(
                                div()
                                    .flex_none()
                                    .text_color(rgb(theme::TEXT_2))
                                    .child(SharedString::from(self.location.to_owned())),
                            )
                        }),
                ),
        )
    }
}

/// A Thread linked in prose, `[title](ferrite-thread:12)`: the thread's
/// icon and title as a chip; a press asks the transcript's owner to open it
/// (`TranscriptEvent::OpenThread`). T3's chip leads with the project's
/// favicon; Ferrite's links carry only the Thread, so it leads with the
/// Thread's own glyph.
pub(crate) fn thread_chip(
    thread: ferrite_core::ThreadId,
    title: &str,
    scope: Option<SharedString>,
    window: &mut Window,
) -> (Size<Pixels>, AnyElement) {
    let size = window.text_style().font_size.to_pixels(window.rem_size());
    let line = Chip::line(size, window.line_height());
    let chip = Chip {
        icon: icons::MESSAGES_SQUARE,
        ink: theme::TEXT,
        name: title.trim(),
        location: "",
    };
    let width = chip.width(size, window);
    let selector = format!("thread-link-{}", thread.get());
    let element = div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .relative()
        .w(width)
        .max_w_full()
        .h(line)
        .cursor_pointer()
        .tooltip(ferrite_ui::menu::tooltip("Open thread"))
        .on_click(move |_, window: &mut Window, cx: &mut App| {
            gpui::base::TextSelection::end(window, cx);
            cx.stop_propagation();
            if let Some(scope) = &scope {
                crate::file_links::open_thread(scope, thread, window, cx);
            }
        })
        .child(chip.face(size, width, line));
    (gpui::size(width, line), element.into_any_element())
}
