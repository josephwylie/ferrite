//! How a paragraph is wrapped and drawn, by what is painted.

use super::file_link_tests::{fixture, LinkFixture};
use super::*;
use gpui::base::ElementExt as _;
use gpui::{Bounds, Modifiers, MouseButton, TestAppContext, VisualTestContext};

/// The test platform's text system with the code face half again as
/// wide as the prose's, as Geist Mono is wider than the UI face, and taller
/// above its baseline, and
/// the UI face's `1` half as wide as its other digits without `tnum`, and
/// its strong weight a tenth wider than its body's. `AV` is shaped half a
/// character wider than an `A` and a `V`, as kerning may leave a pair, `=>`
/// two thirds of one narrower, as Inter draws its arrow, and a joined Arabic
/// letter half as wide as one alone. A tab reaches the next stop, as CoreText
/// sets it. A letter's raster is as wide as its advance, and a space has none.
/// What U+200D joins to a character is drawn as part of it. It keeps every
/// text it is asked to shape.
#[derive(Default)]
pub(crate) struct WideCode {
    shaped: std::sync::Mutex<Vec<String>>,
}

impl WideCode {
    const CODE: gpui::FontId = gpui::FontId(2);
    const TABULAR: gpui::FontId = gpui::FontId(3);
    const STRONG: gpui::FontId = gpui::FontId(4);
    const SPACE: gpui::GlyphId = gpui::GlyphId(0);
    const TAB_STOP: gpui::Pixels = px(28.);

    fn scale(font_id: gpui::FontId) -> f32 {
        match font_id {
            Self::CODE => 1.5,
            Self::STRONG => 1.1,
            _ => 1.,
        }
    }

    /// How far a face reaches above its baseline, in ems.
    fn ascent(font_id: gpui::FontId) -> f32 {
        if font_id == Self::CODE { 1.6 } else { 1. }
    }

    fn char_scale(font_id: gpui::FontId, ch: char) -> f32 {
        let narrow = ch == '1' && font_id != Self::CODE && font_id != Self::TABULAR;
        if narrow { 0.5 } else { Self::scale(font_id) }
    }
}

impl gpui::PlatformTextSystem for WideCode {
    fn add_fonts(&self, _: Vec<std::borrow::Cow<'static, [u8]>>) -> gpui::Result<()> {
        Ok(())
    }
    fn all_font_names(&self) -> Vec<String> {
        Vec::new()
    }
    fn font_id(&self, font: &gpui::Font) -> gpui::Result<gpui::FontId> {
        Ok(if font.family.as_ref() == theme::FONT_CODE {
            Self::CODE
        } else if font.features.tag_value_list().contains(&("tnum".into(), 1)) {
            Self::TABULAR
        } else if font.weight >= theme::W_STRONG {
            Self::STRONG
        } else {
            gpui::FontId(1)
        })
    }
    fn font_metrics(&self, font_id: gpui::FontId) -> gpui::FontMetrics {
        let metrics = gpui::NoopTextSystem.font_metrics(font_id);
        gpui::FontMetrics {
            ascent: metrics.units_per_em as f32 * Self::ascent(font_id),
            ..metrics
        }
    }
    fn typographic_bounds(
        &self,
        font_id: gpui::FontId,
        glyph: gpui::GlyphId,
    ) -> gpui::Result<gpui::Bounds<f32>> {
        gpui::NoopTextSystem.typographic_bounds(font_id, glyph)
    }
    fn advance(
        &self,
        font_id: gpui::FontId,
        glyph: gpui::GlyphId,
    ) -> gpui::Result<gpui::Size<f32>> {
        let advance = gpui::NoopTextSystem.advance(font_id, glyph)?;
        Ok(gpui::size(advance.width * Self::scale(font_id), 0.))
    }
    fn glyph_for_char(&self, font_id: gpui::FontId, ch: char) -> Option<gpui::GlyphId> {
        gpui::NoopTextSystem.glyph_for_char(font_id, ch)
    }
    fn glyph_raster_bounds(
        &self,
        params: &gpui::RenderGlyphParams,
    ) -> gpui::Result<gpui::Bounds<gpui::DevicePixels>> {
        if params.glyph_id == Self::SPACE {
            return Ok(Default::default());
        }
        let em = f32::from(params.font_size) * params.scale_factor;
        let side = |length: f32| gpui::DevicePixels(length.round() as i32);
        Ok(gpui::Bounds::new(
            gpui::point(side(0.), side(-em * 0.5)),
            gpui::size(side(em * 0.6 * Self::scale(params.font_id)), side(em * 0.5)),
        ))
    }
    fn rasterize_glyph(
        &self,
        params: &gpui::RenderGlyphParams,
        bounds: gpui::Bounds<gpui::DevicePixels>,
    ) -> gpui::Result<(gpui::Size<gpui::DevicePixels>, Vec<u8>)> {
        gpui::NoopTextSystem.rasterize_glyph(params, bounds)
    }
    fn layout_line(
        &self,
        text: &str,
        font_size: gpui::Pixels,
        runs: &[gpui::FontRun],
    ) -> gpui::LineLayout {
        self.shaped.lock().unwrap().push(text.into());
        let mut layout = gpui::NoopTextSystem.layout_line(text, font_size, &[]);
        let em = font_size * 0.6;
        let mut x = px(0.);
        let mut start = 0;
        let mut prev = None;
        layout.runs = runs
            .iter()
            .map(|run| {
                let glyphs = text[start..start + run.len]
                    .char_indices()
                    .filter(|(ix, ch)| {
                        let joined = |ch| ch == '\u{200d}';
                        !joined(*ch) && !text[..start + ix].ends_with(joined)
                    })
                    .map(|(ix, ch)| {
                        let arabic = |ch| ('\u{600}'..='\u{6ff}').contains(&ch);
                        let before = prev.replace(ch);
                        x += em
                            * match (before, ch) {
                                (Some('A'), 'V') => 0.5,
                                (Some('='), '>') => -2. / 3.,
                                (Some(before), _) if arabic(before) && arabic(ch) => -0.5,
                                _ => 0.,
                            };
                        let glyph = gpui::ShapedGlyph {
                            id: if ch == ' ' {
                                Self::SPACE
                            } else {
                                gpui::GlyphId(ch.len_utf16() as u32)
                            },
                            position: gpui::point(x, px(0.)),
                            index: start + ix,
                            is_emoji: false,
                        };
                        if ch == '\t' {
                            x = Self::TAB_STOP * ((x / Self::TAB_STOP).floor() + 1.);
                        } else {
                            x += em * Self::char_scale(run.font_id, ch);
                        }
                        glyph
                    })
                    .collect();
                start += run.len;
                gpui::ShapedRun {
                    font_id: run.font_id,
                    glyphs,
                }
            })
            .collect();
        layout.width = x;
        layout.ascent =
            font_size * runs.iter().map(|run| Self::ascent(run.font_id)).fold(0., f32::max);
        layout
    }
    fn recommended_rendering_mode(
        &self,
        font_id: gpui::FontId,
        font_size: gpui::Pixels,
    ) -> gpui::TextRenderingMode {
        gpui::NoopTextSystem.recommended_rendering_mode(font_id, font_size)
    }
}

/// A line of inline code chips and a file chip wraps at what it draws:
/// the code is measured in its mono face, so the chip after it never
/// runs past the view's edge. The test
/// platform shapes every face alike, so `WideCode` widens the code face.
#[test]
fn code_before_a_file_chip_wraps_inside_the_column() {
    let source = "Changed `apple` to `banana` and `cherry` so it now reads `banana 1` in [f01.txt](f01.txt) and I started one background subagent to count the `.txt` files.";
    let mut cx = gpui::HeadlessAppContext::new(std::sync::Arc::new(WideCode::default()));
    cx.update(|cx| {
        crate::pane::init_components(cx);
        ferrite_ui::register_fonts(cx);
    });
    let selector = Box::leak(
        format!("file-attachment-{}", std::env::temp_dir().join("f01.txt").display())
            .into_boxed_str(),
    );
    for width in (240..=560).step_by(4) {
        let width = px(width as f32);
        let window = cx
            .open_window(gpui::size(width, px(400.)), |window, cx| {
                let preview = crate::preview::Preview::new(cx);
                let view = cx.new(|_| LinkFixture {
                    cache: TextCache::default(),
                    source: source.into(),
                    cwd: std::env::temp_dir(),
                    preview,
                    font_size: theme::T_MD,
                    line_height: None,
                });
                cx.new(|cx| gpui::component::Root::new(view, window, cx).bordered(false))
            })
            .unwrap();
        cx.run_until_parked();
        let chip = cx
            .update_window(window.into(), |_, window, cx| {
                let _ = window.draw(cx);
                window.debug_bounds(selector)
            })
            .unwrap()
            .expect("the file chip");
        assert!(
            chip.right() <= width,
            "the chip ends inside the view at {width:?}: {chip:?}"
        );
    }
}

/// One paragraph in a column, in a window with room past the column's
/// edge, every word of it marked: each mark is painted where its word is.
struct MarkedColumn {
    cache: TextCache,
    source: SharedString,
    preview: crate::preview::Preview,
    width: gpui::Pixels,
}

impl gpui::Render for MarkedColumn {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        self.cache
            .file_context(Some(&std::env::temp_dir()), &self.preview);
        let words = |text: &str| {
            text.split_whitespace()
                .map(|word| {
                    let start = word.as_ptr() as usize - text.as_ptr() as usize;
                    start..start + word.len()
                })
                .collect()
        };
        gpui::div().size_full().child(
            gpui::div()
                .ml(px(100.))
                .w(self.width)
                .text_size(px(theme::T_MD))
                .line_height(px(theme::prose_line_height(theme::T_MD)))
                .child(
                    Markdown::new("marked-column", self.source.clone(), self.cache.clone())
                        .pretty()
                        .find(Some(gpui::base::text::TextFind {
                            needle: "every word".into(),
                            case_sensitive: true,
                            found: Some(std::rc::Rc::new(words)),
                            active: None,
                            wash: gpui::red(),
                            active_wash: gpui::red(),
                            active_ink: gpui::red(),
                            radius: px(0.),
                            overhang: px(0.),
                            report: Default::default(),
                        })),
                )
                .text_selection_scope(gpui::base::TextSelectionScopeId::default()),
        )
    }
}

/// A [`MarkedColumn`] in its window.
struct Column {
    cx: gpui::HeadlessAppContext,
    view: gpui::WeakEntity<MarkedColumn>,
    window: gpui::AnyWindowHandle,
    font: std::sync::Arc<WideCode>,
}

/// What a column painted, its left edge at 0.
struct Painted {
    /// One for each word, or more for one broken over lines.
    marks: Vec<Bounds<f32>>,
    /// Behind the code chips and the file chips.
    boxes: Vec<Bounds<f32>>,
    letters: Vec<(Bounds<f32>, gpui::Hsla)>,
    underlines: Vec<Bounds<f32>>,
    /// Every filled box but the marks, the lowest first.
    grounds: Vec<(Bounds<f32>, gpui::Hsla)>,
}

impl Column {
    fn open(source: &str) -> Self {
        let font = std::sync::Arc::new(WideCode::default());
        let mut cx = gpui::HeadlessAppContext::new(font.clone());
        cx.update(|cx| {
            crate::pane::init_components(cx);
            ferrite_ui::register_fonts(cx);
        });
        let view = cx.update(|cx| {
            let preview = crate::preview::Preview::new(cx);
            cx.new(|_| MarkedColumn {
                cache: TextCache::default(),
                source: source.to_owned().into(),
                preview,
                width: px(600.),
            })
        });
        let window = cx
            .open_window(gpui::size(px(900.), px(4_000.)), |window, cx| {
                cx.new(|cx| gpui::component::Root::new(view.clone(), window, cx).bordered(false))
            })
            .unwrap()
            .into();
        cx.run_until_parked();
        Self { cx, view: view.downgrade(), window, font }
    }

    fn update(&mut self, change: impl FnOnce(&mut MarkedColumn)) {
        self.cx
            .update(|cx| {
                self.view.update(cx, |view, cx| {
                    change(view);
                    cx.notify();
                })
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    fn at(&mut self, width: f32) -> Painted {
        self.update(|view| view.width = px(width));
        self.cx
            .update_window(self.window, |_, window, cx| {
                let _ = window.draw(cx);
                let scale = window.scale_factor();
                let in_column = |bounds: Bounds<gpui::ScaledPixels>| {
                    let mut bounds = bounds.map(|at| at.0 / scale);
                    bounds.origin.x -= 100.;
                    bounds
                };
                let quads = window.painted_quads();
                let filled = |ground: gpui::Hsla| {
                    quads
                        .iter()
                        .filter(|quad| quad.background == ground.into())
                        .map(|quad| in_column(quad.bounds))
                        .collect()
                };
                Painted {
                    marks: filled(gpui::red()),
                    boxes: filled(theme::GLASS.hsla()),
                    letters: window
                        .painted_glyphs()
                        .into_iter()
                        .map(|(bounds, ink)| (in_column(bounds), ink))
                        .collect(),
                    underlines: window
                        .painted_underlines()
                        .into_iter()
                        .map(in_column)
                        .collect(),
                    grounds: quads
                        .iter()
                        .filter(|quad| quad.background != gpui::red().into())
                        .filter_map(|quad| Some((in_column(quad.bounds), quad.background.as_solid()?)))
                        .collect(),
                }
            })
            .unwrap()
    }

    fn event(&mut self, event: impl gpui::InputEvent) {
        self.cx
            .update_window(self.window, |_, window, cx| {
                window.dispatch_event(event.to_platform_input(), cx);
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    /// Moves the pointer to `to` in the column, with the left button held if
    /// it is `dragging`.
    fn point(&mut self, to: gpui::Point<f32>, dragging: bool) {
        self.event(gpui::MouseMoveEvent {
            position: in_window(to),
            pressed_button: dragging.then_some(MouseButton::Left),
            modifiers: Modifiers::default(),
        });
    }

    fn drag(&mut self, from: gpui::Point<f32>, to: gpui::Point<f32>) {
        self.event(gpui::MouseDownEvent {
            position: in_window(from),
            button: MouseButton::Left,
            click_count: 1,
            ..Default::default()
        });
        self.point(to, true);
        self.event(gpui::MouseUpEvent {
            position: in_window(to),
            button: MouseButton::Left,
            click_count: 1,
            ..Default::default()
        });
    }
}

/// Where a point of the column is in its window.
fn in_window(at: gpui::Point<f32>) -> gpui::Point<gpui::Pixels> {
    gpui::point(px(100. + at.x), px(at.y))
}

/// `boxes` by the line they stand on, from the top, each from the left.
fn lines(boxes: impl IntoIterator<Item = Bounds<f32>>) -> Vec<Vec<Bounds<f32>>> {
    let mut boxes = boxes.into_iter().collect::<Vec<_>>();
    boxes.sort_by(|a, b| a.center().y.total_cmp(&b.center().y));
    let mut lines: Vec<Vec<Bounds<f32>>> = Vec::new();
    for bounds in boxes {
        match lines.last_mut() {
            Some(line) if bounds.center().y - line[0].center().y < theme::T_MD / 2. => {
                line.push(bounds)
            }
            _ => lines.push(vec![bounds]),
        }
    }
    for line in &mut lines {
        line.sort_by(|a, b| a.left().total_cmp(&b.left()));
    }
    lines
}

/// Every word, code chip and file chip of a wrapped answer is drawn
/// inside its column and clear of every other, whatever the width it
/// wrapped at.
#[test]
fn a_line_of_chips_is_drawn_inside_its_column() {
    let mut out = Vec::new();
    for source in [
        "The change in [crates/ui/src/stamp.rs:191](crates/ui/src/stamp.rs:191) keeps `reconcile` from rebuilding the window; so `rendered_window` in [crates/core/src/activity.rs](crates/core/src/activity.rs) hands `Vec<Block>` over once; and `sync_members` reads [crates/core/src/rendered/window.rs:253](crates/core/src/rendered/window.rs:253) only when the row moved while `notes/plan.md` and `TranscriptBody::blocks` stay as they were; `reconcile` is not to be run on it or on any of its own.",
        "Run `cargo nextest run -p pane` and `cargo check --workspace` before [plan.md](plan.md), then `git push origin HEAD` once more.",
        "Run `cargo nextest run -p pane` and `cargo check --workspace` before the plan, then `git push origin HEAD` once more.",
        "The **first place the two widths disagree** is **strong prose** beside [plan.md](plan.md), **which is set in a wider face than the body** it stands in.",
        "The **first place the two widths disagree** is **strong prose** beside the plan, **which is set in a wider face than the body** it stands in.",
        "A line with [a site](https://example.com/a) and [plan.md](plan.md) on it, then [another site](https://example.com/b), is shaped as [one piece](https://example.com/c).",
        "A line with [a site](https://example.com/a) and no file on it, then [another site](https://example.com/b), is shaped as [one piece](https://example.com/c).",
        "Beside [plan.md](plan.md) the SAVED and PAVED rows of an AVID reader are each a little wider drawn than their letters add up to, so LAVA, JAVA and GUAVA do not fit where a sum says they do.",
        "Beside the plan the SAVED and PAVED rows of an AVID reader are each a little wider drawn than their letters add up to, so LAVA, JAVA and GUAVA do not fit where a sum says they do.",
    ] {
        let mut column = Column::open(source);
        for quarter in (4 * 200..=4 * 640).step_by(9) {
            let width = quarter as f32 / 4.;
            let marks = column.at(width).marks;
            assert!(marks.len() >= source.split_whitespace().count() / 2, "the words are marked");
            // A quad's edges lie on whole device pixels.
            let slack = 0.5;
            for (ix, mark) in marks.iter().enumerate() {
                if mark.left() < -slack || mark.right() > width + slack {
                    out.push(format!("{source:.20} at {width}: drawn {}..{}", mark.left(), mark.right()));
                }
                for other in &marks[..ix] {
                    let both = mark.intersect(other);
                    if both.size.width > slack && both.size.height > slack {
                        out.push(format!("{source:.20} at {width}: two marks at {both:?}"));
                    }
                }
            }
        }
    }
    assert!(out.is_empty(), "{} widths:\n{}", out.len(), out.join("\n"));
}

/// An answer's paragraph that wraps never ends on a lone word: it takes the
/// word before it along (CSS `text-wrap: pretty`).
#[test]
fn a_wrapped_answer_never_ends_on_a_lone_word() {
    let mut out = Vec::new();
    for source in [
        "nine greys became four surfaces and three corners in all of the panes of one window",
        "nine greys became four `surfaces` and three corners in `all` of the `panes` of one window",
        "nine greys became [plan.md](plan.md) and three corners in all of the panes of one window",
        "nine greys became four surfaces and three corners in all of the panes of [plan.md](plan.md)",
        "- nine greys became [plan.md](plan.md) and three `corners` in all of the panes of one window",
    ] {
        let mut column = Column::open(source);
        let mut wrapped = 0;
        for width in (260..640).step_by(3) {
            let lines = lines(column.at(width as f32).marks);
            wrapped += usize::from(lines.len() > 1);
            if lines.len() > 1 && lines[lines.len() - 1].len() == 1 {
                out.push(format!("{source:.40} at {width}"));
            }
        }
        assert!(wrapped > 100, "it wraps: {wrapped}");
    }
    assert!(out.is_empty(), "{} widths:\n{}", out.len(), out.join("\n"));
}

/// A row of characters drawn as fewer glyphs than they are fills each line,
/// and no line starts inside one of them.
#[test]
fn a_row_of_joined_emoji_fills_its_lines() {
    let family = "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}\u{200d}\u{1f466}";
    let row = family.repeat(90);
    for source in [row.clone(), format!("[plan.md](plan.md) {row}")] {
        let mut column = Column::open(&source);
        for width in [150., 203., 320., 411.] {
            let letters = column.at(width).letters;
            let mut lines = lines(letters.into_iter().map(|(at, _)| at));
            let glyphs = lines.iter().map(Vec::len).sum::<usize>();
            assert!((90..90 + "plan.md".len() + 2).contains(&glyphs), "{glyphs} at {width}");
            lines.pop();
            assert!(!lines.is_empty(), "it wraps at {width}");
            for line in lines {
                let last = line.last().unwrap();
                let room = width - last.right();
                assert!(room < last.size.width + 1., "{room} left at {width}");
            }
        }
    }
}

/// Two edges painted a device pixel apart or less are one.
fn meet(one: f32, other: f32) -> bool {
    (one - other).abs() <= 1.
}

/// A file chip's `:line` follows its name with no gap, wherever the name
/// is cut, and the chip ends its room past the last letter.
#[test]
fn a_line_number_follows_a_cut_name() {
    let mut out = Vec::new();
    for name in [
        "a.rs",
        "crates/a.rs",
        "crates/core/src/ab.rs",
        "crates/core/src/abc.rs",
        "crates/core/src/abcd.rs",
        "crates/core/src/abcdefghijk.rs",
        "crates/core/src/ab/cd/ef/gh.rs",
    ] {
        let source = format!("[{name}:253]({name}:253)");
        let mut column = Column::open(&source);
        for width in [600., 230., 225., 220., 215.] {
            let Painted { boxes, letters, .. } = column.at(width);
            let [chip] = boxes[..] else { panic!("one chip: {boxes:?}") };
            let number: gpui::Hsla = rgb(theme::TEXT_2).into();
            let (number, name): (Vec<_>, Vec<_>) =
                letters.iter().partition(|(_, ink)| *ink == number);
            assert_eq!(number.len(), 4, "`:253` is whole");
            let left = number.iter().map(|(at, _)| at.left()).fold(f32::MAX, f32::min);
            let right = number.iter().map(|(at, _)| at.right()).fold(0., f32::max);
            let name = name.iter().map(|(at, _)| at.right()).fold(0., f32::max);
            if !meet(name, left) {
                out.push(format!("{source} at {width}: {} between", left - name));
            }
            let room = chip.right() - right;
            // The chip's width is rounded up to whole pixels.
            if width == 600. && !(theme::S3 - 1. ..=theme::S3 + 4.).contains(&room) {
                out.push(format!("{source} at {width}: {room} after"));
            }
        }
    }
    assert!(out.is_empty(), "{}:\n{}", out.len(), out.join("\n"));
}

/// A file chip in a column too narrow for its words draws none of them past
/// its edge.
#[test]
fn a_chip_in_a_narrow_column_holds_its_words() {
    let mut out = Vec::new();
    for source in ["[lib.rs:1200](lib.rs:1200)", "[a.rs](a.rs)"] {
        let mut column = Column::open(source);
        for width in 32..160 {
            let Painted { boxes, letters, .. } = column.at(width as f32);
            let [chip] = boxes[..] else { panic!("one chip: {boxes:?}") };
            let right = letters.iter().map(|(at, _)| at.right()).fold(0., f32::max);
            if right > chip.right() {
                out.push(format!("{source} at {width}: {right} past {}", chip.right()));
            }
        }
        assert!(!column.at(160.).letters.is_empty(), "the words are drawn");
    }
    assert!(out.is_empty(), "{}:\n{}", out.len(), out.join("\n"));
}

/// A code chip has the same room either side of its letters on every line it
/// is on, whatever the width its paragraph wrapped at. A space the code
/// broke at is on neither line's chip.
#[test]
fn a_code_chip_has_its_room_on_every_line() {
    let code = 0.6 * 1.5 * theme::T_MD;
    // A file chip's letters, which are smaller, as wide as they are drawn.
    let file = (0.6 * 1.5 * theme::tx_scaled(theme::T_SM, theme::T_MD)).round();
    let mut out = Vec::new();
    for source in [
        "Run `cargo nextest run -p pane` and then `cargo check --workspace --all-targets` once; so `rendered_window` hands `Vec<Block>` over once and `sync_members` reads only what moved.",
        "`git push --force-with-lease origin HEAD` starts it, then `crates/pane/src/a_name_with_no_place_to_break_in_it/file` ends it",
        "Run `cargo nextest run -p pane` for [plan.md](plan.md) and then `cargo check --workspace --all-targets` once; so `sync_members` reads only what moved.",
    ] {
        let mut column = Column::open(source);
        for width in (60..640).step_by(7).map(|width| width as f32) {
            let Painted { boxes, letters, .. } = column.at(width);
            let mut fail = |what: String| out.push(format!("{source:.12} at {width}: {what}"));
            let mut held = 0;
            for chip in boxes {
                let inside = letters
                    .iter()
                    .map(|(at, _)| at)
                    .filter(|at| chip.contains(&at.center()))
                    .collect::<Vec<_>>();
                if inside.iter().any(|at| (at.size.width - file).abs() < 0.1) {
                    continue;
                }
                held += inside.len();
                if inside.iter().any(|at| !meet(at.size.width, code)) {
                    fail(format!("prose on {chip:?}"));
                }
                let left = inside.iter().map(|at| at.left()).fold(f32::MAX, f32::min);
                let right = inside.iter().map(|at| at.right()).fold(0., f32::max);
                for (side, room) in [("before", left - chip.left()), ("after", chip.right() - right)] {
                    if !meet(room, theme::S3) {
                        fail(format!("{room} {side} the letters"));
                    }
                }
                if chip.left() < -1. || chip.right() > width + 1. {
                    fail(format!("{}..{} drawn", chip.left(), chip.right()));
                }
            }
            let all = letters
                .iter()
                .filter(|(at, _)| meet(at.size.width, code) && (at.size.width - file).abs() >= 0.1)
                .count();
            if held != all {
                fail(format!("{held} of {all} code letters on a chip"));
            }
        }
    }
    assert!(out.is_empty(), "{}:\n{}", out.len(), out.join("\n"));
}

/// A word streamed into a paragraph shapes the line it lands on, once,
/// however long the paragraph is.
#[test]
fn a_streamed_word_shapes_its_own_line() {
    const WORDS: usize = 40;
    let shaped_per_word = |start: &str, held: usize| {
        let mut source = String::from(start);
        while source.len() < held {
            source.push_str(" Then `reconcile` hands `Vec<Block>` over once, and **only then** reads it.");
        }
        let mut column = Column::open(&source);
        let mut bytes = 0;
        for word in 0..WORDS {
            source.push_str(&match word % 4 {
                0 => format!(" `code{word}`"),
                1 => format!(" [site{word}](https://example.com/{word})"),
                _ => format!(" word{word}"),
            });
            column.font.shaped.lock().unwrap().clear();
            column.update(|view| view.source = source.clone().into());
            let mut shaped = column.font.shaped.lock().unwrap().clone();
            assert!(!shaped.is_empty(), "the word was drawn");
            bytes += shaped.iter().map(String::len).sum::<usize>();
            shaped.sort();
            for pair in shaped.windows(2) {
                assert_ne!(pair[0], pair[1], "shaped twice for one word");
            }
        }
        bytes / WORDS
    };
    for start in ["The change in [plan.md](plan.md) moves one row.", "The change moves one row."] {
        let (short, long) = (shaped_per_word(start, 1_000), shaped_per_word(start, 8_000));
        assert!(
            long < 2 * short,
            "after {start:?} a word shapes {short} bytes in 1 KB and {long} bytes in 8 KB"
        );
    }
}

/// Text with no place for a word to break costs the same for each line and
/// for each streamed word, however long it is.
#[test]
fn an_unbroken_run_costs_no_more_a_line_when_it_is_longer() {
    const WORDS: usize = 20;
    // The bytes shaped for the first draw, and for each word streamed after.
    let shaped = |start: &str, held: usize| {
        let mut source = String::from(start);
        while source.len() < held {
            source.push_str("0.0123,-0.0456,");
        }
        let mut column = Column::open(&source);
        let bytes = |column: &Column| {
            std::mem::take(&mut *column.font.shaped.lock().unwrap())
                .iter()
                .map(String::len)
                .sum::<usize>()
        };
        let whole = bytes(&column);
        for word in 0..WORDS {
            source.push_str(&format!("w{word:04},"));
            column.update(|view| view.source = source.clone().into());
        }
        (whole, bytes(&column) / WORDS)
    };
    for start in ["", "```json\n", "[plan.md](plan.md) "] {
        let ((_, short), (whole, long)) = (shaped(start, 1_000), shaped(start, 8_000));
        assert!(short > 0, "the words were drawn");
        assert!(
            long < 2 * short,
            "after {start:?} a word shapes {short} bytes in 1 KB and {long} bytes in 8 KB"
        );
        assert!(whole < 8 * 8_000, "after {start:?} 8 KB shapes {whole} bytes");
    }
}

/// A column's new width, as its Pane's edge is dragged, shapes each line about
/// once: seldom a second time to see that one more word does not fit.
#[test]
fn a_new_width_shapes_each_line_about_once() {
    // No two lines of it are alike, so none is shaped for another.
    let source = (100..700)
        .map(|word| match word % 10 {
            0 => format!("`code_{word}` "),
            _ => format!("{}{word} ", &"windows"[..word % 7]),
        })
        .collect::<String>();
    let mut column = Column::open(&source);
    let widths = (0..10).flat_map(|step| [400 + 7 * step, 600 - 7 * step]).collect::<Vec<_>>();
    let mut bytes = 0;
    for &width in &widths {
        column.font.shaped.lock().unwrap().clear();
        column.at(width as f32);
        bytes += column.font.shaped.lock().unwrap().iter().map(String::len).sum::<usize>();
    }
    let times = bytes as f32 / (source.len() * widths.len()) as f32;
    assert!((0.8..1.5).contains(&times), "each letter is shaped {times} times for a width");
}

/// A megabyte on one line is shaped when it is first drawn. After that a frame
/// shapes none of it, and a streamed word its own line.
#[test]
fn a_megabyte_on_one_line_is_not_shaped_again() {
    // No two lines of it are alike, so none is shaped for another.
    let mut source = (0..(1 << 20) / 8).map(|n| format!("{n:07},")).collect::<String>();
    let mut column = Column::open(&source);
    // Text this long is read in the background.
    let shaped = |column: &mut Column| {
        column.cx.advance_clock(std::time::Duration::from_secs(1));
        column.cx.run_until_parked();
        std::mem::take(&mut *column.font.shaped.lock().unwrap())
            .iter()
            .map(String::len)
            .sum::<usize>()
    };
    let whole = shaped(&mut column);
    assert!((source.len()..8 * source.len()).contains(&whole), "{whole} bytes to draw it");
    column.update(|_| {});
    assert_eq!(shaped(&mut column), 0, "bytes for a frame that changes none of it");
    source.push_str("word,");
    column.update(|view| view.source = source.clone().into());
    let word = shaped(&mut column);
    assert!((1..2_000).contains(&word), "{word} bytes for a word");
}

/// A box that shrinks to its words, as a sent prompt's bubble does.
struct Bubble {
    cache: TextCache,
    source: SharedString,
    size: f32,
}

impl gpui::Render for Bubble {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        gpui::div()
            .size_full()
            .flex()
            .flex_col()
            .items_start()
            .text_size(px(self.size))
            .line_height(px(20.))
            .child(
                gpui::div()
                    .debug_selector(|| "bubble".into())
                    .max_w(px(600.))
                    .child(Markdown::new("bubble", self.source.clone(), self.cache.clone())),
            )
    }
}

/// Text that draws narrower than its characters add up to is not wrapped in a
/// box as wide as it draws, in `WideCode` and in the platform's own fonts.
/// macOS makes its platform on the main thread only, which no test runs on.
#[test]
fn a_box_that_shrinks_to_its_words_keeps_them_on_one_line() {
    let mut wrapped = Vec::new();
    let wide_code: std::sync::Arc<dyn gpui::PlatformTextSystem> =
        std::sync::Arc::new(WideCode::default());
    for (fonts, system) in [
        ("WideCode", wide_code),
        #[cfg(not(target_os = "macos"))]
        ("the platform", gpui::platform::current_platform(true).text_system()),
    ] {
        let mut cx = gpui::HeadlessAppContext::new(system);
        cx.update(|cx| {
            crate::pane::init_components(cx);
            ferrite_ui::register_fonts(cx);
        });
        for source in [
            "name\tage",
            "name\tage\tcity",
            "مرحبا المستخدمين",
            "To AVAVAVAVAVAVAVAVAVAV",
            "a =>=>=>=>=>=>",
            "=> `a b`",
        ] {
            for size in [11., theme::T_MD, 20.] {
                let window = cx
                    .open_window(gpui::size(px(900.), px(400.)), |window, cx| {
                        let view = cx.new(|_| Bubble {
                            cache: TextCache::default(),
                            source: source.into(),
                            size,
                        });
                        cx.new(|cx| gpui::component::Root::new(view, window, cx).bordered(false))
                    })
                    .unwrap();
                cx.run_until_parked();
                let bubble = cx
                    .update_window(window.into(), |_, window, cx| {
                        let _ = window.draw(cx);
                        window.debug_bounds("bubble").expect("the bubble").size
                    })
                    .unwrap();
                if bubble.height > px(20.) {
                    wrapped.push(format!("{source:?} at {size} in {fonts}: {bubble:?}"));
                }
            }
        }
    }
    assert!(wrapped.is_empty(), "wrapped:\n{}", wrapped.join("\n"));
}

/// The letters of a line stand on one baseline, whatever faces are on it, and
/// a file chip that joins a line moves the text under it only by what its own
/// line grows (`theme::file_chip_line`).
#[test]
fn a_line_has_one_baseline_and_a_chip_moves_the_next_by_its_own_height() {
    // A file chip's letters are smaller than prose, and centred on the chip.
    let baselines = |source: &str| {
        let letters = Column::open(source).at(300.).letters;
        let prose = letters.iter().map(|(at, _)| at.size.height).fold(0., f32::max);
        lines(letters.into_iter().map(|(at, _)| at).filter(|at| at.size.height == prose))
            .into_iter()
            .map(|line| {
                let baseline = line[0].bottom();
                for letter in &line {
                    assert_eq!(letter.bottom(), baseline, "in {source:.40}: {line:?}");
                }
                baseline
            })
            .collect::<Vec<_>>()
    };
    let text = "Read FILE for `code` and **bold** before the rows that moved are **drawn** and `shown` once more.\n\nBelow it.";
    let plain = baselines(&text.replace("FILE", "words"));
    let chip = baselines(&text.replace("FILE", "[a.rs](a.rs)"));
    assert!(plain.len() > 3, "it wraps: {plain:?}");
    for wrapped in plain[..plain.len() - 1].windows(2) {
        let line = theme::prose_line_height(theme::T_MD);
        assert!((wrapped[1] - wrapped[0] - line).abs() <= 0.5, "lines {line} apart: {plain:?}");
    }
    assert_eq!(plain.len(), chip.len());
    let grown = theme::file_chip_line(theme::T_MD) - theme::prose_line_height(theme::T_MD);
    // Letters are drawn on whole device pixels, half a pixel apart.
    assert!(chip[0] - plain[0] <= grown, "{plain:?}, {chip:?}");
    for (plain, chip) in plain.iter().zip(&chip).skip(1) {
        assert!((chip - plain - grown).abs() <= 0.5, "{plain} to {chip}, not by {grown}");
    }
}

/// The underline of a link broken over lines is one stroke a line, from its
/// first letter there to its last: not to the space it broke at.
#[test]
fn a_wrapped_link_is_underlined_a_line_at_a_time() {
    let mut column =
        Column::open("[Read the long list of the rows that moved in the last pass](https://example.com/a)");
    let resting = column.at(230.);
    assert!(resting.underlines.is_empty(), "a link is underlined under the pointer");
    column.point(resting.letters[0].0.center(), false);
    let Painted { letters, mut underlines, .. } = column.at(230.);
    let lines = lines(letters.into_iter().map(|(at, _)| at));
    underlines.sort_by(|a, b| a.top().total_cmp(&b.top()));
    assert!(lines.len() > 2, "it wraps: {lines:?}");
    assert_eq!(underlines.len(), lines.len());
    for (line, stroke) in lines.iter().zip(&underlines) {
        let (first, last) = (line[0], line[line.len() - 1]);
        assert!(meet(stroke.left(), first.left()), "{stroke:?} from {first:?}");
        assert!(meet(stroke.right(), last.right()), "{stroke:?} to {last:?}");
        assert!((first.top()..first.bottom() + theme::T_MD / 2.).contains(&stroke.top()));
    }
}

/// A table's column sets each line of its cells where its heading says: at
/// the left, in the middle or at the right.
#[test]
fn a_table_column_aligns_every_line_of_its_cells() {
    type Edge = fn(f32, f32) -> f32;
    let cases: [(&str, Edge); 3] = [
        (":--", |left, _| left),
        (":-:", |left, right| (left + right) / 2.),
        ("--:", |_, right| right),
    ];
    for (rule, edge) in cases {
        let source =
            format!("| which rows moved |\n| {rule} |\n| the first of them and then a second one that is longer |\n| last |");
        let letters = Column::open(&source).at(200.).letters;
        let lines = lines(letters.into_iter().map(|(at, _)| at));
        assert!(lines.len() > 4, "a cell wraps: {lines:?}");
        let ends = |line: &Vec<Bounds<f32>>| (line[0].left(), line[line.len() - 1].right());
        let (left, right) = ends(&lines[0]);
        for line in &lines {
            let (from, to) = ends(line);
            assert!(meet(edge(from, to), edge(left, right)), "{rule}: {lines:?}");
        }
        assert!(
            lines.iter().any(|line| !meet(ends(line).1 - ends(line).0, right - left)),
            "the lines are not all as wide"
        );
    }
}

/// The contrast of two opaque colours (WCAG 2).
fn contrast(one: gpui::Rgba, other: gpui::Rgba) -> f32 {
    let luminance = |color: gpui::Rgba| {
        let linear = |c: f32| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    };
    let (one, other) = (luminance(one), luminance(other));
    (one.max(other) + 0.05) / (one.min(other) + 0.05)
}

/// Every part of a file chip, its line number and its icon too, clears the
/// contrast meta text has on any ground (4.5 to 1), selected or not.
#[test]
fn a_selected_chip_is_readable() {
    let faintest = |painted: Painted| {
        let chip = painted.boxes[0];
        let ground = |at: gpui::Point<f32>| {
            painted.grounds.iter().filter(|(bounds, _)| bounds.contains(&at)).fold(
                rgb(theme::GROUND),
                |under, (_, fill)| under.blend((*fill).into()),
            )
        };
        let letters = painted
            .letters
            .iter()
            .filter(|(at, _)| chip.contains(&at.center()))
            .map(|(at, ink)| contrast((*ink).into(), ground(at.center())))
            .collect::<Vec<_>>();
        assert!(letters.len() >= "plan.md:191".len(), "the chip's words are drawn");
        letters.into_iter().fold(f32::MAX, f32::min)
    };
    let mut column = Column::open("Read [plan.md:191](plan.md:191) once more.");
    let resting = column.at(400.);
    let line = resting.boxes[0].center().y;
    let unselected = faintest(resting);
    column.drag(gpui::point(1., line), gpui::point(390., line));
    let selected = column.at(400.);
    let wash = theme::SELECTION.hsla();
    assert!(
        selected.grounds.iter().any(|(at, fill)| *fill == wash && at.contains(&selected.boxes[0].center())),
        "the chip is in the selection"
    );
    let selected = faintest(selected);
    assert!(selected >= 4.5 && unselected >= 4.5, "{selected} selected, {unselected} not");
}

/// Paragraphs that wrap in a column 300 wide, and their words as copied.
const WRAPPED: [(&str, &str); 3] = [
    (
        "Run `cargo check --workspace` and then read what the compiler says about the rows that moved, one after another.",
        "Run cargo check --workspace and then read what the compiler says about the rows that moved, one after another.",
    ),
    (
        "Run `cargo check` on [plan.md](plan.md) and read what it says about the rows that moved, one after another.",
        "Run cargo check on plan.md and read what it says about the rows that moved, one after another.",
    ),
    (
        "Read [the long list of the rows that moved in the last pass](https://example.com/a) and [the rest](https://example.com/b) beside [plan.md](plan.md), one after another.",
        "Read the long list of the rows that moved in the last pass and the rest beside plan.md, one after another.",
    ),
];

fn selected(cx: &mut VisualTestContext) -> String {
    cx.update(|_, cx| {
        let state = testing::view("file-link-fixture", cx).unwrap();
        state.read(cx).selected_text().trim().to_owned()
    })
}

/// A triple click on any line of a paragraph selects all of it.
#[gpui::test]
fn a_triple_click_selects_the_whole_paragraph(cx: &mut TestAppContext) {
    for (source, words) in WRAPPED {
        let (_, cx) = fixture(cx, source);
        cx.simulate_resize(gpui::size(px(300.), px(400.)));
        cx.run_until_parked();
        let bounds = cx.update(|_, cx| testing::bounds("file-link-fixture", 0, cx).unwrap());
        assert!(bounds.size.height > px(60.), "it wraps: {bounds:?}");
        for down in [0.2, 0.5, 0.8] {
            let position = gpui::point(px(150.), bounds.top() + bounds.size.height * down);
            cx.simulate_event(gpui::MouseDownEvent {
                position,
                modifiers: Modifiers::default(),
                button: MouseButton::Left,
                click_count: 3,
                first_mouse: false,
            });
            cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
            cx.run_until_parked();
            assert_eq!(selected(cx), words, "{down} of the way down");
        }
    }
}

/// Tab goes through each link once, however many lines it wraps over.
#[gpui::test]
fn a_wrapped_link_is_one_tab_stop(cx: &mut TestAppContext) {
    let (_, cx) = fixture(cx, WRAPPED[2].0);
    cx.simulate_resize(gpui::size(px(300.), px(400.)));
    cx.run_until_parked();
    let mut stops = Vec::new();
    loop {
        cx.update(|window, cx| window.focus_next(cx));
        cx.run_until_parked();
        let stop = cx.update(|window, cx| window.focused(cx)).expect("a stop");
        if stops.contains(&stop) {
            break;
        }
        stops.push(stop);
    }
    assert_eq!(stops.len(), 3, "two links and a file chip");
}

/// Drags along each line of a wrapped paragraph, from its left edge to its
/// right, together select every letter of it.
#[gpui::test]
fn a_drag_along_a_line_selects_all_of_it(cx: &mut TestAppContext) {
    for (source, words) in WRAPPED {
        let (_, cx) = fixture(cx, source);
        cx.simulate_resize(gpui::size(px(300.), px(400.)));
        cx.run_until_parked();
        let bounds = cx.update(|_, cx| testing::bounds("file-link-fixture", 0, cx).unwrap());
        let mut lines: Vec<String> = Vec::new();
        let mut y = bounds.top() + px(1.);
        while y < bounds.bottom() {
            let (start, end) = (gpui::point(px(0.5), y), gpui::point(px(299.), y));
            cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
            cx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
            cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
            cx.run_until_parked();
            let line = selected(cx);
            if !line.is_empty() && lines.last() != Some(&line) {
                lines.push(line);
            }
            y += px(3.);
        }
        assert!(lines.len() > 2, "it wraps: {lines:?}");
        assert_eq!(lines.join(" "), words);
    }
}
