//! Words the operator writes on a pull request from the Timeline: a review
//! of the whole of it, a reply under a thread, and a thread resolved. `gh`
//! sends each once; what it refuses goes back in its field with why.

use std::collections::HashMap;

use ferrite_core::pull_request::{PrTarget, PrWrite, ReviewThread, Verdict};
use ferrite_pane::composer::{Composer, Role};
use ferrite_ui::components::{control_focus, text_button, ButtonKind};
use gpui::component::button::Button;
use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, App, ClickEvent, Context, Div, Entity, FocusHandle, Focusable, SharedString, WeakEntity, Window};

use super::{on, PrEvent, PrShown, PrTab, PrTone, PullRequestView, WirePr};

gpui::actions!(pr_words, [Send, Cancel, Next, Previous]);

/// The fields' key context: ⏎ is a new line, ⌘⏎ sends.
const KEY_CONTEXT: &str = "PrWords";
/// A field's and its buttons': ⇥ goes round them.
const CARD_CONTEXT: &str = "PrWordsCard";

/// What words are about.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Spot {
    Pr,
    /// An inline review thread, by its id.
    Thread(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
enum Stage {
    #[default]
    Rest,
    /// `gh` has it, or (once it took it) the PR is being read again.
    Sending,
    Failed(String),
}

#[derive(Default)]
struct Draft {
    field: Option<Field>,
    stage: Stage,
    /// The words on their way, out of the field so that it takes the next
    /// ones. None for a resolve.
    sent: Option<String>,
    /// `gh` took it.
    taken: bool,
    /// A reply of it is on the PR: with nothing more in it, it goes once the
    /// keyboard is elsewhere.
    answered: bool,
}

struct Field {
    /// Around the line and its buttons: never focused itself.
    card: FocusHandle,
    line: Entity<Composer>,
    /// Its buttons', in the order they are drawn.
    buttons: [FocusHandle; 3],
}

impl Field {
    /// Whether the line or a button of it has the keyboard, and is drawn.
    fn has_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.card.contains_focused(window, cx)
    }
}

impl Draft {
    /// What was refused goes back in the field, over what was typed since.
    fn give_back(&mut self, cx: &mut App) {
        let (Some(sent), Some(field)) = (self.sent.take(), &self.field) else {
            return;
        };
        field.line.update(cx, |line, cx| {
            let since = line.text().trim();
            let words = match (sent.is_empty(), since.is_empty()) {
                (true, _) => since.to_string(),
                (_, true) => sent,
                _ => format!("{sent}\n\n{since}"),
            };
            line.set(words, cx);
        });
    }
}

#[derive(Default)]
pub(super) struct Words(HashMap<(PrTarget, Spot), Draft>);

impl Words {
    fn get(&self, target: PrTarget, spot: &Spot) -> Option<&Draft> {
        self.0.get(&(target, spot.clone()))
    }

    fn sending(&self, target: PrTarget, spot: &Spot) -> bool {
        self.get(target, spot).is_some_and(|draft| draft.stage == Stage::Sending)
    }

    /// `target` was read again: what `gh` took is on it now.
    pub(super) fn landed(&mut self, target: PrTarget) {
        self.0.retain(|(of, _), draft| {
            if *of != target || !draft.taken {
                return true;
            }
            draft.stage = Stage::Rest;
            draft.taken = false;
            draft.answered = draft.sent.take().is_some();
            draft.field.is_some()
        });
    }

    pub(super) fn retain(&mut self, keep: impl Fn(&PrTarget) -> bool) {
        self.0.retain(|(target, _), _| keep(target));
    }
}

/// A field for words, drawn again as it empties or fills.
fn field(cx: &mut Context<PullRequestView>) -> Field {
    let line = cx.new(|cx| {
        let mut line = Composer::new(cx);
        line.set_role(Role::Field(Some(KEY_CONTEXT)), cx);
        line.set_visible_row_limit(ferrite_pane::composer::MAX_ROWS, cx);
        line
    });
    cx.observe(&line, |_, _, cx| cx.notify()).detach();
    Field { card: cx.focus_handle(), line, buttons: std::array::from_fn(|_| cx.focus_handle()) }
}

impl PullRequestView {
    /// The review's field is there before the Timeline draws it, and a
    /// reply's is gone once it is done with.
    pub(super) fn ready_words(&mut self, shown: PrShown, window: &Window, cx: &mut Context<Self>) {
        self.words.0.retain(|(_, spot), draft| {
            let done = *spot != Spot::Pr && draft.answered && draft.stage == Stage::Rest;
            !done || draft.field.as_ref().is_some_and(|field| {
                !field.line.read(cx).text().is_empty() || field.has_keyboard(window, cx)
            })
        });
        if shown.tab != PrTab::Timeline || !shown.branch {
            return;
        }
        let draft = self.words.0.entry((shown.target, Spot::Pr)).or_default();
        if draft.field.is_none() {
            draft.field = Some(field(cx));
        }
    }

    fn open_reply(&mut self, target: PrTarget, thread: String, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.words.0.entry((target, Spot::Thread(thread))).or_default();
        draft.answered = false;
        let field = draft.field.get_or_insert_with(|| field(cx));
        window.focus(&field.line.focus_handle(cx), cx);
        cx.notify();
    }

    fn close_reply(&mut self, target: PrTarget, spot: &Spot, cx: &mut Context<Self>) {
        if *spot != Spot::Pr && !self.words.sending(target, spot) {
            self.words.0.remove(&(target, spot.clone()));
            cx.notify();
        }
    }

    /// What is written at `spot`.
    fn written(&self, target: PrTarget, spot: &Spot, cx: &App) -> String {
        let field = self.words.get(target, spot).and_then(|draft| draft.field.as_ref());
        field.map_or_else(String::new, |field| field.line.read(cx).text().trim().to_string())
    }

    /// Ask the window to have `gh` do `write`, unless `spot` has one out.
    fn send(&mut self, target: PrTarget, spot: Spot, write: PrWrite, cx: &mut Context<Self>) {
        if self.words.sending(target, &spot) {
            return;
        }
        let draft = self.words.0.entry((target, spot.clone())).or_default();
        draft.stage = Stage::Sending;
        draft.sent = match &write {
            PrWrite::Review { body, .. } | PrWrite::Reply { body, .. } => Some(body.clone()),
            _ => None,
        };
        if let Some(field) = draft.field.as_ref().filter(|_| draft.sent.is_some()) {
            field.line.update(cx, |line, cx| line.set(String::new(), cx));
        }
        cx.emit(PrEvent::Send(target, spot, write));
        cx.notify();
    }

    /// Send what `spot` holds: a reply, or `verdict` on the PR. Only an
    /// approval says enough without words.
    fn say(&mut self, target: PrTarget, spot: Spot, verdict: Verdict, cx: &mut Context<Self>) {
        let body = self.written(target, &spot, cx);
        if body.is_empty() && (spot != Spot::Pr || verdict != Verdict::Approve) {
            return;
        }
        let write = match &spot {
            Spot::Pr => PrWrite::Review { verdict, body },
            Spot::Thread(thread) => PrWrite::Reply { thread: thread.clone(), body },
        };
        self.send(target, spot, write, cx);
    }

    /// `gh` was asked for what `Send` said, and `answer` will say what it
    /// made of it.
    pub fn sending(
        &mut self,
        target: PrTarget,
        spot: Spot,
        answer: std::io::Result<std::sync::mpsc::Receiver<std::io::Result<()>>>,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let done = ferrite_ui::answer::answered(answer, cx).await;
            this.update(cx, |view, cx| {
                if let Some(draft) = view.words.0.get_mut(&(target, spot)) {
                    match done {
                        Ok(()) => draft.taken = true,
                        Err(refused) => {
                            draft.stage = Stage::Failed(refused.to_string());
                            draft.give_back(cx);
                        }
                    }
                }
                cx.emit(PrEvent::Written(target));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Whether a field for words, or a button of one, has the keyboard. Not
    /// once it is off the screen, when the keyboard is the window's to place.
    pub fn words_hold_keyboard(&self, window: &Window, cx: &App) -> bool {
        let mut fields = self.words.0.values().filter_map(|draft| draft.field.as_ref());
        fields.any(|field| field.has_keyboard(window, cx))
    }

    /// The Timeline's first card: a review of the PR. Its author is offered
    /// no verdict, nor is anyone once it is merged or closed.
    pub(super) fn review_card(&self, target: PrTarget, pr: &WirePr, this: &WeakEntity<Self>, cx: &App) -> Option<AnyElement> {
        // Only GitHub's, from a Server that can send it.
        if pr.head_oid.is_none() || pr.merging.is_unread() {
            return None;
        }
        let judges = !pr.viewer_is_author && !PrTone::of_snapshot(pr).settled();
        let mut verdicts = vec![("pr-say-comment", "Comment", Verdict::Comment)];
        if judges {
            verdicts.push(("pr-say-changes", "Request changes", Verdict::RequestChanges));
            verdicts.push(("pr-say-approve", "Approve", Verdict::Approve));
        }
        let held = self.words.sending(target, &Spot::Pr);
        let wordless = self.written(target, &Spot::Pr, cx).is_empty();
        let buttons = verdicts.into_iter().map(|(id, label, verdict)| {
            let off = held || wordless && verdict != Verdict::Approve;
            let button = text_button(id, ButtonKind::Plain, label, off, cx)
                .debug_selector(move || id.into())
                .on_click(on(this, move |view, _: &ClickEvent, window, cx| {
                    view.keyboard_to_field(target, &Spot::Pr, window, cx);
                    view.say(target, Spot::Pr, verdict, cx)
                }));
            (button, !off)
        });
        let buttons = buttons.collect();
        Some(self.words_card(target, Spot::Pr, "pr-say", "Leave a comment", buttons, this, cx)?.into_any_element())
    }

    /// Under a thread: its reply being written, or the ways to answer it.
    pub(super) fn thread_foot(
        &self,
        target: PrTarget,
        index: usize,
        resolved: bool,
        thread: &ReviewThread,
        this: &WeakEntity<Self>,
        cx: &App,
    ) -> Option<AnyElement> {
        let spot = Spot::Thread(thread.id.clone());
        let draft = self.words.get(target, &spot);
        let held = self.words.sending(target, &spot);
        let button = |id: &'static str, label: &'static str, off: bool| {
            text_button((id, index), ButtonKind::Quiet, label, off, cx).debug_selector(move || format!("{id}-{index}"))
        };
        if draft.is_some_and(|draft| draft.field.is_some()) {
            let empty = self.written(target, &spot, cx).is_empty();
            let (gone, said) = (spot.clone(), spot.clone());
            let buttons = vec![
                (
                    button("pr-reply-cancel", "Cancel", held)
                        .on_click(on(this, move |view, _: &ClickEvent, _, cx| view.close_reply(target, &gone, cx))),
                    !held,
                ),
                (
                    button("pr-reply-send", "Reply", held || empty).on_click(on(this, move |view, _: &ClickEvent, window, cx| {
                        view.keyboard_to_field(target, &said, window, cx);
                        view.say(target, said.clone(), Verdict::Comment, cx)
                    })),
                    !held && !empty,
                ),
            ];
            return Some(self.words_card(target, spot, "pr-reply-card", "Reply", buttons, this, cx)?.into_any_element());
        }
        let reply = thread.can_reply.then(|| {
            let thread = thread.id.clone();
            button("pr-reply-open", "Reply", held).on_click(on(this, move |view, _: &ClickEvent, window, cx| {
                view.open_reply(target, thread.clone(), window, cx)
            }))
        });
        let (may, label) = match resolved {
            true => (thread.can_unresolve, "Unresolve"),
            false => (thread.can_resolve, "Resolve"),
        };
        let settle = may.then(|| {
            let id = thread.id.clone();
            button("pr-resolve", label, held).on_click(on(this, move |view, event: &ClickEvent, _, cx| {
                // The second press of a double click would take it back.
                if event.click_count() > 1 {
                    return;
                }
                let thread = id.clone();
                let write = match resolved {
                    true => PrWrite::Unresolve { thread },
                    false => PrWrite::Resolve { thread },
                };
                view.send(target, Spot::Thread(id.clone()), write, cx);
            }))
        });
        if reply.is_none() && settle.is_none() {
            return None;
        }
        use ferrite_ui::theme::{S2, S4};
        // Out by a button's own inset: its label starts where the words do.
        let row = div().flex().gap(px(S2)).ml(px(-S4)).children(reply).children(settle);
        Some(div().children(self.refused(target, &spot)).child(row).into_any_element())
    }

    /// Why `gh` did not take what `spot` last sent.
    fn refused(&self, target: PrTarget, spot: &Spot) -> Option<Div> {
        let Stage::Failed(why) = &self.words.get(target, spot)?.stage else {
            return None;
        };
        Some(
            div()
                .debug_selector(|| "pr-words-refused".into())
                .text_color(rgb(ferrite_ui::theme::DANGER))
                .child(SharedString::from(why.clone())),
        )
    }

    /// A button of `spot`'s was pressed from the keyboard, and may stop
    /// taking it: back to the field.
    fn keyboard_to_field(&self, target: PrTarget, spot: &Spot, window: &mut Window, cx: &mut Context<Self>) {
        let field = self.words.get(target, spot).and_then(|draft| draft.field.as_ref());
        if let Some(field) = field.filter(|field| field.has_keyboard(window, cx)) {
            window.focus(&field.line.focus_handle(cx), cx);
        }
    }

    /// `spot`'s field over its `buttons`, each with whether it can be
    /// pressed, and why the last send failed.
    fn words_card(
        &self,
        target: PrTarget,
        spot: Spot,
        selector: &'static str,
        hint: &'static str,
        buttons: Vec<(Button, bool)>,
        this: &WeakEntity<Self>,
        cx: &App,
    ) -> Option<Div> {
        use ferrite_ui::theme::*;
        let draft = self.words.get(target, &spot)?;
        let field = draft.field.as_ref()?;
        let line = field.line.clone();
        let empty = line.read(cx).text().is_empty();
        let hint = if draft.stage == Stage::Sending { "Sending\u{2026}" } else { hint };
        let gone = spot.clone();
        let mut walk = vec![line.focus_handle(cx)];
        let buttons: Vec<_> = buttons
            .into_iter()
            .zip(&field.buttons)
            .map(|((button, on), handle)| {
                walk.extend(on.then(|| handle.clone()));
                button
                    .track_focus(handle)
                    .focus_visible(control_focus)
                    .capture_any_mouse_down(|_, window, _| window.prevent_default())
            })
            .collect();
        let step = |by: usize| {
            let walk = walk.clone();
            move |window: &mut Window, cx: &mut App| {
                let at = walk.iter().position(|stop| stop.is_focused(window)).unwrap_or(0);
                window.focus(&walk[(at + by) % walk.len()], cx);
            }
        };
        let (next, previous) = (step(1), step(walk.len() - 1));
        let refused = self.refused(target, &spot);
        let card = div().track_focus(&field.card);
        Some(card.child(
            div()
                .debug_selector(move || selector.into())
                .flex()
                .flex_col()
                .gap(px(S4))
                .my(px(S4))
                .p(px(S4))
                .rounded(px(R_CTL))
                .bg(rgb(FLOAT))
                .border_1()
                .border_color(LINE_2)
                .key_context(CARD_CONTEXT)
                .track_focus(&line.focus_handle(cx))
                .on_action(move |_: &Next, window, cx| next(window, cx))
                .on_action(move |_: &Previous, window, cx| previous(window, cx))
                .on_action(on(this, move |view, _: &Send, _, cx| {
                    view.say(target, spot.clone(), Verdict::Comment, cx)
                }))
                .on_action(on(this, move |view, _: &Cancel, _, cx| view.close_reply(target, &gone, cx)))
                .child(ferrite_ui::field::hinted(line, hint, empty))
                .children(refused)
                .child(div().flex().justify_end().gap(px(S2)).children(buttons)),
        ))
    }

    /// The field at `spot`: what the tests type in.
    #[cfg(any(test, feature = "test-support"))]
    pub fn words_field(&self, target: PrTarget, spot: Spot) -> Option<Entity<Composer>> {
        Some(self.words.get(target, &spot)?.field.as_ref()?.line.clone())
    }
}
