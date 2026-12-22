//! A running turn's header and live row.

use super::*;
use crate::transcript::LineDisclosure;
use ferrite_core::protocol::WireWait;
use ferrite_core::provider::Provider;
use std::rc::Rc;

/// What a Thread's running turn draws besides its transcript
/// (`working_tail`), gathered by the Cockpit when it syncs the transcript.
pub struct WorkingFacts<'a> {
    pub transcript: &'a Transcript,
    pub thread: ThreadId,
    /// The Session is starting, nothing streaming yet, and what it waits on.
    pub starting: Option<Start>,
    pub solo: bool,
    /// The Pane holds the keyboard: only its live row shimmers.
    pub focused: bool,
    pub reduce_motion: bool,
}

/// What the running turn's rows draw besides its blocks: the header under
/// its prompt (`Working for 11m 24s`) and the live row at its tail
/// (`working_tail`). Its `key` changes when what either draws does, never
/// per frame: the header's clock counts on its own (`LiveClock`).
#[derive(Clone, Debug)]
pub struct WorkingTail {
    pub key: u64,
    state: Rc<Working>,
}

impl PartialEq for WorkingTail {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl WorkingTail {
    /// The running turn's header row, while a turn runs; `None` with no
    /// turn running (a Session starting).
    pub(crate) fn heading(&self) -> Option<TurnHeading> {
        match &*self.state {
            Working::Turn { header, .. } => Some(TurnHeading(header.clone())),
            Working::Starting { .. } => None,
        }
    }

    /// A Session starting, `key` its live row's.
    #[cfg(test)]
    pub(crate) fn starting(key: u64) -> Self {
        Self {
            key,
            state: Rc::new(Working::Starting {
                still: true,
                start: Start::Plain,
            }),
        }
    }

    /// The live row at the tail, for the running turn's trailing `work`
    /// (`rows::live_start`); `disclosure` opens that work's rows above it.
    pub(crate) fn live(
        &self,
        work: &[Block],
        disclosure: Option<LineDisclosure>,
        cx: &gpui::App,
    ) -> AnyElement {
        let row = match &*self.state {
            Working::Turn { live, .. } => live_row(live, work, disclosure, cx),
            Working::Starting { still, start } => starting_line(*still, start).into_any_element(),
        };
        div()
            .debug_selector(|| "transcript-progress".into())
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .child(row)
            .into_any_element()
    }
}

fn hash_of(value: &impl std::hash::Hash) -> u64 {
    use std::hash::Hasher;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// What the running turn draws, or what stands at the tail with none.
#[derive(Clone, Debug, Hash, PartialEq)]
enum Working {
    Turn { header: Header, live: Live },
    Starting { still: bool, start: Start },
}

/// What a starting Session waits on, as its tail line says it (ADR 0057).
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub enum Start {
    /// `Starting`.
    Plain,
    /// `Waiting for gpu · 2 ahead`: every place on its server is held,
    /// `ahead` waiting before it.
    Place { server: String, ahead: u32 },
    /// `Starting gpu`: its server is being started.
    Waking { server: String },
}

impl Start {
    /// The start of a Thread on `model`, waiting on `waiting`: a wait says
    /// its server, the Endpoint the model names; any other is plain.
    pub fn of(waiting: Option<WireWait>, provider: Provider, model: Option<&str>) -> Self {
        let served = ferrite_core::endpoint::Served::of(provider, model).ok().flatten();
        let server = served.map(|served| served.endpoint.to_string());
        match (waiting, server) {
            (Some(WireWait::Place { ahead }), Some(server)) => Start::Place { server, ahead },
            (Some(WireWait::Waking), Some(server)) => Start::Waking { server },
            _ => Start::Plain,
        }
    }

    fn words(&self) -> String {
        match self {
            Start::Plain => "Starting".to_owned(),
            Start::Place { server, ahead: 0 } => format!("Waiting for {server}"),
            Start::Place { server, ahead } => format!("Waiting for {server} \u{b7} {ahead} ahead"),
            Start::Waking { server } => format!("Starting {server}"),
        }
    }
}

/// The running turn's header row (`turn_header`) as the transcript's rows
/// carry it: equal while it draws the same.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TurnHeading(Header);

impl TurnHeading {
    pub(crate) fn render(&self) -> AnyElement {
        turn_header(&self.0).into_any_element()
    }

    /// A header whose clock reads `seconds`.
    #[cfg(test)]
    pub(crate) fn reading(seconds: &str) -> Self {
        Self(Header {
            started: None,
            seconds: Some(seconds.to_owned()),
            compacting: false,
        })
    }
}

/// The running turn's header facts.
#[derive(Clone, Debug, Hash, PartialEq)]
struct Header {
    /// When the turn began: its clock counts on its own (`LiveClock`), so
    /// the seconds never change this key while the clock is hosted. `None`
    /// before it is known: `Working...`.
    started: Option<std::time::Instant>,
    /// The seconds as words, kept only under reduced motion, where no loop
    /// counts them and the header is drawn again as they turn.
    seconds: Option<String>,
    /// The provider compacts the context: `Compacting for …`.
    compacting: bool,
}

/// The live row's facts besides the turn's trailing work.
#[derive(Clone, Debug, Hash, PartialEq)]
struct Live {
    /// Motion is on: the words shine, in any Pane (T3's).
    shimmer: bool,
    /// A phase that is not the model's own work (`Retrying · Server
    /// busy`, `Waiting`), which the row says in place of `Thinking`.
    phase: Option<String>,
}

/// What stands at the transcript's tail and under the running turn's
/// prompt (WP-A): while the transcript streams, the turn's header and live
/// row; while a Session starts with nothing streaming yet, its starting
/// line; otherwise nothing. Only the Pane holding
/// the keyboard (`focused`) shimmers. It names no key: the stop button and
/// the placeholder say how to stop.
pub fn working_tail(facts: WorkingFacts) -> Option<WorkingTail> {
    let transcript = facts.transcript;
    // The turn goes on over a Decision that waits, its clock counting,
    // while the operator decides. Alone in its window only: a Group
    // Pane's Decision is an island over a small body, which keeps all its
    // room.
    let working = if transcript.status() == Status::Streaming
        || (transcript.status() == Status::Blocked && facts.solo)
    {
        let progress = transcript.progress();
        let phase = progress
            .phase
            .filter(|phase| matches!(phase, Phase::Retrying | Phase::Waiting))
            .and_then(|_| progress.caption());
        Working::Turn {
            header: Header {
                started: transcript.turn_started(),
                seconds: transcript
                    .turn_elapsed()
                    .filter(|_| facts.reduce_motion)
                    .map(ferrite_core::progress::live_seconds),
                compacting: progress.phase == Some(Phase::Compacting),
            },
            live: Live {
                shimmer: !facts.reduce_motion,
                phase,
            },
        }
    } else if let Some(start) = facts.starting {
        Working::Starting {
            still: facts.reduce_motion || !facts.focused,
            start,
        }
    } else {
        return None;
    };
    Some(WorkingTail {
        key: hash_of(&working),
        state: Rc::new(working),
    })
}

/// The words a header or live row wears: `T_SM` on
/// `LH_TX`, `TEXT_2`, tabular, on a `CTL_SM` line,
/// never wider than the column it stands in.
fn row_words() -> Div {
    components::tabular(
        div()
            .flex()
            .items_center()
            .min_w_0()
            .max_w_full()
            .min_h(px(theme::CTL_SM))
            .font_family(theme::FONT_UI)
            .text_size(px(theme::T_SM))
            .line_height(px(theme::LH_TX))
            .text_color(rgb(TEXT_2)),
    )
}

/// The running turn's header (the prototype's `.whead`): `Working for
/// 11m 24s` in `T_SM` `TEXT_3`, then a hairline running to the column's
/// edge, `LINE_2` fading out, its clock ticking once a second on its own.
/// It does not shimmer, and has no mark, count or chevron. Before the
/// turn's start is known it reads `Working...`; while the provider
/// compacts, `Compacting for …` after the minimize mark.
fn turn_header(header: &Header) -> Div {
    let clock = || match (&header.seconds, header.started) {
        (Some(seconds), _) => Some(div().child(SharedString::from(seconds.clone())).into_any_element()),
        (None, Some(started)) => Some(live_clock(started)),
        (None, None) => None,
    };
    let words = match (header.compacting, clock()) {
        (true, Some(clock)) => div()
            .flex()
            .items_center()
            .gap(px(theme::S4))
            .child(icon(icons::MINIMIZE, theme::ICON_SM, TEXT_3))
            .child(
                div()
                    .flex()
                    .child(components::shine(
                        "Compacting for\u{a0}",
                        TEXT_3,
                        components::Shine::Activity,
                    ))
                    .child(clock),
            ),
        (true, None) => div()
            .flex()
            .items_center()
            .gap(px(theme::S4))
            .child(icon(icons::MINIMIZE, theme::ICON_SM, TEXT_3))
            .child("Compacting\u{2026}"),
        (false, Some(clock)) => div().flex().child("Working for\u{a0}").child(clock),
        (false, None) => div().child("Working..."),
    };
    let fading = gpui::Hsla::from(theme::LINE_2);
    row_words()
        .debug_selector(|| "turn-working".into())
        .w_full()
        .gap(px(theme::S4))
        .h(px(theme::LH_TX))
        .min_h(px(theme::LH_TX))
        .whitespace_nowrap()
        .text_color(rgb(TEXT_3))
        .child(words)
        .child(div().flex_1().h(px(theme::HAIRLINE_W)).bg(gpui::linear_gradient(
            90.,
            gpui::linear_color_stop(fading, 0.),
            gpui::linear_color_stop(fading.opacity(0.), 1.),
        )))
}

/// What a settled turn's fold row draws (`turn_fold`).
pub(crate) struct FoldFace<'a> {
    /// Names its hover blends: unique in the window.
    pub key: SharedString,
    pub label: &'a str,
    /// The turn's start (its prompt's `sent_at`), its hover time.
    pub started: Option<&'a str>,
    pub open: bool,
}

/// A settled turn's fold (the prototype's `.worked`): `Worked for 24m 55s`
/// in `T_SM` `TEXT_3` and, `S2` after it, its `ICON_SM` chevron pointing
/// right, open or shut (the prototype's never turns); one line tall, no rule, the
/// whole row its control (`work_row::step_row`), the words not
/// selectable. Under the pointer, or while the keyboard's walk is on it
/// (↵ toggles it), it goes `TEXT` over `motion::HOVER_REVEAL`, and the
/// turn's start time (`8:01 pm`) fades in at the row's far end.
pub(crate) fn turn_fold(face: FoldFace, control: work_row::StepControl, cx: &gpui::App) -> AnyElement {
    use ferrite_ui::motion;
    let row_key = SharedString::from(format!("{}-row", face.key));
    let t = if control.targeted.is_some() {
        1.
    } else {
        motion::hover_t(&row_key)
    };
    let ink = motion::mix(rgb(TEXT_3).into(), rgb(TEXT).into(), t);
    let open = face.open;
    let chevron = div()
        .debug_selector(move || {
            if open {
                "turn-fold-open".into()
            } else {
                "turn-fold-shut".into()
            }
        })
        .flex()
        .flex_shrink_0()
        .child(components::chevron_at(0., theme::ICON_SM, TEXT_3).text_color(ink));
    let words = div()
        .debug_selector(|| "turn-fold-words".into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(theme::S2))
        .whitespace_nowrap()
        .child(SharedString::from(face.label.to_owned()))
        .child(chevron);
    // The prototype's `.srow .at`: unseen at rest, fading in under the
    // pointer; at rest it is not drawn at all.
    let time = face.started.filter(|_| t > 0.0).map(|stamp| {
        let time = div()
            .id(SharedString::from(format!("{}-time", face.key)))
            .debug_selector(|| "turn-fold-time".into())
            .ml_auto()
            .flex_shrink_0()
            .text_color(rgb(TEXT_3))
            .opacity(t);
        match ferrite_core::clock::parse_local(stamp) {
            Some(at) => time
                .child(SharedString::from(ferrite_core::clock::day_aware_label(
                    at,
                    ferrite_core::clock::now(),
                )))
                .tooltip(ferrite_ui::menu::tooltip(ferrite_core::clock::day_aware_tooltip(at))),
            // A log from before stamps were kept: the time it printed.
            None => time.child(SharedString::from(stamp.to_owned())),
        }
    });
    let row = row_words()
        .id(row_key.clone())
        .w_full()
        .h(px(theme::LH_TX))
        .min_h(px(theme::LH_TX))
        .gap(px(theme::S2))
        .text_color(ink)
        .on_hover(motion::hover_listener_with(
            row_key,
            motion::HOVER_REVEAL,
            motion::HOVER_REVEAL,
        ))
        .child(words)
        .children(time);
    work_row::step_row(face.key, "turn-fold".into(), control, None, row, cx)
}

/// The live row at a running turn's tail (T3's `work-live` and `Thinking`
/// rows): the newest step of its trailing `work` — `Running sed`, the
/// program alone (`text::live_words`), or once it finished `Ran sed`; a
/// working subagent by its task — or, with no call there, `Thinking` (a
/// phase that is not the model's own
/// work, by name). Its width hugs its words, which shimmer on the Pane
/// holding the keyboard. A thought in that work stands over it, as its
/// leading heading or first sentence (`text::live_thought_line`), four
/// lines at most, until the work is opened; pressed, it opens the work's
/// rows above it (`disclosure`).
fn live_row(
    live: &Live,
    work: &[Block],
    disclosure: Option<LineDisclosure>,
    cx: &gpui::App,
) -> AnyElement {
    let open = disclosure.as_ref().is_some_and(|disclosure| disclosure.open);
    let tool = work
        .iter()
        .rev()
        .filter_map(|block| match &block.body {
            Body::Tool(tool) => Some(tool),
            _ => None,
        })
        .min_by_key(|tool| tool.state != ToolState::Running);
    let (selector, words) = match (&live.phase, tool) {
        (Some(phase), _) => ("live-phase", phase.clone()),
        (None, Some(tool)) if crate::pane::is_agent(tool, |_| true) => {
            ("live-call", text::agent_title(tool))
        }
        (None, Some(tool)) => ("live-call", text::live_words(tool)),
        (None, None) => ("live-thinking", "Thinking".to_owned()),
    };
    let thought = (!open)
        .then(|| {
            work.iter().rev().find_map(|block| match &block.body {
                Body::Thinking(text) if !text.trim().is_empty() => {
                    Some(text::live_thought_line(text))
                }
                _ => None,
            })
        })
        .flatten()
        .filter(|thought| !thought.is_empty());
    let face = if live.shimmer {
        let shine = if selector == "live-call" {
            components::Shine::Tool
        } else {
            components::Shine::Activity
        };
        components::shine(SharedString::from(words), TEXT_3, shine)
    } else {
        div().min_w_0().truncate().child(words).into_any_element()
    };
    let row = row_words()
        .h(px(theme::CTL_SM))
        .text_size(px(theme::T_MD))
        .child(face);
    let control = work_row::StepControl {
        press: disclosure.map(|disclosure| {
            let toggle = disclosure.toggle;
            work_row::StepPress::new(move |window, cx| toggle(window, cx))
        }),
        targeted: None,
    };
    let mark = Some(working_mark());
    let row = work_row::step_row("live-row".into(), selector.into(), control, mark, row, cx);
    div()
        .flex()
        .flex_col()
        .items_start()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .children(thought.map(|thought| {
            row_words()
                .debug_selector(|| "live-thought".into())
                .items_start()
                .gap(px(theme::S4))
                .text_color(rgb(TEXT_3))
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .h(px(theme::LH_TX))
                        .child(icon(icons::BRAIN, theme::ICON_SM, TEXT_3)),
                )
                .child(
                    div()
                        .min_w_0()
                        .line_clamp(4)
                        .child(SharedString::from(thought)),
                )
        }))
        .child(row)
        .into_any_element()
}

/// The live row's mark: the app's one running glyph
/// (`work_row::working_orbs`) in a `LIVE_MARK` slot where a step row's icon
/// starts, so its words stand the prototype's `.orbs` nearer than a step's
/// label; under reduced motion it holds still.
fn working_mark() -> work_row::StepMark {
    work_row::StepMark::new(theme::LIVE_MARK, work_row::working_orbs()).named("progress-mark")
}

/// The tail's shape while a Session starts: nothing the provider says yet,
/// so Ferrite's own mark holds the gutter — the working mark on the
/// focused Pane, assembled and still elsewhere and under reduced motion —
/// and `Starting`, or what it waits on, in `TEXT_2`, on the live row's own
/// line, so the row never shifts when the turn's live step replaces it.
pub(crate) fn starting_line(still: bool, start: &Start) -> Div {
    let mark = if still {
        work_row::mark_slot(theme::ICON_SM, icons::ferrite_icon(theme::ICON_SM))
            .debug_selector(|| "starting-mark-still".into())
    } else {
        work_row::mark_slot(theme::ICON_SM, work_row::working_orbs())
            .debug_selector(|| "starting-mark-live".into())
    };
    row_words()
        .debug_selector(|| "transcript-starting".into())
        .w_full()
        .h(px(theme::CTL_SM))
        .gap(px(theme::S4))
        .text_size(px(theme::T_MD))
        .child(mark)
        .child(div().min_w_0().truncate().child(start.words()))
}

/// The turn's clock (`1m 4s`), counting from `started` on its own: a loop
/// the overlay draws (`loops_overlay::hosted`), woken each whole second by
/// the pulse clock, so the seconds turning redraw nothing of the transcript
/// around it. Under reduced motion the header draws its seconds in place
/// and is drawn again as they turn (`Header::seconds`).
fn live_clock(started: std::time::Instant) -> AnyElement {
    counting_clock(started, "progress-clock", ferrite_core::progress::live_seconds)
}

/// A clock counting from `started` on its own as `live_clock` does, its
/// time read by `format` (an agent's `2m 05s`).
pub(crate) fn counting_clock(
    started: std::time::Instant,
    selector: &'static str,
    format: fn(Duration) -> String,
) -> AnyElement {
    let clock = LiveClock {
        started,
        selector,
        format,
    };
    ferrite_ui::loops_overlay::hosted(move || clock.into_any_element())
        .sized_by(move || clock.reading().chars().count())
        .into_any_element()
}

/// A background call's row while its work runs (HD64, Claude's
/// `bg-live-row.png`): `View live output ▸`, brighter than the row's muted
/// words, which opens the Background tasks pane. The row's owner wraps it
/// in the press. It goes when the work is handed back, and the row settles
/// to plain muted text.
pub fn background_link() -> Div {
    div()
        .debug_selector(|| "tool-background-live".into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(theme::S2))
        .ml(px(theme::S4))
        .cursor_pointer()
        .text_color(rgb(theme::TEXT))
        .child("View live output")
        .child(components::chevron_at(0., theme::ICON_SM, TEXT_2))
}

/// How long background work has run, counting from its launch (`33s`),
/// muted: the rail's and the pane's clock.
pub fn background_clock(launched: std::time::Instant) -> Div {
    div()
        .debug_selector(|| "background-clock".into())
        .flex_shrink_0()
        .text_color(rgb(TEXT_2))
        .child(live_clock(launched))
}

#[derive(IntoElement, Clone, Copy)]
struct LiveClock {
    started: std::time::Instant,
    selector: &'static str,
    format: fn(Duration) -> String,
}

impl LiveClock {
    fn reading(self) -> String {
        (self.format)(ferrite_core::clock::instant().saturating_duration_since(self.started))
    }
}

impl RenderOnce for LiveClock {
    fn render(self, window: &mut gpui::Window, cx: &mut gpui::App) -> impl IntoElement {
        // Woken when the next whole second comes round.
        let _ = ferrite_ui::motion::loop_phase_from(
            self.started,
            Duration::from_secs(1),
            ferrite_ui::motion::Motion::Frames(1),
            window.current_view(),
            cx,
        );
        let selector = self.selector;
        // Its box is laid out again only as its reading gains or loses a
        // character (`counting_clock`), so one digit is as wide as another.
        components::tabular(div())
            .debug_selector(move || selector.into())
            .whitespace_nowrap()
            .child(SharedString::from(self.reading()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Cockpit lays a live clock out at the reading it had; the overlay
    /// draws the next in that same box. `22s` in the box of `2s` stays on
    /// one line.
    #[gpui::test]
    fn a_counting_clock_stays_on_one_line_in_a_box_a_digit_short(cx: &mut gpui::TestAppContext) {
        struct Short;
        impl Render for Short {
            fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
                    .w(px(10.))
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .child(counting_clock(
                        ferrite_core::clock::instant(),
                        "short-clock",
                        |_| "22s".to_owned(),
                    ))
            }
        }
        let (_, cx) = cx.add_window_view(|_, cx| {
            gpui::component::init(cx);
            Short
        });
        cx.run_until_parked();
        let clock = cx.debug_bounds("short-clock").expect("the clock");
        assert_eq!(clock.size.height, px(16.), "one line");
    }

    /// Readings of as many characters are as wide in the app's own face, so
    /// `2m 20s` is whole in the box `2m 11s` was laid out in. Not on macOS,
    /// whose platform is made on the main thread only.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_background_clock_is_as_wide_whatever_its_digits() {
        struct Clocks;
        const READ: [(&str, u64); 6] =
            [("11s", 11), ("28s", 28), ("1m 1s", 61), ("9m 9s", 549), ("2m 11s", 131), ("2m 20s", 140)];
        impl Render for Clocks {
            fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                let now = ferrite_core::clock::instant();
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .font_family(theme::FONT_UI)
                    .text_size(px(theme::T_SM))
                    .children(READ.map(|(reading, seconds)| {
                        div()
                            .debug_selector(move || reading.into())
                            .child(background_clock(now - Duration::from_millis(seconds * 1000 + 100)))
                    }))
            }
        }
        let mut cx = gpui::HeadlessAppContext::new(gpui::platform::current_platform(true).text_system());
        cx.update(|cx| {
            gpui::component::init(cx);
            ferrite_ui::register_fonts(cx);
        });
        let window = cx.open_window(gpui::size(px(200.), px(200.)), |_, cx| cx.new(|_| Clocks)).unwrap();
        cx.run_until_parked();
        let widths = cx
            .update_window(window.into(), |_, window, cx| {
                let _ = window.draw(cx);
                READ.map(|(reading, _)| {
                    assert_eq!(window.debug_text(reading).unwrap(), [reading]);
                    window.debug_bounds(reading).unwrap().size.width
                })
            })
            .unwrap();
        for pair in widths.chunks(2) {
            assert_eq!(pair[0], pair[1], "{widths:?}");
        }
    }
    use ferrite_core::transcript::{Input, Lexer};
    use ferrite_core::SessionEvent;
    use std::sync::Arc;

    fn tail(transcript: &Transcript) -> Working {
        let tail = working_tail(WorkingFacts {
            transcript,
            thread: ThreadId::new(1),
            starting: None,
            solo: true,
            focused: true,
            reduce_motion: false,
        })
        .expect("a running turn");
        (*tail.state).clone()
    }

    /// A starting Session's tail line says what it waits on: a place on
    /// its server, with how many wait before it, or its server starting;
    /// anything else, and any model but a served one, is plain `Starting`.
    #[test]
    fn the_starting_line_says_what_it_waits_on() {
        let says = |waiting, model: &str| {
            let transcript = Transcript::default();
            let tail = working_tail(WorkingFacts {
                transcript: &transcript,
                thread: ThreadId::new(1),
                starting: Some(Start::of(waiting, Provider::Claude, Some(model))),
                solo: true,
                focused: true,
                reduce_motion: false,
            })
            .expect("a Session starting");
            match &*tail.state {
                Working::Starting { start, .. } => start.words(),
                Working::Turn { .. } => panic!("no turn runs"),
            }
        };
        let served = "@gpu/qwen4";
        assert_eq!(says(Some(WireWait::Place { ahead: 2 }), served), "Waiting for gpu \u{b7} 2 ahead");
        assert_eq!(says(Some(WireWait::Place { ahead: 0 }), served), "Waiting for gpu");
        assert_eq!(says(Some(WireWait::Waking), served), "Starting gpu");
        assert_eq!(says(Some(WireWait::Unknown), served), "Starting");
        assert_eq!(says(None, served), "Starting");
        assert_eq!(says(Some(WireWait::Waking), "opus"), "Starting", "only a served model waits on a server");
    }

    /// The header counts from the turn's start and says when the provider
    /// compacts; the live row names a phase that is not the model's own
    /// work in place of `Thinking`. Neither counts tokens or names effort.
    #[test]
    fn the_header_counts_and_says_it_compacts() {
        let (lexer, _) = Lexer::new();
        let mut transcript = Transcript::new(Arc::new(lexer));
        transcript.apply(Input::Prompt("Build".into()));
        let phase = |transcript: &mut Transcript, phase| {
            transcript.apply(Input::Event(SessionEvent::Progress {
                event: ferrite_core::progress::ProgressEvent::Phase {
                    phase,
                    detail: String::new(),
                },
            }));
        };
        let Working::Turn { header, live } = tail(&transcript) else {
            panic!("a turn runs");
        };
        assert!(header.started.is_some());
        assert!(!header.compacting);
        assert_eq!(live.phase, None);
        phase(&mut transcript, Phase::Compacting);
        let Working::Turn { header, .. } = tail(&transcript) else {
            panic!("a turn runs");
        };
        assert!(header.compacting);
        phase(&mut transcript, Phase::Retrying);
        let Working::Turn { header, live } = tail(&transcript) else {
            panic!("a turn runs");
        };
        assert!(!header.compacting);
        assert_eq!(live.phase.as_deref(), Some("Retrying"));
    }
}
