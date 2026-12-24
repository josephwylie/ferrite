//! What the window does once its Server answers (ADR 0041). An act whose
//! reply the window reads is an `Ask`: the press returns at once and what
//! follows the answer waits here. An Engine in this process answers as it
//! is asked, so what follows runs in the press, as it always did; a
//! Server's answer rings the bell and the pump runs it.
//!
//! What acts on a row of a Thread's history, which may be older than all its
//! Pane draws, is one too. Which rows there are is read off the whole history
//! (`ThreadView::rows`), never off what is drawn; what a row says is had by
//! its name (`read_rows`), from the window where it holds it, else from the
//! Thread's Server.

use super::CockpitView;
use ferrite_client::cockpit::Ask;
use ferrite_core::activity::Subject;
use ferrite_core::transcript::{Block, BlockId, Body};
use ferrite_core::ThreadKey;
use gpui::{Context, Window};
use std::collections::HashSet;
use std::io;
use std::ops::RangeInclusive;

/// One answer to come: true once it came and what follows it ran.
type Then = Box<dyn FnMut(&mut CockpitView, &mut Context<CockpitView>) -> bool>;

#[derive(Default)]
pub(crate) struct Awaited {
    /// The answers the window waits for, oldest ask first.
    answers: Vec<Then>,
    /// What the operator asked of rows that are on their way (`with_rows`).
    acts: HashSet<(ThreadKey, &'static str)>,
}

impl CockpitView {
    /// Run `then` with `ask`'s answer: now when it is answered already,
    /// else from the pump that reads it.
    pub(super) fn when_answered<T: 'static>(
        &mut self,
        mut ask: Ask<T>,
        then: impl FnOnce(&mut Self, io::Result<T>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if let Some(answer) = ask.answer() {
            return then(self, answer, cx);
        }
        let mut then = Some(then);
        self.awaited.answers.push(Box::new(move |view, cx| {
            let Some(answer) = ask.answer() else {
                return false;
            };
            if let Some(then) = then.take() {
                then(view, answer, cx);
            }
            true
        }));
    }

    /// `when_answered` for what needs the window: now when the ask is
    /// answered already, else once the answer is back in the window's
    /// hands, a turn of the loop after the pump reads it.
    pub(super) fn when_answered_in<T: 'static>(
        &mut self,
        mut ask: Ask<T>,
        window: &mut Window,
        then: impl FnOnce(&mut Self, io::Result<T>, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if let Some(answer) = ask.answer() {
            return then(self, answer, window, cx);
        }
        let window = window.window_handle();
        self.when_answered(
            ask,
            move |_, answer, cx| {
                let view = cx.entity().downgrade();
                cx.defer(move |cx| {
                    let _ = window.update(cx, |_, window, cx| {
                        let _ = view.update(cx, |view, cx| then(view, answer, window, cx));
                    });
                });
            },
            cx,
        );
    }

    /// Run `then` with the answers of all of `asks`, in their order, once
    /// the last has come: a press on several Threads at once.
    pub(super) fn when_all_answered<T: 'static>(
        &mut self,
        mut asks: Vec<Ask<T>>,
        then: impl FnOnce(&mut Self, Vec<io::Result<T>>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let mut answers: Vec<Option<io::Result<T>>> = asks.iter().map(|_| None).collect();
        let mut all_came = move || {
            for (ask, answer) in asks.iter_mut().zip(answers.iter_mut()) {
                if answer.is_none() {
                    *answer = ask.answer();
                }
            }
            answers
                .iter()
                .all(Option::is_some)
                .then(|| answers.drain(..).flatten().collect::<Vec<_>>())
        };
        if let Some(answers) = all_came() {
            return then(self, answers, cx);
        }
        let mut then = Some(then);
        self.awaited.answers.push(Box::new(move |view, cx| {
            let Some(answers) = all_came() else {
                return false;
            };
            if let Some(then) = then.take() {
                then(view, answers, cx);
            }
            true
        }));
    }

    /// Run what follows each answer that came, in the order asked. An ask
    /// made by one of them waits behind those already waiting.
    pub(super) fn settle_asks(&mut self, cx: &mut Context<Self>) {
        let mut waiting = std::mem::take(&mut self.awaited.answers);
        waiting.retain_mut(|then| !then(self, cx));
        waiting.append(&mut self.awaited.answers);
        self.awaited.answers = waiting;
    }

    /// Have the rows of `subject` that `names` spans, whole: `then` hears them
    /// now where the window holds them all, else once the Thread's Server has
    /// read them from its log.
    pub(super) fn read_rows(
        &mut self,
        thread: ThreadKey,
        subject: Subject,
        names: RangeInclusive<BlockId>,
        then: impl FnOnce(&mut Self, io::Result<Vec<Block>>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let open = self.cockpit.read(cx).thread(thread);
        if let Some(rows) = open.and_then(|open| open.rows_of(&subject, &names)) {
            let rows = rows.into_iter().cloned().collect();
            return then(self, Ok(rows), cx);
        }
        let page = self.cockpit.update(cx, |cockpit, _| cockpit.read_rows(thread, subject, &names));
        self.when_answered(
            page,
            move |view, page, cx| {
                let rows = page.map(|page| page.rows_of(&names)).and_then(|rows| match rows.is_empty() {
                    false => Ok(rows),
                    true => Err(io::Error::other("its history no longer has it")),
                });
                then(view, rows, cx);
                cx.notify();
            },
            cx,
        );
    }

    /// `act` on those rows of Main, which the operator asked to `doing`. The
    /// Thread is told where that cannot be, and a press while the same is on
    /// its way asks nothing more.
    pub(super) fn with_rows(
        &mut self,
        thread: ThreadKey,
        names: RangeInclusive<BlockId>,
        doing: &'static str,
        act: impl FnOnce(&mut Self, Vec<Block>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if !self.awaited.acts.insert((thread, doing)) {
            return;
        }
        let then = move |view: &mut Self, rows: io::Result<Vec<Block>>, cx: &mut Context<Self>| {
            view.awaited.acts.remove(&(thread, doing));
            match rows {
                Ok(rows) => act(view, rows, cx),
                Err(why) => view.refuse(thread, doing, &why.to_string(), cx),
            }
        };
        self.read_rows(thread, Subject::Main, names, then, cx);
    }

    /// `act` on the words of the prompt `row` of `thread`'s Main (`with_rows`).
    pub(super) fn with_prompt(
        &mut self,
        thread: ThreadKey,
        row: BlockId,
        doing: &'static str,
        act: impl FnOnce(&mut Self, String, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let act = move |view: &mut Self, rows: Vec<Block>, cx: &mut Context<Self>| {
            match rows.into_iter().map(|row| row.body).next() {
                Some(Body::Prompt(words)) => act(view, words, cx),
                _ => view.refuse(thread, doing, "its history no longer has that prompt", cx),
            }
        };
        self.with_rows(thread, row..=row, doing, act, cx);
    }

    /// Say in `thread` why the operator cannot do what they asked to.
    pub(super) fn refuse(&mut self, thread: ThreadKey, doing: &str, why: &str, cx: &mut Context<Self>) {
        let said = format!("{doing} refused: {why}");
        self.cockpit.update(cx, |cockpit, _| cockpit.say(thread, said));
        cx.notify();
    }
}
