//! A running turn's header and live row.

use super::*;
use crate::transcript::LineDisclosure;
use std::rc::Rc;

/// What a Thread's running turn draws besides its transcript
/// (`working_tail`), gathered by the Cockpit when it syncs the transcript.
pub struct WorkingFacts<'a> {
    pub transcript: &'a Transcript,
    pub thread: ThreadId,
    /// The Session is starting, nothing streaming yet.
    pub starting: bool,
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
    /// The header's key while a turn runs; `None` with no turn running (a
    /// Session starting).
    pub(crate) fn header_key(&self) -> Option<u64> {
        match &*self.state {
            Working::Turn { header, .. } => Some(hash_of(header)),
            _ => None,
        }
    }

    /// The running turn's header (`turn_header`).
    pub(crate) fn header(&self) -> AnyElement {
        match &*self.state {
            Working::Turn { header, .. } => turn_header(header).into_any_element(),
            _ => div().into_any_element(),
        }
    }

    /// The live row at the tail, for the running turn's trailing `work`
    /// (`rows::live_start`); `disclosure` opens that work's rows above it.
    pub(crate) fn live(&self, work: &[Block], disclosure: Option<LineDisclosure>) -> AnyElement {
        let row =
            match &*self.state {
                Working::Turn { live, .. } => live_row(live, work, disclosure),
                Working::Starting { still, solo } => starting_line(*still, *solo),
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
    Starting { still: bool, solo: bool },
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
    /// Motion is on: the running glyph in the row's gutter turns.
    spinning: bool,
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
                spinning: !facts.reduce_motion,
                phase,
            },
        }
    } else if facts.starting {
        Working::Starting {
            still: facts.reduce_motion || !facts.focused,
            solo: facts.solo,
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

/// The running turn's header (T3's `WorkingTimelineRow`): `Working for
/// 11m 24s` under its prompt, over the fold's rule (`turn_rule`), its
/// clock ticking once a second on its own. It does not shimmer, and has no
/// mark, count or chevron. Before the turn's start is known it reads
/// `Working...`; while the provider compacts, `Compacting for …` after the
/// minimize mark.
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
            .child(icon(icons::MINIMIZE, theme::ICON_SM, TEXT_2))
            .child(
                div()
                    .flex()
                    .child(components::shine(
                        "Compacting for\u{a0}",
                        TEXT_2,
                        components::Shine::Activity,
                    ))
                    .child(clock),
            ),
        (true, None) => div()
            .flex()
            .items_center()
            .gap(px(theme::S4))
            .child(icon(icons::MINIMIZE, theme::ICON_SM, TEXT_2))
            .child("Compacting\u{2026}"),
        (false, Some(clock)) => div().flex().child("Working for\u{a0}").child(clock),
        (false, None) => div().child("Working..."),
    };
    turn_rule(
        row_words()
            .debug_selector(|| "turn-working".into())
            .h(px(theme::CTL_SM))
            .px(px(theme::S2))
            .whitespace_nowrap()
            .child(words),
    )
}

/// The frame a turn's header and its fold share: `S2` over
/// the row, `TURN_FOLD_TEXT_B` under it to a 1px rule of `LINE`
/// the column's width.
pub(crate) fn turn_rule(row: impl IntoElement) -> Div {
    div()
        .w_full()
        .min_w_0()
        .pt(px(theme::S2))
        .pb(px(theme::TURN_FOLD_TEXT_B))
        .border_b_1()
        .border_color(theme::LINE)
        .child(row)
}

/// What a settled turn's fold row draws (`turn_fold`).
pub(crate) struct FoldFace<'a> {
    /// Names its hover blends: unique in the window.
    pub key: SharedString,
    pub label: &'a str,
    /// The turn's start (its prompt's `sent_at`), its hover time.
    pub started: Option<&'a str>,
    pub open: bool,
    /// The keyboard's target, holding its focus (↵ toggles it): its time
    /// shows, its words brighten.
    pub targeted: Option<&'a gpui::FocusHandle>,
}

/// A settled turn's fold (T3's turn fold, MessagesTimeline.tsx:1621-1652),
/// on the header's frame (`turn_rule`): `Worked for 24m 55s` and its
/// chevron, right while shut and down while open (the glyphs cross-fading,
/// never turning), the whole row a press target with no ground, the words not
/// selectable. Under the pointer they go `TEXT_2` → `TEXT` over
/// `motion::HOVER_REVEAL`, and the turn's start time (`8:01 pm`) snaps in at
/// the row's end, taking no room until it shows.
pub(crate) fn turn_fold(
    face: FoldFace,
    toggle: Option<Rc<dyn Fn(&mut gpui::Window, &mut gpui::App)>>,
) -> AnyElement {
    use ferrite_ui::motion;
    let row_key = SharedString::from(format!("{}-row", face.key));
    let button_key = SharedString::from(format!("{}-words", face.key));
    let hovered = motion::hover_t(&row_key) > 0.;
    let t = if face.targeted.is_some() {
        1.
    } else {
        motion::hover_t(&button_key)
    };
    let ink = motion::mix(rgb(TEXT_2).into(), rgb(TEXT).into(), t);
    let open = face.open;
    let chevron = motion::settled(
        SharedString::from(format!("{}-chevron", face.key)),
        open,
        motion::CHEVRON,
        move |down| {
            let glyph = |path, opacity: f32| {
                div()
                    .absolute()
                    .inset_0()
                    .opacity(opacity)
                    .child(icon(path, theme::ICON, TEXT_2).text_color(ink))
            };
            div()
                .debug_selector(move || {
                    if open {
                        "turn-fold-open".into()
                    } else {
                        "turn-fold-shut".into()
                    }
                })
                .relative()
                .flex_shrink_0()
                .size(px(theme::ICON))
                .child(glyph(icons::CHEVRON_RIGHT, 1. - down))
                .child(glyph(icons::CHEVRON_DOWN, down))
        },
    );
    let words = div()
        .id(button_key.clone())
        .debug_selector(|| "turn-fold-words".into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(theme::S2))
        .px(px(theme::S2))
        .rounded(px(theme::R_CTL))
        .whitespace_nowrap()
        .text_color(ink)
        .child(SharedString::from(face.label.to_owned()))
        .child(chevron)
        .on_hover(motion::hover_listener_with(
            button_key,
            motion::HOVER_REVEAL,
            motion::HOVER_REVEAL,
        ));
    let time = face
        .started
        .filter(|_| hovered || face.targeted.is_some())
        .map(|stamp| {
            let time = div()
                .id(SharedString::from(format!("{}-time", face.key)))
                .debug_selector(|| "turn-fold-time".into())
                .ml_auto()
                .mr(px(theme::S2))
                .flex_shrink_0()
                .rounded(px(theme::R_CTL))
                .text_size(px(theme::T_SM))
                .text_color(rgb(TEXT_2));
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
    let mut row = row_words()
        .id(row_key.clone())
        .debug_selector(|| "turn-fold".into())
        .h(px(theme::CTL_SM))
        .pr(px(theme::S1))
        .gap(px(theme::S2))
        .on_hover(motion::hover_row(row_key))
        .child(words)
        .children(time);
    // The whole row is the press, as its hover time is the whole row's.
    if let Some(toggle) = toggle {
        row = row
            .cursor_pointer()
            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                gpui::base::TextSelection::clear(window, cx);
                toggle(window, cx);
            });
    }
    if let Some(focus) = face.targeted {
        row = row
            .bg(theme::SEL)
            .rounded(px(theme::R_CTL))
            .relative()
            .child(
                div()
                    .debug_selector(|| "tool-disclosure-keyboard-target".into())
                    .absolute()
                    .inset_0(),
            )
            .track_focus(focus)
            .key_context("ToolDisclosure");
    }
    turn_rule(row).into_any_element()
}

/// The live row at a running turn's tail (T3's `work-live` and `Thinking`
/// rows): the newest step of its trailing `work` — `Running sed`, the
/// program alone (`text::live_words`), or once it finished `Ran sed` — or,
/// with no call there, `Thinking` (a phase that is not the model's own
/// work, by name). Its width hugs its words, which shimmer on the Pane
/// holding the keyboard. A thought in that work stands over it, as its
/// leading heading or first sentence (`text::live_thought_line`), four
/// lines at most, until the work is opened; pressed,
/// it opens the work's rows above it (`disclosure`).
fn live_row(live: &Live, work: &[Block], disclosure: Option<LineDisclosure>) -> Div {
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
        components::shine(SharedString::from(words), TEXT_2, shine)
    } else {
        div().min_w_0().truncate().child(words).into_any_element()
    };
    let mut row = row_words()
        .debug_selector(move || selector.into())
        .child(working_mark(live.spinning))
        .child(face);
    if let Some(disclosure) = disclosure {
        let toggle = disclosure.toggle;
        row = row
            .cursor_pointer()
            .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                toggle(window, cx);
            });
    }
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
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .h(px(theme::LH_TX))
                        .child(icon(icons::BRAIN, theme::ICON_SM, TEXT_2)),
                )
                .child(
                    div()
                        .min_w_0()
                        .line_clamp(4)
                        .child(SharedString::from(thought)),
                )
        }))
        .child(row)
}

/// The live row's gutter: the app's one running glyph
/// (`components::working_mark`), its orbs white, in a `CTL_SM`
/// box; under reduced motion it holds still. Its selector says which. (The
/// row's step icons, T3's, take this gutter later.)
fn working_mark(live: bool) -> AnyElement {
    div()
        .debug_selector(move || {
            if live {
                "progress-mark-live".into()
            } else {
                "progress-mark-still".into()
            }
        })
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(theme::CTL_SM))
        .child(components::working_mark(theme::ICON_SM, TEXT))
        .into_any_element()
}

/// The tail's shape while a Session starts: nothing the provider says yet,
/// so Ferrite's own mark holds the gutter — the working mark on the
/// focused Pane, assembled and still elsewhere and under reduced motion —
/// and `Starting` in `TEXT_2`, on the live row's own line, so the row
/// never shifts when the turn's live step replaces it.
pub(super) fn starting_line(still: bool, solo: bool) -> Div {
    let mark = if still {
        div()
            .debug_selector(|| "starting-mark-still".into())
            .child(icons::ferrite_icon(theme::ICON_SM))
            .into_any_element()
    } else {
        div()
            .debug_selector(|| "starting-mark-live".into())
            .child(components::working_mark(theme::ICON_SM, TEXT))
            .into_any_element()
    };
    let grid = Grid::pane(Default::default(), solo);
    row_words()
        .debug_selector(|| "transcript-starting".into())
        .w_full()
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .w(px(grid.gutter()))
                .child(mark),
        )
        .child(div().min_w_0().truncate().child("Starting"))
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
        div()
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
    use ferrite_core::transcript::{Input, Lexer};
    use ferrite_core::SessionEvent;
    use std::sync::Arc;

    fn tail(transcript: &Transcript) -> Working {
        let tail = working_tail(WorkingFacts {
            transcript,
            thread: ThreadId::new(1),
            starting: false,
            solo: true,
            focused: true,
            reduce_motion: false,
        })
        .expect("a running turn");
        (*tail.state).clone()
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
