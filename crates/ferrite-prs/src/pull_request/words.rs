//! Words the operator writes on a pull request from the Timeline: a review
//! of the whole of it, a reply under a thread, and a thread resolved. `gh`
//! sends each once; what it refuses stays in its field with why.

use std::collections::HashMap;

use ferrite_core::pull_request::{PrTarget, PrWrite, ReviewThread, Verdict};
use ferrite_pane::composer::{Composer, Role};
use ferrite_ui::components::{text_button, ButtonKind};
use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, App, ClickEvent, Context, Div, Entity, Focusable, SharedString, WeakEntity, Window};

use super::{on, PrEvent, PrShown, PrTab, PrTone, PullRequestView, WirePr};

gpui::actions!(pr_words, [Send, Cancel]);

/// The fields' key context: ⏎ is a new line, ⌘⏎ sends.
const KEY_CONTEXT: &str = "PrWords";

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
    field: Option<Entity<Composer>>,
    stage: Stage,
    /// The words went, not a resolve: the field goes with them.
    spoken: bool,
    /// `gh` took it.
    taken: bool,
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
            if draft.spoken {
                return false;
            }
            draft.stage = Stage::Rest;
            draft.taken = false;
            draft.field.is_some()
        });
    }

    pub(super) fn retain(&mut self, keep: impl Fn(&PrTarget) -> bool) {
        self.0.retain(|(target, _), _| keep(target));
    }
}

/// A field for words, drawn again as it empties or fills.
fn field(cx: &mut Context<PullRequestView>) -> Entity<Composer> {
    let field = cx.new(|cx| {
        let mut line = Composer::new(cx);
        line.set_role(Role::Field(Some(KEY_CONTEXT)), cx);
        line.set_visible_row_limit(ferrite_pane::composer::MAX_ROWS, cx);
        line
    });
    cx.observe(&field, |_, _, cx| cx.notify()).detach();
    field
}

impl PullRequestView {
    /// The review's field is there before the Timeline draws it.
    pub(super) fn ready_review(&mut self, shown: PrShown, cx: &mut Context<Self>) {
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
        let field = draft.field.get_or_insert_with(|| field(cx));
        window.focus(&field.focus_handle(cx), cx);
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
        field.map_or_else(String::new, |field| field.read(cx).text().trim().to_string())
    }

    /// Ask the window to have `gh` do `write`, unless `spot` has one out.
    fn send(&mut self, target: PrTarget, spot: Spot, write: PrWrite, cx: &mut Context<Self>) {
        if self.words.sending(target, &spot) {
            return;
        }
        let draft = self.words.0.entry((target, spot.clone())).or_default();
        draft.stage = Stage::Sending;
        draft.spoken = matches!(write, PrWrite::Review { .. } | PrWrite::Reply { .. });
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
                        Err(refused) => draft.stage = Stage::Failed(refused.to_string()),
                    }
                }
                cx.emit(PrEvent::Written(target));
                cx.notify();
            })
            .ok();
        })
        .detach();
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
            text_button(id, ButtonKind::Plain, label, off, cx)
                .debug_selector(move || id.into())
                .on_click(on(this, move |view, _: &ClickEvent, _, cx| view.say(target, Spot::Pr, verdict, cx)))
                .into_any_element()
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
                button("pr-reply-cancel", "Cancel", held)
                    .on_click(on(this, move |view, _: &ClickEvent, _, cx| view.close_reply(target, &gone, cx)))
                    .into_any_element(),
                button("pr-reply-send", "Reply", held || empty)
                    .on_click(on(this, move |view, _: &ClickEvent, _, cx| {
                        view.say(target, said.clone(), Verdict::Comment, cx)
                    }))
                    .into_any_element(),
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
            button("pr-resolve", label, held).on_click(on(this, move |view, _: &ClickEvent, _, cx| {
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

    /// `spot`'s field over its `buttons`, with why the last send failed.
    fn words_card(
        &self,
        target: PrTarget,
        spot: Spot,
        selector: &'static str,
        hint: &'static str,
        buttons: Vec<AnyElement>,
        this: &WeakEntity<Self>,
        cx: &App,
    ) -> Option<Div> {
        use ferrite_ui::theme::*;
        let line = self.words.get(target, &spot)?.field.clone()?;
        let empty = line.read(cx).text().is_empty();
        let gone = spot.clone();
        let refused = self.refused(target, &spot);
        Some(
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
                .track_focus(&line.focus_handle(cx))
                .on_action(on(this, move |view, _: &Send, _, cx| {
                    view.say(target, spot.clone(), Verdict::Comment, cx)
                }))
                .on_action(on(this, move |view, _: &Cancel, _, cx| view.close_reply(target, &gone, cx)))
                .child(ferrite_ui::field::hinted(line, hint, empty))
                .children(refused)
                .child(div().flex().justify_end().gap(px(S2)).children(buttons)),
        )
    }

    /// The field at `spot`: what the tests type in.
    #[cfg(any(test, feature = "test-support"))]
    pub fn words_field(&self, target: PrTarget, spot: Spot) -> Option<Entity<Composer>> {
        self.words.get(target, &spot)?.field.clone()
    }
}
