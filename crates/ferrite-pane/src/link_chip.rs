//! Inline chips in prose (the prototype's `.fchip`): a link to a file or to
//! a Thread is a chip `CTL_XS` high on `GLASS` in a `LINE_2` ring at
//! `R_CHIP`, `S3` in at its sides: an `ICON_SM` icon and, `S2` after it, the
//! name in `T_SM` mono `TEXT`, each scaled with the reading size. Under the
//! pointer its fill goes to `GLASS_HOVER`. It stands at the top of its line,
//! which it grows to `file_chip_line`, as the prototype's does. The native
//! Markdown flow reserves the size the renderer returns and wraps the chip
//! atomically, so the name is measured in the face and size it is drawn in.
use gpui::prelude::*;
use gpui::{
    canvas, div, fill, px, rgb, AnyElement, App, Div, Pixels, ShapedLine, SharedString, Size,
    TextAlign, TextRun, Window,
};

use ferrite_ui::{icons, theme};

/// What a chip says: its icon and accent, the name, and a `:line` that gives
/// way only once none of the name is left.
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

    /// What a chip holds besides its words: its pads, the icon and its gap.
    fn around(&self) -> Pixels {
        self.pad * 2. + px(self.icon) + self.gap
    }
}

/// A chip's name and, right after it, its location.
struct Words {
    name: ShapedLine,
    location: ShapedLine,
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

    /// The words in `room`: where they are wider, the name gives way to the
    /// location.
    fn words(&self, text_size: Pixels, room: Pixels, window: &Window) -> Words {
        let mut face = window.text_style();
        face.font_family = theme::FONT_CODE.into();
        face.font_weight = theme::W_BODY;
        face.font_style = gpui::FontStyle::Normal;
        // `text` whole, or cut to `room` with an ellipsis, or nothing where
        // not even that fits.
        let fit = |text: &str, ink: u32, room: Pixels| {
            if text.is_empty() {
                return ShapedLine::default();
            }
            let system = window.text_system();
            let shape = |text, runs: &[TextRun]| system.shape_line(text, text_size, runs, None);
            let whole = SharedString::from(text.to_owned());
            let runs = [TextRun {
                color: rgb(ink).into(),
                ..face.to_run(text.len())
            }];
            let line = shape(whole.clone(), &runs);
            if line.width() <= room {
                return line;
            }
            let (cut, runs) = system
                .line_wrapper(face.font(), text_size)
                .truncate_line_end_shaped(whole, &line, room, "…", &runs);
            let line = shape(cut, &runs);
            if line.width() <= room { line } else { ShapedLine::default() }
        };
        let quiet = if on_selection(window) { self.ink } else { theme::TEXT_2 };
        let location = fit(self.location, quiet, room);
        let name = fit(self.name, self.ink, room - location.width());
        Words { name, location }
    }

    /// The chip's width: its words, the name and the location each rounded up
    /// with 1px to spare, and what is around them. At least
    /// `INLINE_FILE_MIN_W`; a name that would take it past
    /// `INLINE_FILE_MAX_W` is cut, and the chip is as wide as what is left.
    pub(crate) fn width(&self, size: Pixels, window: &mut Window) -> Pixels {
        let metrics = Metrics::at(size);
        let max = px(theme::INLINE_FILE_MAX_W);
        let words = self.words(metrics.text, max - metrics.around(), window);
        let text = words.name.width().ceil() + words.location.width().ceil() + px(1.);
        (metrics.around() + text)
            .ceil()
            .clamp(px(theme::INLINE_FILE_MIN_W), max)
    }

    /// The chip drawn `width` wide at the top of a line `line` tall, or as
    /// wide as its owner where that is less, its words cut to it (`words`).
    /// In a selection all its words are in the name's ink, on
    /// `CHIP_SELECTED`. It is not interactive: its owner wraps it in the
    /// press.
    pub(crate) fn face(&self, size: Pixels, width: Pixels, line: Pixels) -> Div {
        let metrics = Metrics::at(size);
        let (icon, ink) = (self.icon, self.ink);
        let name = SharedString::from(self.name.to_owned());
        let location = SharedString::from(self.location.to_owned());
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
                .hover(|style| style.bg(theme::GLASS_HOVER))
                .relative()
                .child(
                    canvas(
                        |_, _, _| {},
                        |bounds, _, window, _| {
                            if on_selection(window) {
                                let shade = fill(bounds, theme::CHIP_SELECTED);
                                window.paint_quad(shade.corner_radii(px(theme::R_CHIP)));
                            }
                        },
                    )
                    .absolute()
                    .inset_0(),
                )
                .child(icons::icon(self.icon, metrics.icon, self.ink))
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, cx| {
                            let chip = Chip {
                                icon,
                                ink,
                                name: &name,
                                location: &location,
                            };
                            let words = chip.words(metrics.text, bounds.size.width, window);
                            let mut at = bounds.origin;
                            for line in [words.name, words.location] {
                                let _ = line.paint(
                                    at,
                                    bounds.size.height,
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                );
                                at.x += line.width();
                            }
                        },
                    )
                    .flex_1()
                    .min_w_0()
                    .h(metrics.text),
                ),
        )
    }
}

/// Whether what is painted now stands on selected text
/// (`TextView::link_renderer`).
fn on_selection(window: &Window) -> bool {
    window.text_style().background_color.is_some()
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
