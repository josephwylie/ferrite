//! The launch screen, on every start: the magnet across the window, clear
//! of the wordmark, and Enter under it. Enter (the key or a click) pulls
//! the art away and grows the wordmark out; `ARRIVE`'s delay later the
//! window drops the screen and the app arrives (`LaunchEvent::Arrive`),
//! already loaded behind it, so Enter never waits.

use std::{cell::Cell, panic::Location, rc::Rc, time::Instant};

use gpui::{
    div, point, prelude::*, px, rgb, App, Bounds, Context, ElementId, EventEmitter, FocusHandle,
    Font, GlobalElementId, Hsla, InspectorElementId, KeyDownEvent, LayoutId, Pixels, ShapedLine,
    SharedString, Style, TextRun, Window,
};

use crate::{
    art::{self, field::Field, ArtClock, ArtTime, GlyphArt},
    components,
    glass::{self, glass, Glass},
    motion::{self, lerp},
    pointer, theme,
};

/// The screen says the app arrives now: Enter was pressed `entered`, and
/// [`motion::ARRIVE`] runs from then.
pub enum LaunchEvent {
    Arrive { entered: Instant },
}

pub struct Launch {
    focus: FocusHandle,
    clock: ArtClock,
    /// The art's time when it first painted: the reveal grows from it.
    born: Rc<Cell<Option<f64>>>,
    shown: Option<Instant>,
    entered: Option<Instant>,
}

impl EventEmitter<LaunchEvent> for Launch {}

impl Launch {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            clock: ArtClock::new(window, cx),
            born: Rc::default(),
            shown: None,
            entered: None,
        }
    }

    /// Enter: the screen leaves, and the app arrives on time.
    fn enter(&mut self, cx: &mut Context<Self>) {
        if self.entered.is_some() {
            return;
        }
        let entered = cx.background_executor().now();
        self.entered = Some(entered);
        let wait = if motion::reduced_motion(cx) {
            std::time::Duration::ZERO
        } else {
            motion::ARRIVE.delay()
        };
        let timer = cx.background_executor().timer(wait);
        cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |_, cx| cx.emit(LaunchEvent::Arrive { entered }));
        })
        .detach();
        cx.notify();
    }
}

impl Render for Launch {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.focus.is_focused(window) {
            window.focus(&self.focus, cx);
        }
        let now = cx.background_executor().now();
        let shown = *self.shown.get_or_insert(now);
        let enter_in = motion::played_since(shown, motion::LAUNCH_ENTER_IN, window, cx);
        let out = |spec, window: &mut Window, cx: &mut Context<Self>| {
            self.entered.map_or(0.0, |entered| {
                motion::played_since(entered, spec, window, cx)
            })
        };
        let pull = out(motion::LAUNCH_PULL, window, cx);
        let word = out(motion::LAUNCH_WORD_OUT, window, cx);
        let enter_out = out(motion::LAUNCH_ENTER_OUT, window, cx);

        let art = launch_art(self.clock.handle(), self.born.clone(), pull);
        let tracking = lerp(
            theme::LAUNCH.wordmark_tracking,
            theme::LAUNCH.enter_tracking,
            word,
        );
        let wordmark = div()
            .debug_selector(|| "launch-wordmark".into())
            .flex()
            .scale(lerp(1.0, theme::LAUNCH.word_out_to, word))
            .opacity(1.0 - word)
            .child(Tracked {
                text: "Ferrite".into(),
                font: font(theme::FONT_UI, theme::W_STRONG),
                size: px(theme::LAUNCH.wordmark),
                line_height: px(theme::LAUNCH.wordmark_line),
                tracking,
                color: rgb(theme::TEXT).into(),
            });
        let enter = enter_button(enter_in * (1.0 - enter_out), cx);

        div()
            .key_context("Launch")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "enter" && !event.keystroke.modifiers.modified() {
                    this.enter(cx);
                }
            }))
            .size_full()
            .p(px(theme::WINDOW_PAD))
            .child(
                div()
                    .relative()
                    .size_full()
                    .rounded(px(theme::R_PANE))
                    .bg(rgb(theme::SURFACE))
                    .shadow(vec![glass::ring(theme::LINE, false)])
                    .overflow_hidden()
                    .child(art)
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(theme::LAUNCH.gap))
                            .child(wordmark)
                            .child(enter),
                    ),
            )
    }
}

/// The magnet across the card, its front grown since it first painted,
/// zoomed and faded as `pull` plays.
fn launch_art(time: ArtTime, born: Rc<Cell<Option<f64>>>, pull: f32) -> impl IntoElement {
    gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, cx| {
            let now = time.now(cx);
            let first = born.get().unwrap_or(now);
            born.set(Some(first));
            // A capture holds the reveal where the prototype's shot did, at
            // the held moment; reduced motion draws it whole.
            let age = if motion::reduced_motion(cx) {
                None
            } else {
                Some(art::held(cx).unwrap_or(now - first))
            };
            let art = GlyphArt {
                field: Field::launch(f64::from(bounds.size.height), age),
                canvas: theme::ART.launch,
                time: now,
                zoom: lerp(1.0, theme::LAUNCH.pull_to, pull),
            };
            window.with_element_opacity(Some(1.0 - pull), |window| art.paint(bounds, window));
            time.arm(window, cx);
        },
    )
    .absolute()
    .inset_0()
}

/// Enter, over a smaller blur, and its key: the fill and ring brighten
/// under the pointer, and it squishes while held.
fn enter_button(opacity: f32, cx: &mut Context<Launch>) -> impl IntoElement {
    let id = ElementId::Name("launch-enter".into());
    let key = pointer::hover_key(&id);
    let fill = motion::hover_blend(&key, theme::GLASS.into(), theme::LAUNCH.enter_hover.into());
    let ring = motion::hover_blend(
        &key,
        theme::LINE_2.into(),
        theme::LAUNCH.enter_ring_hover.into(),
    );
    let button = glass(Glass::Enter)
        .id(id)
        .debug_selector(|| "launch-enter".into())
        .flex()
        .items_center()
        .h(px(theme::BAR))
        .pl(px(theme::LAUNCH.enter_left))
        .pr(px(theme::LAUNCH.enter_right))
        .gap(px(theme::LAUNCH.enter_gap))
        .rounded(px(theme::R_CTL))
        .bg(fill)
        .shadow(vec![glass::ring(ring, true)])
        .opacity(opacity)
        .text_size(px(theme::T_MD))
        .text_color(rgb(theme::TEXT))
        .child(Tracked {
            text: "Enter".into(),
            font: font(theme::FONT_UI, theme::W_LABEL),
            size: px(theme::T_MD),
            line_height: px(theme::BAR),
            tracking: theme::LAUNCH.enter_tracking,
            color: rgb(theme::TEXT).into(),
        })
        .child(components::key_cap("⏎"))
        .on_hover(motion::hover_listener(key.clone()))
        .on_click(cx.listener(|this, _, _, cx| this.enter(cx)));
    motion::pressable(button, key, theme::MOTION_BUTTON_PRESS)
}

fn font(family: &'static str, weight: gpui::FontWeight) -> Font {
    Font {
        weight,
        ..gpui::font(family)
    }
}

/// One line of text under CSS `letter-spacing`: `tracking` em after every
/// character, as a browser adds it, the face's kerning kept.
struct Tracked {
    text: SharedString,
    font: Font,
    size: Pixels,
    line_height: Pixels,
    tracking: f32,
    color: Hsla,
}

impl Tracked {
    fn step(&self) -> Pixels {
        self.size * self.tracking
    }
}

impl IntoElement for Tracked {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Tracked {
    type RequestLayoutState = ShapedLine;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ShapedLine) {
        let run = TextRun {
            len: self.text.len(),
            font: self.font.clone(),
            color: self.color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(self.text.clone(), self.size, &[run], None);
        let width = line.width + self.step() * self.text.chars().count() as f32;
        let mut style = Style::default();
        style.size.width = width.into();
        style.size.height = self.line_height.into();
        (window.request_layout(style, None, cx), line)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut ShapedLine,
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        line: &mut ShapedLine,
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) {
        let baseline =
            bounds.origin.y + (self.line_height - line.ascent - line.descent) / 2. + line.ascent;
        let step = self.step();
        for run in &line.runs {
            for glyph in &run.glyphs {
                let before = self.text[..glyph.index].chars().count() as f32;
                let origin = point(bounds.origin.x + glyph.position.x + step * before, baseline);
                let _ = window.paint_glyph(origin, run.font_id, glyph.id, self.size, self.color);
            }
        }
    }
}
