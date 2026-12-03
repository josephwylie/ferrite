//! A line's width in the UI face, summed a character at a time as each
//! lays out alone: what gpui's truncation sums
//! (`LineWrapper::width_for_char`). A sum without kerning errs wide, which
//! keeps a name whole. Each character's width is laid out once per face,
//! size and weight and kept: a CoreText line per character on every build
//! was most of a list's draw time.

use std::cell::RefCell;
use std::collections::HashMap;

use gpui::{px, App, FontWeight};

use crate::theme::FONT_UI;

thread_local! {
    /// Each character's width, by face, size and character.
    static ADVANCES: RefCell<HashMap<(gpui::FontId, u32, char), f32>> = RefCell::default();
}

/// `text`'s width in the UI face at `size` and `weight`.
pub fn ui(cx: &App, text: &str, size: f32, weight: FontWeight) -> f32 {
    let system = cx.text_system();
    let font = gpui::Font {
        weight,
        ..gpui::font(FONT_UI)
    };
    let id = system.resolve_font(&font);
    ADVANCES.with_borrow_mut(|advances| {
        text.chars()
            .map(|ch| {
                *advances
                    .entry((id, size.to_bits(), ch))
                    .or_insert_with(|| f32::from(system.layout_width(id, px(size), ch)))
            })
            .sum()
    })
}
