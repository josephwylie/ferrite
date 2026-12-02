//! Streamed words sharpening out of a blur: the prototype's `word-in`. A
//! word fades in over [`motion::STREAM_FADE`] (500ms
//! `cubic-bezier(.165,.84,.44,1)`) as it sharpens from a blur of
//! `theme::WORD_IN.blur` and settles `WORD_IN.rise` up. A glyph is drawn
//! from rasters blurred at a few steps ([`ladder`]: none, then the full blur
//! halved down), each rasterized once into the sprite atlas; a blur between
//! two steps cross-fades the two nearest.
//!
//! The transcript's text view hands over each glyph of a run still arriving
//! (`TextFresh::paint`), where its line would have painted it.

use gpui::{point, px, DivertedGlyph, Pixels, Window};

use crate::theme;

/// Paints `glyph` `progress` of the way in: 0 as it arrives (clear, blurred
/// and low), 1 settled (the sharp glyph where it was laid out).
pub fn paint_glyph(glyph: &DivertedGlyph, progress: f32, window: &mut Window) {
    let theme::WordIn { blur, rise } = theme::WORD_IN;
    let origin = glyph.origin + point(Pixels::ZERO, px(rise * (1. - progress)));
    for (step, share) in mix(blur * (1. - progress)) {
        let color = glyph.color.opacity(progress * share);
        if color.a <= 0. {
            continue;
        }
        let _ = window.paint_glyph_blurred(
            origin,
            glyph.font_id,
            glyph.glyph_id,
            glyph.font_size,
            color,
            px(step),
        );
    }
}

/// The blurs a glyph sharpens through, each one raster: none, then the full
/// blur halved down three times.
fn ladder() -> [f32; 5] {
    let full = theme::WORD_IN.blur;
    [0., full / 8., full / 4., full / 2., full]
}

/// The two steps of the ladder nearest `blur`, under and over it, and each
/// one's share of the glyph's ink.
fn mix(blur: f32) -> [(f32, f32); 2] {
    let ladder = ladder();
    let over = ladder
        .iter()
        .position(|&step| step >= blur)
        .unwrap_or(ladder.len() - 1);
    if over == 0 {
        return [(ladder[0], 1.), (ladder[0], 0.)];
    }
    let (under, step) = (ladder[over - 1], ladder[over]);
    let toward = ((blur - under) / (step - under)).clamp(0., 1.);
    [(under, 1. - toward), (step, toward)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blur_between_two_steps_cross_fades_the_two() {
        assert_eq!(ladder(), [0., 0.5, 1., 2., 4.]);
        assert_eq!(mix(3.), [(2., 0.5), (4., 0.5)]);
        assert_eq!(mix(0.75), [(0.5, 0.5), (1., 0.5)]);
        assert_eq!(mix(4.), [(2., 0.), (4., 1.)], "the full blur is one raster");
        assert_eq!(
            mix(0.),
            [(0., 1.), (0., 0.)],
            "a settled glyph is the sharp one"
        );
    }
}
