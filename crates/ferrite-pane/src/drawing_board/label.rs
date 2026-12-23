//! Where a label's words stand on a picture: whole and inside it, however
//! near its edge they were put.
use super::{Picture, Spot, LABEL_LINE, LABEL_SIZE};
use ferrite_ui::theme;
use gpui::{px, App, Font, LineFragment, TextRun, TextSystem, WindowTextSystem};
use std::sync::Arc;

fn font() -> Font {
    Font {
        weight: theme::W_LABEL,
        ..gpui::font(theme::FONT_UI)
    }
}

/// How wide the window draws `line` in text of `size`, its fallback faces
/// among it: the width the sent file holds the line to.
pub fn width(line: &str, size: f64, text: &Arc<TextSystem>) -> f64 {
    let run = TextRun {
        len: line.len(),
        font: font(),
        ..Default::default()
    };
    let laid = WindowTextSystem::new(text.clone()).layout_line(line, px(size as f32), &[run], None);
    f64::from(f32::from(laid.width))
}

/// `words` in the lines the picture's width takes, and where they start: at
/// `at`, or as far back from the right and the bottom edge as they need.
/// The lines are kept in the mark, so all that draws it breaks it the same.
pub(super) fn placed(at: Spot, words: &str, picture: &Picture, cx: &App) -> (Spot, String) {
    let size = LABEL_SIZE * picture.unit;
    let text = cx.text_system();
    // The renderers round a glyph's place each in its own way.
    let room = (picture.width - size / 4.).max(size);
    let ends: Vec<usize> = text
        .line_wrapper(font(), px(size as f32))
        .wrap_line(&[LineFragment::text(words)], px(room as f32))
        .map(|end| end.ix)
        .chain([words.len()])
        .collect();
    let mut from = 0;
    let lines: Vec<&str> = ends
        .into_iter()
        .map(|end| words[std::mem::replace(&mut from, end)..end].trim())
        .collect();
    let widest = lines.iter().map(|line| width(line, size, text)).fold(0., f64::max);
    let height = lines.len() as f64 * LABEL_LINE * size;
    let at = Spot {
        x: at.x.min(room - widest).max(0.),
        y: at.y.min(picture.height - height).max(0.),
    };
    (at, lines.join("\n"))
}
