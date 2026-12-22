//! The actions under a prompt or an answer, shown under the pointer,
//! and the time an answer finished.

use std::collections::HashMap;

use ferrite_core::transcript::{Block, BlockId, Body};
use gpui::{div, prelude::*, px, AnyElement, App, Context, Entity, SharedString, Window};

use super::rows::RowId;
use super::TranscriptView;
use crate::pane::prompt::{prompt_clamps, PromptClamp};
use crate::pane::{DisclosureId, DisclosureState};
use ferrite_ui::theme;

impl TranscriptView {
    /// The clamp `id` of a prompt, when `line` is long enough for one.
    pub(super) fn prompt_clamp(
        &self,
        line: &str,
        id: DisclosureId,
        view: Option<Entity<Self>>,
    ) -> Option<PromptClamp> {
        prompt_clamps(line).then(|| {
            let open = self.tool_state(&id) == DisclosureState::Expanded;
            PromptClamp { open, toggle: self.clamp_toggle(id, open, view) }
        })
    }

    /// A long prompt's `Show full message` / `Show less` (T3's ghost-muted
    /// xs button): `TEXT_2` meta type, `TEXT` on the raised hover
    /// ground, toggling its clamp.
    fn clamp_toggle(&self, clamp: DisclosureId, open: bool, view: Option<Entity<Self>>) -> AnyElement {
        div()
            .id(SharedString::from(format!(
                "prompt-clamp-{}-{clamp:?}",
                self.input.presentation.namespace
            )))
            .debug_selector(|| "prompt-clamp-toggle".into())
            .flex()
            .items_center()
            .h(px(theme::CTL_XS))
            .px(px(theme::S3))
            .rounded(px(theme::R_CTL))
            .text_size(px(theme::T_SM))
            .text_color(gpui::rgb(theme::TEXT_2))
            .cursor_pointer()
            .hover(|style| style.bg(theme::HOVER).text_color(gpui::rgb(theme::TEXT)))
            .child(if open { "Show less" } else { "Show full message" })
            .when_some(view, |button, view| {
                button.on_click(move |_, _, cx| {
                    view.update(cx, |view, cx| view.toggle_disclosure(clamp.clone(), cx))
                })
            })
            .into_any_element()
    }

    /// A message action's door (the shared icon button, `IconSize::Inline`)
    /// — its selector, glyph and label — doing `press` with the point `S2`
    /// under its left edge, where the prototype hangs a door's menu
    /// (`[data-msg]`), or, while it cannot be asked (`allowed`), its glyph
    /// faded and its tooltip saying why.
    pub(super) fn message_door(
        &self,
        row: &RowId,
        (selector, glyph, label): (&'static str, &'static str, &'static str),
        allowed: &Result<(), SharedString>,
        open: bool,
        view: Entity<Self>,
        press: impl Fn(&mut Self, gpui::Point<gpui::Pixels>, &mut Context<Self>) + 'static,
        cx: &App,
    ) -> AnyElement {
        use ferrite_ui::components::{icon_button_as, IconSize, IconState, Tip as _};
        let id = SharedString::from(format!(
            "{selector}-{}-{row:?}",
            self.input.presentation.namespace
        ));
        // The hover blend draws through this cached view: ask for its next
        // frame.
        let t = ferrite_ui::motion::hover_t(&ferrite_ui::pointer::hover_key(
            &gpui::ElementId::from(id.clone()),
        ));
        if t > 0. && t < 1. {
            crate::file_links::mark_fading();
        }
        let state = match allowed {
            Err(why) => IconState::Disabled(Some(why.clone())),
            Ok(()) if open => IconState::Open,
            Ok(()) => IconState::Plain,
        };
        let door = icon_button_as(id, glyph, IconSize::Inline, label, state, cx)
            .debug_selector(move || selector.into());
        match allowed {
            Err(_) => door.into_any_element(),
            Ok(()) => {
                let bounds = std::rc::Rc::new(std::cell::Cell::new(gpui::Bounds::default()));
                let measured = bounds.clone();
                ferrite_ui::components::on_bounds(door, move |at, _, _| measured.set(at))
                    .tip(label)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let door = bounds.get();
                        let under = gpui::point(door.left(), door.bottom() + px(theme::S2));
                        view.update(cx, |view, cx| press(view, under, cx));
                    })
                    .into_any_element()
            }
        }
    }

    /// How far a message's actions are shown: under the pointer, or (a
    /// scene's) held there.
    pub(super) fn actions_shown(&self, message: &SharedString) -> f32 {
        ferrite_ui::motion::hover_t(&actions_key(message))
    }
}

/// The group a message row names: its actions show under the pointer
/// anywhere on it.
pub(super) const MESSAGE_GROUP: &str = "transcript-message";

/// A message's actions row (`.hact`): `height` tall, its parts `S1` apart,
/// laid out at rest in the message's foot but shown only under the
/// pointer anywhere on the message, the latest answer's too (actions, not
/// content, never stand at rest), at `shown` (`actions_listener`).
pub(super) fn message_actions(shown: f32, height: f32) -> gpui::Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(theme::S1))
        .h(px(height))
        .opacity(shown)
}

/// The block an answer row is known by: its Markdown run's first.
pub(super) fn answer_first(blocks: &[ferrite_core::transcript::Block]) -> BlockId {
    let first = blocks.first().expect("markdown row has a block");
    first.markdown_run.unwrap_or(first.id)
}

/// The hover key a message's actions blend under.
pub(super) fn actions_key(message: &SharedString) -> SharedString {
    format!("actions:{message}").into()
}

/// The pointer on a message: its actions fade in and out with no wait
/// (`motion::HOVER_REVEAL`, the prototype's `.hact`).
pub(super) fn actions_listener(message: &SharedString) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    ferrite_ui::motion::hover_listener_with(
        actions_key(message),
        ferrite_ui::motion::HOVER_REVEAL,
        ferrite_ui::motion::HOVER_REVEAL,
    )
}

/// A message's time among its actions, as T3's reads (`8:26 pm`,
/// `yesterday at 8:26 pm`, `11/9 8:26 pm`: `clock::day_aware_label`), its
/// day in a tooltip (`8:26 pm, 9th November 2026`); `T_XS` tabular in
/// `TEXT_3`. Read as the row draws; the transcript is drawn again as
/// each minute turns, on the pulse clock's one timer, so it never goes
/// stale past midnight. A log from before stamps were kept shows the time
/// it printed (`7:31 pm`).
pub(super) fn message_time(
    id: SharedString,
    selector: &'static str,
    stamp: &str,
) -> gpui::Stateful<gpui::Div> {
    let time = ferrite_ui::components::tabular(
        div()
            .id(id)
            .debug_selector(move || selector.into())
            .text_size(px(theme::T_XS))
            .line_height(px(theme::LH_SM))
            .text_color(gpui::rgb(theme::TEXT_3)),
    );
    let Some(at) = ferrite_core::clock::parse_local(stamp) else {
        // A log from before stamps were kept: the time it printed.
        return time.child(SharedString::from(stamp.to_owned()));
    };
    // The Cockpit's sweep redraws the transcript as the minute turns over
    // (`CockpitView::message_minute`), the only time the label can change.
    let now = ferrite_core::clock::now();
    time.child(SharedString::from(ferrite_core::clock::day_aware_label(
        at, now,
    )))
    .tooltip(ferrite_ui::menu::tooltip(
        ferrite_core::clock::day_aware_tooltip(at),
    ))
}

/// When each turn's answer finished, by the turn's last prose block: its
/// turn end's `completed_at` (`7:31 pm`), when core observed one.
pub(super) fn answer_times(blocks: &[Block]) -> HashMap<BlockId, String> {
    let mut times = HashMap::new();
    let mut prose = None;
    for block in blocks {
        match &block.body {
            Body::Prompt(_) => prose = None,
            Body::Paragraph { .. }
            | Body::Heading { .. }
            | Body::Bullet { .. }
            | Body::Code { .. } => prose = Some(block.id),
            Body::TurnEnd(end) => {
                if let (Some(id), Some(at)) = (prose.take(), end.completed_at.clone()) {
                    times.insert(id, at);
                }
            }
            _ => {}
        }
    }
    times
}

#[cfg(test)]
mod tests {
    use super::answer_times;
    use ferrite_core::transcript::{Body, Input, Transcript};
    use ferrite_core::SessionEvent;

    fn turn(transcript: &mut Transcript, prompt: &str, answer: &str, at: Option<&str>) {
        transcript.apply(Input::Prompt(prompt.into()));
        transcript.apply(Input::Event(SessionEvent::TextDelta {
            text: answer.into(),
        }));
        if let Some(at) = at {
            transcript.apply(Input::CompletionObservation {
                elapsed_ms: 1_000,
                completed_at: at.into(),
                input_tokens: None,
                output_tokens: None,
                account: None,
            });
        }
    }

    /// An answer's time is when its turn finished, keyed by the turn's last
    /// prose; a turn never observed to finish has none.
    #[test]
    fn an_answer_is_timed_by_its_turn_end() {
        let mut transcript = Transcript::default();
        turn(&mut transcript, "one", "First.\n\n", Some("7:10 pm"));
        turn(&mut transcript, "two", "Second.\n\n", None);
        let times = answer_times(transcript.blocks());
        let prose: Vec<_> = transcript
            .blocks()
            .iter()
            .filter(|block| matches!(block.body, Body::Paragraph { .. }))
            .map(|block| block.id)
            .collect();
        assert_eq!(times.len(), 1);
        assert_eq!(times.get(&prose[0]).map(String::as_str), Some("7:10 pm"));
    }
}
