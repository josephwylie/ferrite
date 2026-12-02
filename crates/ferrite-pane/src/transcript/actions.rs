//! The actions under a prompt or an answer, shown under the pointer,
//! and the time an answer finished.

use std::collections::HashMap;

use ferrite_core::transcript::{Block, BlockId, Body};
use gpui::{div, prelude::*, px, AnyElement, App, Context, Entity, MouseButton, SharedString, Window};

use super::rows::RowId;
use super::TranscriptView;
use crate::pane::DisclosureId;
use ferrite_ui::{pointer::Pointer, theme};

impl TranscriptView {
    /// A message's `Copy` (`components::copy_button`, the message action's
    /// door): `text` to the clipboard, a check for `COPIED_HOLD_MS` after.
    pub(super) fn copy_action(&self, row: &RowId, text: String) -> AnyElement {
        let id = gpui::ElementId::from(SharedString::from(format!(
            "message-copy-{}-{row:?}",
            self.input.presentation.namespace
        )));
        // The hover blend draws through this cached view: ask for its next
        // frame.
        let t = ferrite_ui::motion::hover_t(&ferrite_ui::pointer::hover_key(&id));
        if t > 0. && t < 1. {
            crate::file_links::mark_fading();
        }
        div()
            .debug_selector(|| "message-copy".into())
            .flex_shrink_0()
            .child(ferrite_ui::components::copy_button(id, text))
            .into_any_element()
    }

    /// A long prompt's `Show full message` / `Show less` (T3's ghost-muted
    /// xs button): `TEXT_2` meta type, `TEXT` on the raised hover
    /// ground, toggling its clamp (`DisclosureId::Prompt`).
    pub(super) fn clamp_toggle(&self, clamp: DisclosureId, open: bool, view: Option<Entity<Self>>) -> AnyElement {
        div()
            .id(SharedString::from(format!(
                "prompt-clamp-{}-{clamp:?}",
                self.input.presentation.namespace
            )))
            .debug_selector(|| "prompt-clamp-toggle".into())
            .flex()
            .items_center()
            .h(px(theme::MESSAGE_ACTION))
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

    /// A message action's door — its selector, glyph and label — doing
    /// `press` at the press's point, or, while it cannot be asked
    /// (`allowed`), its glyph faded and its tooltip saying why.
    pub(super) fn message_door(
        &self,
        row: &RowId,
        (selector, glyph, label): (&'static str, &'static str, &'static str),
        allowed: &Result<(), SharedString>,
        view: Entity<Self>,
        press: impl Fn(&mut Self, gpui::Point<gpui::Pixels>, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        let id = gpui::ElementId::from(SharedString::from(format!(
            "{selector}-{}-{row:?}",
            self.input.presentation.namespace
        )));
        let door = div()
            .id(id.clone())
            .debug_selector(move || selector.into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(px(theme::MESSAGE_ACTION))
            .rounded(px(theme::R_CTL));
        let face = |opacity| {
            ferrite_ui::icons::icon(glyph, theme::ICON_SM, theme::TEXT_2)
                .opacity(opacity)
        };
        let door = match allowed {
            Err(why) => door
                .tooltip(ferrite_ui::menu::tooltip(format!("{label} \u{b7} {why}")))
                .child(face(0.4)),
            Ok(()) => {
                let key = ferrite_ui::pointer::hover_key(&id);
                // The hover blend draws through this cached view: ask for
                // its next frame.
                let t = ferrite_ui::motion::hover_t(&key);
                if t > 0. && t < 1. {
                    crate::file_links::mark_fading();
                }
                use ferrite_ui::pointer::PointerPressed;
                door.hover_raised(key)
                    .press_raised()
                    .tooltip(ferrite_ui::menu::tooltip(label))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |event, _, cx| {
                        cx.stop_propagation();
                        let at = event.position();
                        view.update(cx, |view, cx| press(view, at, cx));
                    })
                    .child(face(1.))
            }
        };
        door.into_any_element()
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

/// A message's actions (`MESSAGE_ACTION`s in a row), laid out at rest but
/// shown only under the pointer anywhere on the message, the latest
/// answer's too (Claude's: actions, not content, never stand at rest), at
/// `shown` (`actions_listener`).
pub(super) fn message_actions(shown: f32) -> gpui::Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(theme::S1))
        .h(px(theme::MESSAGE_ACTION))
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

/// The pointer on a message: its actions fade in and out over 200ms with
/// no wait (`motion::ACTIONS`, T3's).
pub(super) fn actions_listener(message: &SharedString) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    ferrite_ui::motion::hover_listener_with(
        actions_key(message),
        ferrite_ui::motion::ACTIONS,
        ferrite_ui::motion::ACTIONS,
    )
}

/// A message's time among its actions, as T3's reads (`8:26 pm`,
/// `yesterday at 8:26 pm`, `11/9 8:26 pm`: `clock::day_aware_label`), its
/// day in a tooltip (`8:26 pm, 9th November 2026`); meta type in
/// `TEXT_2`. Read as the row draws; the transcript is drawn again as
/// each minute turns, on the pulse clock's one timer, so it never goes
/// stale past midnight. A log from before stamps were kept shows the time
/// it printed (`7:31 pm`).
pub(super) fn message_time(
    id: SharedString,
    selector: &'static str,
    stamp: &str,
) -> gpui::Stateful<gpui::Div> {
    let time = div()
        .id(id)
        .debug_selector(move || selector.into())
        .px(px(theme::S2))
        .text_size(px(theme::T_SM))
        .line_height(px(theme::LH_SM))
        .text_color(gpui::rgb(theme::TEXT_2));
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
