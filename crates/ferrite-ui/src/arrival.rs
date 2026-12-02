//! Streamed words sharpening out of a blur: the prototype's `word-in`. A
//! word fades in over [`motion::STREAM_FADE`] (500ms
//! `cubic-bezier(.165,.84,.44,1)`) as it sharpens from a blur of
//! `theme::WORD_IN.blur` and settles `WORD_IN.rise` up. A glyph is drawn
//! from rasters blurred at a few steps ([`ladder`]: none, then the full blur
//! halved down), each rasterized once into the sprite atlas; a blur between
//! two steps cross-fades the two nearest.
//!
//! A word in flight is not its host's to draw: a cached view drawn again
//! every frame for half a second would rebuild everything above it too. The
//! host lays each word out and hands it over as it arrives
//! ([`Arrivals::arrive`]); [`Arrivals`], a view of its own drawn over the
//! host, paints the words in flight and asks for its own next frame while
//! one moves, as the loops overlay does (ADR 0011); and the host draws each
//! word itself once it has settled ([`Arrivals::settle`]).

use std::{collections::VecDeque, time::Instant};

use gpui::{point, prelude::*, px, Context, FontId, GlyphId, Hsla, Pixels, Point, Window};

use crate::{motion, theme};

/// One glyph of an arriving word where the host laid it out: its origin on
/// the baseline, in the window.
#[derive(Clone, Copy, Debug)]
pub struct ArrivingGlyph {
    pub origin: Point<Pixels>,
    pub font_id: FontId,
    pub glyph_id: GlyphId,
    pub font_size: Pixels,
    pub color: Hsla,
}

#[derive(Clone)]
struct Word {
    glyphs: Vec<ArrivingGlyph>,
    arrived: Instant,
}

/// The view over a host that paints the host's words in flight, oldest
/// first.
#[derive(Default)]
pub struct Arrivals {
    words: VecDeque<Word>,
}

impl Arrivals {
    /// A word arrived `at`, on the app's clock (`BackgroundExecutor::now`):
    /// it sharpens in from then.
    pub fn arrive(&mut self, glyphs: Vec<ArrivingGlyph>, at: Instant, cx: &mut Context<Self>) {
        self.words.push_back(Word {
            glyphs,
            arrived: at,
        });
        cx.notify();
    }

    /// How many words, oldest first, have settled by `now`: the host draws
    /// them from now on, and they are forgotten here.
    pub fn settle(&mut self, now: Instant) -> usize {
        let fade = motion::STREAM_FADE.duration();
        let settled = self
            .words
            .iter()
            .take_while(|word| now.saturating_duration_since(word.arrived) >= fade)
            .count();
        self.words.drain(..settled);
        settled
    }
}

impl Render for Arrivals {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let words: Vec<Word> = self.words.iter().cloned().collect();
        gpui::canvas(
            |_, _, _| {},
            move |_, _, window, cx| {
                for word in &words {
                    let progress =
                        motion::played_since(word.arrived, motion::STREAM_FADE, window, cx);
                    for glyph in &word.glyphs {
                        paint_glyph(glyph, progress, window);
                    }
                }
            },
        )
        .absolute()
        .inset_0()
    }
}

/// Paints `glyph` `progress` of the way in: 0 as it arrives (clear, blurred
/// and low), 1 settled (the sharp glyph where it was laid out).
pub fn paint_glyph(glyph: &ArrivingGlyph, progress: f32, window: &mut Window) {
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
    use std::time::Duration;

    use gpui::{Entity, TestAppContext, TextRun, VisualTestContext};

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

    /// `text`'s glyphs, laid out on one line from the window's top left.
    fn laid_out(text: &str, window: &mut Window) -> Vec<ArrivingGlyph> {
        let size = px(theme::T_MD);
        let run = TextRun {
            len: text.len(),
            font: gpui::font(theme::FONT_UI),
            color: gpui::rgb(theme::TEXT).into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(text.to_owned().into(), size, &[run], None);
        line.runs
            .iter()
            .flat_map(|run| {
                run.glyphs.iter().map(|glyph| ArrivingGlyph {
                    origin: point(glyph.position.x, line.ascent),
                    font_id: run.font_id,
                    glyph_id: glyph.id,
                    font_size: size,
                    color: gpui::rgb(theme::TEXT).into(),
                })
            })
            .collect()
    }

    /// Steps the display a frame of 1/60s; how many frames were asked for.
    fn frame(cx: &mut VisualTestContext) -> usize {
        cx.executor().advance_clock(Duration::from_micros(16_667));
        let frames = cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        frames
    }

    fn settle(arrivals: &Entity<Arrivals>, cx: &mut VisualTestContext) -> usize {
        let now = cx.executor().now();
        arrivals.update(cx, |arrivals, _| arrivals.settle(now))
    }

    #[gpui::test]
    fn a_word_moves_for_its_fade_and_is_then_the_hosts(cx: &mut TestAppContext) {
        motion::testing::drive();
        let (arrivals, cx) = cx.add_window_view(|_, _| Arrivals::default());
        let glyphs = cx.update(|window, _| laid_out("Ferrite", window));
        let arrived = cx.executor().now();
        arrivals.update(cx, |arrivals, cx| arrivals.arrive(glyphs, arrived, cx));
        cx.run_until_parked();

        let mut moving = 0;
        while frame(cx) > 0 {
            moving += 1;
            assert!(moving < 60, "the frames stop");
            if moving == 15 {
                assert_eq!(
                    settle(&arrivals, cx),
                    0,
                    "mid-flight the word is the overlay's"
                );
            }
        }
        assert!(
            (29..=31).contains(&moving),
            "a frame a display frame for 500ms: {moving}"
        );
        assert_eq!(settle(&arrivals, cx), 1, "settled, the host draws it");
        assert!(arrivals.read_with(cx, |arrivals, _| arrivals.words.is_empty()));
    }
}
