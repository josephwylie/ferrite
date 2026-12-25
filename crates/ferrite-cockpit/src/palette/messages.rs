//! What past Threads say of the words typed (ADR 0060): each machine's
//! answer as it comes, merged newest first. Until a machine answers for new
//! words, its rows that still say them stand, so typing on empties nothing.

use std::ops::Range;

use ferrite_core::search::{Hit, Query, Who};
use ferrite_core::{MachineId, ThreadKey};
use gpui::prelude::*;
use gpui::{div, px, rgb, SharedString, StyledText};

use ferrite_ui::components;
use ferrite_ui::theme::*;

/// How many rows it lists, however many machines answer.
const LISTED: usize = 30;
/// How much of a row the Thread's name may take.
const NAME_W: f32 = PALETTE_W * 0.3;

/// A message that says the words typed, and what its row says of its Thread.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Message {
    pub hit: Hit,
    pub thread: ThreadKey,
    pub name: SharedString,
    pub age: SharedString,
}

/// One machine's answer to the words last asked of it.
struct Answer {
    machine: MachineId,
    messages: Vec<Message>,
    total: usize,
    /// It has not answered for the words now typed.
    due: bool,
}

#[derive(Default)]
pub(super) struct Messages {
    /// The words looked for, and as typed.
    query: Option<(Query, String)>,
    /// The window has asked the machines for them.
    asked: bool,
    answers: Vec<Answer>,
    /// The answers' messages in the order listed, each with its marks.
    rows: Vec<(Message, Vec<Range<usize>>)>,
    /// The wait has lasted `SCROLL_END_SHOW_DELAY_MS`.
    slow: bool,
}

impl Messages {
    /// Look for `typed`, and whether that is to be asked anew. Too few
    /// letters look for nothing.
    pub fn look_for(&mut self, typed: &str) -> bool {
        if self.typed() == Some(typed) {
            return false;
        }
        let Some(query) = Query::of(typed) else {
            *self = Self::default();
            return false;
        };
        for answer in &mut self.answers {
            answer.messages.retain(|message| query.find(&message.hit.line).is_some());
            answer.total = answer.messages.len();
            answer.due = true;
        }
        self.query = Some((query, typed.to_string()));
        self.asked = false;
        self.merge();
        true
    }

    pub fn typed(&self) -> Option<&str> {
        self.query.as_ref().map(|(_, typed)| typed.as_str())
    }

    pub fn asked(&mut self, machines: Vec<MachineId>) {
        self.asked = true;
        self.answers.retain(|answer| machines.contains(&answer.machine));
        for machine in machines {
            if !self.answers.iter().any(|answer| answer.machine == machine) {
                self.answers.push(Answer { machine, messages: Vec::new(), total: 0, due: true });
            }
        }
        self.merge();
    }

    pub fn answered(&mut self, typed: &str, machine: MachineId, messages: Vec<Message>, total: usize) {
        if self.typed() != Some(typed) {
            return;
        }
        if let Some(answer) = self.answers.iter_mut().find(|answer| answer.machine == machine) {
            *answer = Answer { machine, messages, total, due: false };
        }
        self.merge();
    }

    fn merge(&mut self) {
        let Some((query, _)) = &self.query else {
            return;
        };
        let messages = self.answers.iter().flat_map(|answer| &answer.messages);
        self.rows = messages.map(|message| (message.clone(), query.marks(&message.hit.line))).collect();
        self.rows.sort_by_key(|(message, _)| message.hit.rank());
        self.rows.truncate(LISTED);
        self.slow &= self.waiting();
    }

    pub fn rows(&self) -> &[(Message, Vec<Range<usize>>)] {
        &self.rows
    }

    /// `30 of 412`, when not every message is listed.
    pub fn cut(&self) -> Option<SharedString> {
        let total: usize = self.answers.iter().map(|answer| answer.total).sum();
        (total > self.rows.len()).then(|| format!("{} of {total}", self.rows.len()).into())
    }

    pub fn waiting(&self) -> bool {
        self.query.is_some() && (!self.asked || self.answers.iter().any(|answer| answer.due))
    }

    /// `SCROLL_END_SHOW_DELAY_MS` has passed since words were typed.
    pub fn beat(&mut self) {
        self.slow = self.waiting();
    }

    pub fn slow(&self) -> bool {
        self.slow
    }
}

impl Message {
    /// Which message it is, whatever words found it.
    pub(super) fn place(&self) -> (ThreadKey, u64) {
        (self.thread, self.hit.lines.start.offset())
    }

    /// Its row: who said it, its Thread, its words round the match with
    /// `marks` lit, and its age.
    pub(super) fn element(
        &self,
        at: usize,
        marks: &[Range<usize>],
        cursor: bool,
    ) -> gpui::Stateful<gpui::Div> {
        let ink = if cursor { TEXT } else { TEXT_2 };
        let who = match self.hit.who {
            Who::You => ferrite_ui::icons::MESSAGE_CIRCLE,
            Who::Agent => ferrite_ui::icons::BOT,
        };
        let line = StyledText::new(self.hit.line.clone())
            .with_highlights(components::match_highlights(marks, false));
        let face = ferrite_ui::menu::row_frame(cursor)
            .flex_shrink_0()
            .debug_selector(move || format!("palette-row-{at}"))
            .text_color(rgb(ink))
            .child(ferrite_ui::icons::icon(who, ICON_SM, ink))
            .child(div().flex_shrink_0().max_w(px(NAME_W)).truncate().child(self.name.clone()))
            .child(div().flex_1().min_w_0().truncate().text_color(rgb(TEXT_3)).child(line))
            .when(!self.age.is_empty(), |row| {
                row.child(ferrite_ui::menu::key_label(&self.age).flex_shrink_0())
            });
        ferrite_ui::menu::with_role(("palette-row", at), face, cursor, true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_core::thread_log::page::Place;
    use ferrite_core::ThreadId;

    fn message(machine: u32, at: u64, said_ms: i64, line: &str) -> Message {
        let thread = ThreadKey::fixture(machine, 1);
        Message {
            hit: Hit {
                thread: ThreadId::new(1),
                lines: Place::at(at)..Place::LAST,
                who: Who::You,
                line: line.into(),
                said_ms: Some(said_ms),
                together: true,
            },
            thread,
            name: "a thread".into(),
            age: "2h".into(),
        }
    }

    fn machine(id: u32) -> MachineId {
        ThreadKey::fixture(id, 1).machine()
    }

    fn lines(messages: &Messages) -> Vec<&str> {
        messages.rows().iter().map(|(message, _)| message.hit.line.as_str()).collect()
    }

    #[test]
    fn a_slow_machine_holds_up_no_other() {
        let mut messages = Messages::default();
        assert!(messages.look_for("port"));
        messages.asked(vec![machine(0), machine(1)]);
        messages.answered("port", machine(0), vec![message(0, 1, 5, "port here")], 1);
        assert_eq!(lines(&messages), ["port here"]);
        assert!(messages.waiting());
        messages.answered("port", machine(1), vec![message(1, 1, 9, "port there")], 1);
        assert_eq!(lines(&messages), ["port there", "port here"], "newest first, whoever answers first");
        assert!(!messages.waiting());
    }

    #[test]
    fn an_answer_to_words_typed_over_is_dropped() {
        let mut messages = Messages::default();
        messages.look_for("port");
        messages.asked(vec![machine(0)]);
        messages.look_for("port f");
        messages.asked(vec![machine(0)]);
        messages.answered("port", machine(0), vec![message(0, 1, 5, "port here")], 1);
        assert!(messages.rows().is_empty());
        assert!(messages.waiting());
    }

    #[test]
    fn typing_on_keeps_the_rows_that_still_say_it() {
        let mut messages = Messages::default();
        messages.look_for("po");
        messages.asked(vec![machine(0)]);
        let said = vec![message(0, 1, 5, "port here"), message(0, 2, 4, "a pond")];
        messages.answered("po", machine(0), said, 40);
        assert_eq!(messages.cut().as_deref(), Some("2 of 40"));
        messages.look_for("por");
        assert_eq!(lines(&messages), ["port here"]);
        assert_eq!(messages.rows()[0].1, [0..3]);
        assert_eq!(messages.cut(), None);
    }

    #[test]
    fn too_little_typed_lists_nothing() {
        let mut messages = Messages::default();
        messages.look_for("port");
        messages.asked(vec![machine(0)]);
        messages.answered("port", machine(0), vec![message(0, 1, 5, "port here")], 1);
        assert!(!messages.look_for("p"));
        assert!(messages.rows().is_empty() && !messages.waiting());
    }

    #[test]
    fn it_says_it_searches_only_when_it_takes_a_moment() {
        let mut messages = Messages::default();
        messages.look_for("port");
        messages.asked(vec![machine(0)]);
        assert!(!messages.slow());
        messages.beat();
        messages.look_for("port f");
        assert!(messages.slow(), "typing on does not blink it");
        messages.asked(vec![machine(0)]);
        messages.answered("port f", machine(0), Vec::new(), 0);
        assert!(!messages.slow());
    }
}
