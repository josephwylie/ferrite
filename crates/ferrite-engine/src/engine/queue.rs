//! The operator's prompts no agent is known to have read: where each stands,
//! and that the Thread's log holds it (`HeldPrompts`). No dispatch logic.
//!
//! One map holds them all, each at one stage, in the order they go out. A
//! prompt an agent has read leaves it for `history`. Whatever a provider says
//! moves only the prompts that provider can speak for: `observe` is told who
//! it is.
//!
//! What it holds is written nowhere but in the log (`lines`).
use crate::providers::{Reading, LEFT_ITS_QUEUE};
use ferrite_core::prompt_queue::{mint_prompt_id, Delivery, QueueItem};
use ferrite_core::provider::Provider;
use ferrite_core::thread_log::{Handed, HeldPrompt, Went};
use ferrite_core::{QueueEvent, QueuedPrompt};
use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

mod earlier;
mod lines;
#[cfg(test)]
mod tests;

pub(super) use earlier::Carried;
pub(super) use lines::late;

/// How long whoever waits for word of a prompt waits: for the disk to save
/// its line, for a disk to say what an agent read, for a provider to say it
/// took it. Over twice the longest a drive was seen to take and still save
/// one, 13.2 s (ADR 0009).
pub(super) const WITHIN: Duration = Duration::from_secs(30);

/// How many of the ids that are history are kept.
const HISTORY: usize = 4096;

/// What becomes of a queued prompt once the provider confirms it took it
/// back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Then {
    /// It is gone.
    Drop,
    /// It goes back to the Composer, ahead of the draft when `prepend`.
    Restore { prepend: bool },
    /// It goes out again at once, the next to go: send now.
    Resend,
}

/// A take-back the provider has not answered yet.
#[derive(Clone, Serialize, Deserialize)]
struct Cancelling {
    native: String,
    id: String,
    then: Then,
}

/// A prompt, under the client id its provider is handed it with.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Held {
    pub id: String,
    pub text: String,
}

/// What a prompt no agent has waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Until {
    /// The running turn's end.
    TurnEnds,
    /// The Session can take it: it starts, or cannot queue yet (Claude,
    /// before its first turn starts).
    SessionTakes,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Prompt {
    text: String,
    stage: Stage,
}

/// Where a prompt stands until an agent has read it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum Stage {
    /// No agent has it.
    Waits(Until),
    /// A Session was handed it.
    Handed { to: Handed, at: At },
    /// It waited behind what a Session that is gone was handed, and no agent
    /// has it. It goes back once none of that is left (`give_back_behind`).
    Behind,
    /// Its provider has it queued, and not from Ferrite: the log holds
    /// nothing of it.
    Foreign { native: String },
    /// It is for the Composer, ahead of its draft when `prepend`, and here
    /// until a window takes it. `notice` is what the operator is told then:
    /// why it was not sent, or that its agent may have it. `from` is who may
    /// have it queued all the same.
    Back { prepend: bool, notice: Option<String>, from: Option<Handed> },
    /// It is the operator's, in a Composer or dropped, and `from` may have
    /// it queued all the same: it is dropped there once that says so.
    LetGo { from: Handed },
}

/// Where a prompt a Session was handed stands with its provider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum At {
    /// Not acknowledged.
    Sending {
        #[serde(with = "ferrite_core::clock::carried")]
        since: Instant,
    },
    /// Queued under the provider's own id, or steering a turn.
    Queued { native: String },
    /// In the provider's queue no more, and not said to be read.
    Unlisted {
        #[serde(with = "ferrite_core::clock::carried")]
        since: Instant,
    },
    /// Its Session is gone. It was read or it was not.
    Gone,
}

impl Stage {
    fn native(&self) -> Option<&str> {
        match self {
            Stage::Handed { at: At::Queued { native }, .. } | Stage::Foreign { native } => Some(native),
            _ => None,
        }
    }

    fn steers(&self) -> bool {
        self.native().is_some_and(crate::providers::is_steer_id)
    }

    /// Whom its Session was, if that is gone.
    fn gone(&self) -> Option<&Handed> {
        match self {
            Stage::Handed { to, at: At::Gone } => Some(to),
            _ => None,
        }
    }

    /// Whether no agent was handed it, or it is back from the one that was.
    fn here(&self) -> bool {
        matches!(self, Stage::Waits(_) | Stage::Behind | Stage::Back { .. })
    }

    /// Where it stands in what goes out last: the higher, the sooner.
    fn turn(&self) -> Option<u8> {
        match self {
            Stage::Waits(Until::TurnEnds) => Some(0),
            Stage::Waits(Until::SessionTakes) => Some(1),
            Stage::Handed { at: At::Sending { .. } | At::Unlisted { .. }, .. } => Some(2),
            Stage::Handed { at: At::Queued { .. }, .. } | Stage::Foreign { .. } => Some(3),
            Stage::Handed { at: At::Gone, .. } | Stage::Behind => Some(4),
            Stage::Back { .. } | Stage::LetGo { .. } => None,
        }
    }

    fn back(prepend: bool) -> Self {
        Stage::Back { prepend, notice: None, from: None }
    }

    /// Back from `to`, which may have it, and nobody can say for `why`.
    fn doubted(to: Handed, prepend: bool, why: &str) -> Self {
        let notice = Some(format!("a prompt is back in the Composer, and the agent may already have it: {why}"));
        Stage::Back { prepend, notice, from: Some(to).filter(keeps_its_queue) }
    }
}

/// A native id its provider is to drop for good, and the prompt it was.
#[derive(Clone, Serialize, Deserialize)]
struct Dropping {
    id: String,
    asked: bool,
}

/// The prompts of a Thread. A restart carries it whole (`handoff`): what the
/// provider holds goes on holding there.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Queue {
    /// Written as a list: it is their order, and a JSON object has none.
    #[serde(with = "indexmap::map::serde_seq")]
    prompts: IndexMap<String, Prompt>,
    /// The ids an agent has read, or whose text another prompt carries:
    /// nothing a provider says of one inserts it again.
    history: IndexSet<String>,
    cancel: Option<Cancelling>,
    /// By native id, what Ferrite let go of itself. What comes of that is
    /// not the operator's news.
    dropping: IndexMap<String, Dropping>,
    /// A restart carries what of it the log has (`held_in_the_log`).
    #[serde(skip)]
    lines: lines::Lines,
}

/// What a provider's word of its queue came to.
#[derive(Default)]
pub(super) struct Change {
    /// The prompt its agent has read.
    pub read: Option<Held>,
    pub historical: bool,
    pub notice: Option<String>,
}

impl Queue {
    /// The queue of a Thread read from a log that holds `held`, with no
    /// Session: `settle_gone` is to say which were read. `sent` are the ids
    /// of its history's prompts.
    pub fn read(held: Vec<HeldPrompt>, sent: Vec<String>) -> Self {
        let mut queue = Self::default();
        for HeldPrompt { id, text, went } in held {
            let stage = match &went {
                Went::Nowhere => Stage::Behind,
                Went::To(to) => Stage::Handed { to: to.clone(), at: At::Gone },
                Went::BackFrom(from) => Stage::LetGo { from: from.clone() },
            };
            queue.lines.are(&id, went);
            queue.prompts.insert(id, Prompt { text, stage });
        }
        sent.into_iter().for_each(|id| queue.over(id));
        queue.disconnect();
        queue
    }

    fn insert(&mut self, held: Held, stage: Stage) {
        self.prompts.insert(held.id, Prompt { text: held.text, stage });
    }

    /// Prompt `id` is an agent's, or another prompt's: it stands nowhere.
    fn over(&mut self, id: String) {
        self.prompts.shift_remove(&id);
        self.history.insert(id);
        if self.history.len() > HISTORY {
            self.history.shift_remove_index(0);
        }
    }

    fn ids(&self, which: impl Fn(&Stage) -> bool) -> Vec<String> {
        self.prompts.iter().filter(|(_, prompt)| which(&prompt.stage)).map(|(id, _)| id.clone()).collect()
    }

    fn any(&self, which: impl Fn(&Stage) -> bool) -> bool {
        self.prompts.values().any(|prompt| which(&prompt.stage))
    }

    fn becomes(&mut self, id: &str, stage: Stage) {
        if let Some(prompt) = self.prompts.get_mut(id) {
            prompt.stage = stage;
        }
    }

    /// Prompt `id` goes back to the Composer, after those that did already.
    fn give(&mut self, id: &str, stage: Stage) {
        if let Some(prompt) = self.prompts.shift_remove(id) {
            self.prompts.insert(id.into(), Prompt { stage, ..prompt });
        }
    }

    /// The text goes out next, under an id of its own.
    fn goes_next(&mut self, text: String) {
        let stage = Stage::Waits(Until::SessionTakes);
        self.prompts.shift_insert(0, mint_prompt_id(), Prompt { text, stage });
    }

    /// Whether any prompt waits: for the running turn's end, or at the
    /// provider.
    pub fn pending(&self) -> bool {
        self.waits_for_turn() || self.at_provider()
    }

    /// Whether the provider holds a prompt, or is still taking one.
    pub fn at_provider(&self) -> bool {
        self.any(|stage| stage.native().is_some() || matches!(stage, Stage::Handed { at: At::Sending { .. }, .. }))
    }

    /// How many prompts wait in the provider's own queue.
    pub fn at_provider_len(&self) -> usize {
        self.ids(|stage| stage.native().is_some()).len()
    }

    /// Whether a prompt waits for the running turn to end.
    pub fn waits_for_turn(&self) -> bool {
        self.any(|stage| *stage == Stage::Waits(Until::TurnEnds))
    }

    /// Whether prompt `id` is one that does.
    pub fn is_for_the_turns_end(&self, id: &str) -> bool {
        self.prompts.get(id).is_some_and(|prompt| prompt.stage == Stage::Waits(Until::TurnEnds))
    }

    /// Whether a prompt waits for the Session to take it.
    pub fn waits_for_session(&self) -> bool {
        self.any(|stage| *stage == Stage::Waits(Until::SessionTakes))
    }

    /// The next prompt the Session is to take.
    pub fn next_to_go(&self) -> Option<Held> {
        let next = self.prompts.iter().find(|(_, prompt)| prompt.stage == Stage::Waits(Until::SessionTakes));
        next.map(|(id, prompt)| Held { id: id.clone(), text: prompt.text.clone() })
    }

    /// Nothing runs: the oldest prompt that waited for that goes to the
    /// Session next.
    pub fn turn_over(&mut self) {
        if let Some(id) = self.ids(|stage| *stage == Stage::Waits(Until::TurnEnds)).first() {
            self.give(id, Stage::Waits(Until::SessionTakes));
        }
    }

    /// Codex's turn ended. `interrupted`, it read no steer it had not said it
    /// did, and starts nothing by itself: the operator's "stop, and do what I
    /// queued now" sends all of it as one prompt. Otherwise its own queue goes
    /// on, and a steer it did not say it read goes out again.
    pub fn turn_ended(&mut self, interrupted: bool) {
        if !interrupted {
            for id in self.ids(Stage::steers) {
                self.becomes(&id, Stage::Waits(Until::SessionTakes));
            }
            return;
        }
        self.cancel = None;
        let pile = self.ids(|stage| stage.native().is_some());
        let mut texts = Vec::new();
        for id in pile {
            let Prompt { text, stage } = self.prompts.shift_remove(&id).expect("it was listed");
            self.drop_there(&id, &stage);
            self.over(id);
            texts.push(text);
        }
        if !texts.is_empty() {
            self.goes_next(texts.join("\n\n"));
        }
    }

    /// The prompt at `stage` is queued at its provider for nothing now.
    fn drop_there(&mut self, id: &str, stage: &Stage) {
        if let Some(native) = stage.native().filter(|_| !stage.steers()) {
            self.dropping.entry(native.into()).or_insert(Dropping { id: id.into(), asked: false });
        }
    }

    /// The native ids its provider is still to be told to drop. A steer has
    /// none: it is its turn's.
    pub fn take_drops(&mut self) -> Vec<String> {
        let unasked = self.dropping.iter_mut().filter(|(_, dropping)| !dropping.asked);
        unasked
            .map(|(native, dropping)| {
                dropping.asked = true;
                native.clone()
            })
            .collect()
    }

    /// Every prompt that waits for the Session goes back to the Composer.
    pub fn give_back_waiting(&mut self) {
        for id in self.ids(|stage| *stage == Stage::Waits(Until::SessionTakes)) {
            self.give(&id, Stage::back(false));
        }
    }

    /// Every prompt still queued goes back to the Composer, in the order they
    /// were to go, and the provider is owed a word to drop each
    /// (`take_drops`).
    pub fn give_back_queued(&mut self) {
        self.cancel = None;
        let taking = self.ids(|stage| matches!(stage, Stage::Handed { at: At::Sending { .. }, .. }));
        for id in self.ids(|stage| stage.native().is_some()) {
            let stage = self.prompts[&id].stage.clone();
            self.drop_there(&id, &stage);
            let from = match &stage {
                Stage::Handed { to, .. } if !stage.steers() => Some(to.clone()).filter(keeps_its_queue),
                _ => None,
            };
            self.give(&id, Stage::Back { prepend: false, notice: None, from });
        }
        for id in taking {
            self.no_answer(&id);
        }
        self.give_back_waiting();
        for id in self.ids(|stage| *stage == Stage::Waits(Until::TurnEnds)) {
            self.give(&id, Stage::back(false));
        }
    }

    /// Prompt `id`, which its provider said nothing of, goes back.
    fn no_answer(&mut self, id: &str) {
        let Some(Stage::Handed { to, .. }) = self.prompts.get(id).map(|prompt| prompt.stage.clone()) else {
            return;
        };
        let why = format!("{} did not say whether it took it", to.provider.cli_name());
        self.give(id, Stage::doubted(to, false, &why));
    }

    /// Give back what its provider was handed and has said nothing of in
    /// time. Whether any was. A provider at work (`turn_runs`) may answer
    /// once that is over, so the time counts from there.
    pub fn give_up_unanswered(&mut self, turn_runs: bool) -> bool {
        if turn_runs {
            for prompt in self.prompts.values_mut() {
                if let Stage::Handed { at: At::Sending { since } | At::Unlisted { since }, .. } = &mut prompt.stage {
                    *since = ferrite_core::clock::instant();
                }
            }
            return false;
        }
        let silent = self.ids(|stage| {
            matches!(stage, Stage::Handed { at: At::Sending { since } | At::Unlisted { since }, .. } if overdue(*since))
        });
        silent.iter().for_each(|id| self.no_answer(id));
        !silent.is_empty()
    }

    /// Give `text`, which no agent was handed, to the Composer.
    pub fn give_back(&mut self, text: String) {
        self.give_back_held(Held { id: mint_prompt_id(), text }, false);
    }

    /// Give `held` back to the Composer, ahead of its draft when `prepend`.
    pub fn give_back_held(&mut self, held: Held, prepend: bool) {
        self.insert(held, Stage::back(prepend));
    }

    /// The prompts for the Composer, the first to go first, each ahead of its
    /// draft or not.
    pub fn recovered(&self) -> impl Iterator<Item = (&str, bool)> {
        self.prompts.values().filter_map(|prompt| match prompt.stage {
            Stage::Back { prepend, .. } => Some((prompt.text.as_str(), prepend)),
            _ => None,
        })
    }

    /// The Composer takes the first prompt given back: it is the window's.
    /// Its text, whether it goes ahead of the draft, and what the operator is
    /// told.
    pub fn take_recovered(&mut self) -> Option<(String, bool, Option<String>)> {
        let id = self.ids(|stage| matches!(stage, Stage::Back { .. })).into_iter().next()?;
        let Prompt { text, stage: Stage::Back { prepend, notice, from } } = self.prompts[&id].clone() else {
            return None;
        };
        self.let_go(&id, from);
        Some((text, prepend, notice))
    }

    /// Prompt `id` is the operator's again, whatever `from` still has of it.
    fn let_go(&mut self, id: &str, from: Option<Handed>) {
        match from.filter(keeps_its_queue) {
            Some(from) => self.becomes(id, Stage::LetGo { from }),
            None => drop(self.prompts.shift_remove(id)),
        }
    }

    /// Take back the prompt `target` names from those that wait here for the
    /// turn's end or the Session, else the latest.
    pub fn take_waiting(&mut self, target: Option<&str>) -> Option<Held> {
        let id = match target {
            Some(target) => target.to_string(),
            None => self.listed().first().map(|(id, _)| id.to_string())?,
        };
        let waits = matches!(self.prompts.get(&id)?.stage, Stage::Waits(_));
        waits.then(|| self.prompts.shift_remove(&id).map(|prompt| Held { id, text: prompt.text }))?
    }

    /// Prompt `held`, which waited, goes out next.
    pub fn goes_first(&mut self, held: Held) {
        let stage = Stage::Waits(Until::SessionTakes);
        self.prompts.shift_insert(0, held.id, Prompt { text: held.text, stage });
    }

    /// The prompt `target` names among those whose Session is gone, else the
    /// latest of them, where no provider has one.
    pub fn gone(&self, target: Option<&str>) -> Option<String> {
        let gone = |stage: &Stage| stage.gone().is_some() || *stage == Stage::Behind;
        match target {
            Some(target) => self.prompts.get(target).filter(|prompt| gone(&prompt.stage)).map(|_| target.into()),
            None if self.at_provider() => None,
            None => self.ids(gone).pop(),
        }
    }

    /// Take back prompt `id`, whose Session is gone: it goes to the Composer,
    /// ahead of its draft when `prepend`, or, that being `None`, nowhere.
    pub fn take_gone(&mut self, id: &str, prepend: Option<bool>) {
        let to = self.prompts.get(id).and_then(|prompt| prompt.stage.gone()).cloned();
        match (prepend, to) {
            (Some(prepend), Some(to)) => {
                let why = format!("{} has not said what it read", to.provider.cli_name());
                self.give(id, Stage::doubted(to, prepend, &why));
            }
            (Some(prepend), None) => self.give(id, Stage::back(prepend)),
            (None, to) => self.let_go(id, to),
        }
        self.give_back_behind();
    }

    /// What waited behind what a Session that is gone was handed goes back
    /// to the Composer, once none of that is left to settle.
    fn give_back_behind(&mut self) {
        if !self.unsettled() {
            for id in self.ids(|stage| *stage == Stage::Behind) {
                self.give(&id, Stage::back(false));
            }
        }
    }

    /// Whether prompt `id` waits here, or goes back to the Composer.
    pub fn holds(&self, id: &str) -> bool {
        self.prompts.get(id).is_some_and(|prompt| prompt.stage.here())
    }

    /// Whether a prompt went to the provider under client id `id`: queued,
    /// on its way into the queue, or picked up or sent as a turn.
    pub fn took(&self, id: &str) -> bool {
        self.history.contains(id)
            || self.prompts.get(id).is_some_and(|prompt| {
                matches!(prompt.stage, Stage::Handed { .. } | Stage::Foreign { .. })
            })
    }

    /// Prompt `id` is about to go into the queue of `to`, behind what that
    /// has already.
    pub fn prepare(&mut self, id: &str, to: Handed) {
        let has = |stage: &Stage| matches!(stage, Stage::Handed { .. } | Stage::Foreign { .. });
        let last = self.prompts.values().rposition(|prompt| has(&prompt.stage));
        if let Some((from, last)) = self.prompts.get_index_of(id).zip(last).filter(|(from, last)| from < last) {
            self.prompts.move_index(from, last);
        }
        self.becomes(id, Stage::Handed { to, at: At::Sending { since: ferrite_core::clock::instant() } });
    }

    /// Its provider cannot queue yet, and has nothing of prompt `id`.
    pub fn refused(&mut self, id: &str) {
        self.becomes(id, Stage::Waits(Until::SessionTakes));
    }

    /// Every prompt not yet picked up, the last to go first: what waits for
    /// the turn's end, what Ferrite holds for the Session, what the
    /// provider is taking, what it has queued, then what a Session that is
    /// gone had.
    fn listed(&self) -> Vec<(&str, &Prompt)> {
        let all = self.prompts.iter().rev().filter(|(_, prompt)| prompt.stage.turn().is_some());
        let mut listed: Vec<(&str, &Prompt)> = all.map(|(id, prompt)| (id.as_str(), prompt)).collect();
        listed.sort_by_key(|(_, prompt)| prompt.stage.turn());
        listed
    }

    /// The same, as the window shows it. `folds`: its provider's queue joins
    /// the running turn (`Session::queue_folds`).
    pub fn listing(&self, folds: bool) -> Vec<QueueItem> {
        let delivery = |stage: &Stage| match stage {
            Stage::Waits(Until::SessionTakes) => Delivery::Holding,
            Stage::Handed { at: At::Sending { .. } | At::Unlisted { .. }, .. } => Delivery::Sending,
            _ if stage.steers() => Delivery::Steering,
            _ if folds && stage.native().is_some() => Delivery::Folding,
            _ => Delivery::Queued,
        };
        let listed = self.listed().into_iter();
        listed
            .map(|(id, prompt)| QueueItem { id: id.into(), text: prompt.text.clone(), delivery: delivery(&prompt.stage) })
            .collect()
    }

    /// The text of every prompt held back, the last to go first: all but
    /// those on their way into the provider's queue.
    pub fn held_back(&self) -> impl Iterator<Item = &str> {
        let sending = |stage: &Stage| matches!(stage, Stage::Handed { at: At::Sending { .. } | At::Unlisted { .. }, .. });
        self.listed().into_iter().filter(move |(_, prompt)| !sending(&prompt.stage)).map(|(_, prompt)| prompt.text.as_str())
    }

    /// Ask to take back the prompt `target` names in the provider's queue,
    /// else the latest there, to become what `then` says once the provider
    /// confirms. Answers the provider's id to cancel it by.
    pub fn cancellation(&mut self, target: Option<&str>, then: Then) -> Option<String> {
        if self.cancel.is_some() {
            return None;
        }
        let queued = self.ids(|stage| stage.native().is_some());
        let id = queued.into_iter().rfind(|id| target.is_none_or(|target| target == id))?;
        let native = self.prompts[&id].stage.native()?.to_string();
        self.cancel = Some(Cancelling { native: native.clone(), id, then });
        Some(native)
    }

    pub fn cancel_failed(&mut self) {
        self.cancel = None;
    }

    /// An agent has the prompt `id`: as a turn of its own, already drawn, so
    /// the provider's start notice for it (Codex keeps the id on its
    /// `userMessage`) is that same prompt. Its log line follows, which ends
    /// its holding.
    pub fn sent(&mut self, id: &str) {
        self.over(id.into());
        self.lines.closed(id);
    }

    /// The Session went. What it was handed, and what waited behind that for
    /// its turn to end, stands in the queue until `settle_gone`.
    pub fn disconnect(&mut self) {
        self.cancel = None;
        self.dropping.clear();
        self.prompts.retain(|_, prompt| !matches!(prompt.stage, Stage::Foreign { .. }));
        for prompt in self.prompts.values_mut() {
            match &mut prompt.stage {
                Stage::Handed { at, .. } => *at = At::Gone,
                stage @ Stage::Waits(Until::TurnEnds) => *stage = Stage::Behind,
                _ => {}
            }
        }
    }

    /// Whether any prompt was handed to a Session that is gone.
    pub fn unsettled(&self) -> bool {
        self.any(|stage| stage.gone().is_some())
    }

    /// The prompts a Session that is gone was handed whose end the next one,
    /// on `next`, does not say, and to whom each was. What only that Session
    /// could still have queued is let go of for good.
    pub fn to_ask(&mut self, next: &Handed) -> Vec<(String, Handed)> {
        self.prompts.retain(|_, prompt| match &mut prompt.stage {
            Stage::LetGo { from } => says_next(next, from),
            Stage::Back { from, .. } => {
                from.take_if(|from| !says_next(next, from));
                true
            }
            _ => true,
        });
        let gone = self.prompts.iter().filter_map(|(id, prompt)| Some((id.clone(), prompt.stage.gone()?.clone())));
        gone.filter(|(_, to)| !says_next(next, to)).collect()
    }

    /// Whether the next Session, on `next`, says what became of any prompt.
    pub fn next_session_says(&self, next: &Handed) -> bool {
        self.any(|stage| stage.gone().is_some_and(|to| says_next(next, to)))
    }

    /// Settle the prompts whose Session is gone by what is known of each,
    /// answering the ones its agent read before Ferrite heard so. What was
    /// not read goes back to the Composer, and once none is left to settle so
    /// does what waited behind them, each in the order it was sent.
    pub fn settle_gone(&mut self, mut readings: HashMap<String, Reading>) -> Vec<Held> {
        let mut unheard = Vec::new();
        let settles_all = self.ids(|stage| stage.gone().is_some()).iter().all(|id| readings.contains_key(id));
        for id in self.ids(|stage| stage.gone().is_some() || settles_all && *stage == Stage::Behind) {
            let Some(to) = self.prompts[&id].stage.gone().cloned() else {
                self.give(&id, Stage::back(false));
                continue;
            };
            match readings.remove(&id) {
                None => {}
                Some(Reading::Read) => {
                    unheard.push(Held { id: id.clone(), text: self.prompts[&id].text.clone() });
                    self.sent(&id);
                }
                Some(Reading::NotRead) => self.give(&id, Stage::back(false)),
                Some(Reading::Unknown(why)) => self.give(&id, Stage::doubted(to, false, &why)),
            }
        }
        unheard
    }

    /// Settle those the next Session, on `next`, was to speak for: there is
    /// none, for `why`.
    pub fn settle_unasked(&mut self, next: &Handed, why: &str) {
        self.settle_each(|to| says_next(next, to).then(|| Reading::Unknown(why.into())));
    }

    fn settle_each(&mut self, reads: impl Fn(&Handed) -> Option<Reading>) {
        let gone = self.prompts.iter().filter_map(|(id, prompt)| Some((id.clone(), reads(prompt.stage.gone()?)?)));
        let readings = gone.collect();
        self.settle_gone(readings);
    }

    /// Take in what `by`, its provider's Session, says of its queue.
    pub fn observe(&mut self, event: QueueEvent, by: &Handed) -> Change {
        let mut change = Change::default();
        match event {
            QueueEvent::Snapshot(items) => self.listed_by(items, by),
            // Codex's alone, which has no queue but that conversation's.
            QueueEvent::Unlisted { error } => {
                self.settle_each(|to| (to.provider == by.provider).then(|| Reading::Unknown(error.clone())));
            }
            QueueEvent::Accepted(item) => self.accepted(item, by),
            QueueEvent::Started { client_id, text, historical } => {
                let ours = self.prompts.get(&client_id).filter(|prompt| !matches!(prompt.stage, Stage::Foreign { .. }));
                if self.history.contains(&client_id) || historical && ours.is_none() {
                    return change;
                }
                let text = self.prompts.get(&client_id).map(|prompt| prompt.text.clone()).or(text);
                self.sent(&client_id);
                change.historical = historical;
                change.read = text.map(|text| Held { id: client_id, text });
            }
            QueueEvent::Missed { client_id } => {
                if let Some(Stage::Handed { .. }) = self.prompts.get(&client_id).map(|prompt| &prompt.stage) {
                    self.becomes(&client_id, Stage::Waits(Until::SessionTakes));
                }
            }
            QueueEvent::Removed { id: native } => {
                // It can precede the response to what Ferrite asked, and says
                // the same: the prompt becomes what was asked here, so its
                // log goes from one to the other in one step.
                self.dropping.shift_remove(&native);
                if let Some(id) = self.ids(|stage| stage.native() == Some(native.as_str())).pop() {
                    let asked = self.cancel.take_if(|cancel| cancel.native == native);
                    self.taken_back(&id, asked.map_or(Then::Restore { prepend: false }, |asked| asked.then));
                }
            }
            QueueEvent::Cancelled { id: native, cancelled, error } => {
                if let Some(dropped) = self.dropping.get(&native) {
                    // It stays in the provider's queue, which runs it: it is
                    // shown there again.
                    let kept = error.is_some() && !self.history.contains(&dropped.id);
                    if kept && matches!(self.prompts.get(&dropped.id), Some(Prompt { stage: Stage::LetGo { .. }, .. })) {
                        let id = dropped.id.clone();
                        self.becomes(&id, Stage::Foreign { native: native.clone() });
                    }
                    if error.is_none() || kept {
                        self.dropping.shift_remove(&native);
                    }
                } else if let Some(asked) = self.cancel.take_if(|asked| asked.native == native) {
                    if cancelled {
                        self.taken_back(&asked.id, asked.then);
                    }
                    change.notice = error.or_else(|| (!cancelled).then(|| "Queued prompt already started or could not be cancelled; it was not restored.".into()));
                }
            }
            QueueEvent::Failed { client_id, error } => {
                if let Some(Prompt { stage: Stage::Handed { to, .. }, .. }) = self.prompts.get(&client_id).cloned() {
                    let from = Some(to).filter(keeps_its_queue);
                    self.give(&client_id, Stage::Back { prepend: false, notice: None, from });
                }
                change.notice = Some(format!("native queue failed: {error}"));
            }
        }
        change
    }

    /// `by` took `item` into its queue, or into the turn it runs.
    fn accepted(&mut self, item: QueuedPrompt, by: &Handed) {
        let id = stable_id(&item).to_string();
        let queued = Stage::Handed { to: by.clone(), at: At::Queued { native: item.id.clone() } };
        if self.history.contains(&id) {
            return;
        }
        match self.prompts.get_mut(&id) {
            Some(Prompt { stage: Stage::Back { .. } | Stage::LetGo { .. }, .. }) => self.drop_there(&id, &queued),
            Some(Prompt { stage: Stage::Handed { at, .. }, .. }) => *at = At::Queued { native: item.id },
            Some(prompt) if !matches!(prompt.stage, Stage::Foreign { .. }) => prompt.stage = queued,
            _ => self.insert(Held { id, text: item.text }, Stage::Foreign { native: item.id }),
        }
    }

    /// `items` are what `by` has queued, in that order. It lists no steer,
    /// which its turn has, and says nothing of what another was handed.
    fn listed_by(&mut self, items: Vec<QueuedPrompt>, by: &Handed) {
        let mut order: HashMap<String, usize> = HashMap::new();
        let mut natives = HashSet::new();
        for (at, item) in items.into_iter().enumerate() {
            let id = stable_id(&item).to_string();
            let queued = Stage::Handed { to: by.clone(), at: At::Queued { native: item.id.clone() } };
            natives.insert(item.id.clone());
            order.insert(id.clone(), at);
            let let_go = matches!(self.prompts.get(&id), Some(Prompt { stage: Stage::LetGo { .. }, .. }));
            if self.dropping.contains_key(&item.id) {
                continue;
            }
            if let_go || self.history.contains(&id) {
                self.drop_there(&id, &queued);
                continue;
            }
            match self.prompts.get(&id) {
                None => self.insert(Held { id, text: item.text }, Stage::Foreign { native: item.id }),
                Some(Prompt { stage: Stage::Foreign { .. }, .. }) => self.becomes(&id, Stage::Foreign { native: item.id }),
                Some(_) => self.becomes(&id, queued),
            }
        }
        self.dropping.retain(|native, _| natives.contains(native));
        self.prompts.retain(|id, prompt| {
            if order.contains_key(id) || prompt.stage.steers() {
                return true;
            }
            match &mut prompt.stage {
                Stage::Foreign { .. } => return false,
                Stage::LetGo { from } => return !names(from, by),
                Stage::Back { from, .. } => drop(from.take_if(|from| names(from, by))),
                Stage::Handed { at: at @ At::Queued { .. }, .. } => {
                    *at = At::Unlisted { since: ferrite_core::clock::instant() };
                }
                _ => {}
            }
            true
        });
        // What runs first stands first.
        self.prompts.sort_by_cached_key(|id, prompt| match &prompt.stage {
            stage if stage.steers() => (0, 0),
            stage if stage.native().is_some() => (1, order.get(id).copied().unwrap_or_default()),
            Stage::Handed { .. } => (2, 0),
            _ => (3, 0),
        });
        self.settle_each(|to| {
            let elsewhere = || Reading::Unknown(LEFT_ITS_QUEUE.into());
            (to.provider == by.provider).then(|| if names(to, by) { Reading::NotRead } else { elsewhere() })
        });
    }

    /// The provider let prompt `id` go: it becomes what `then` says, under
    /// the id the log holds it by.
    fn taken_back(&mut self, id: &str, then: Then) {
        match then {
            Then::Drop => drop(self.prompts.shift_remove(id)),
            Then::Restore { prepend } => self.give(id, Stage::back(prepend)),
            Then::Resend => {
                if let Some(prompt) = self.prompts.shift_remove(id) {
                    self.goes_next(prompt.text);
                }
            }
        }
    }
}

/// Whether whom a prompt was handed to keeps what waits, with the
/// conversation, and runs it in a Session to come.
fn keeps_its_queue(to: &Handed) -> bool {
    to.provider == Provider::Codex
}

/// Whether the next Session, on `next`, says what became of a prompt `to` was
/// handed.
fn says_next(next: &Handed, to: &Handed) -> bool {
    keeps_its_queue(next) && next.session.is_some() && names(to, next)
}

/// Whether what the log says of a prompt names whom it goes to, `to`. A
/// conversation it could not name is any of that provider's.
fn names(said: &Handed, to: &Handed) -> bool {
    said.provider == to.provider && (said.session.is_none() || said.session == to.session)
}

/// Whether who was asked at `since` should have answered by now (`WITHIN`).
pub(super) fn overdue(since: Instant) -> bool {
    ferrite_core::clock::instant().duration_since(since) >= WITHIN
}

/// A provider-queued prompt's stable id: the client id it was handed over
/// under, or the provider's own for one Ferrite never handed over.
fn stable_id(item: &QueuedPrompt) -> &str {
    if item.client_id.is_empty() {
        &item.id
    } else {
        &item.client_id
    }
}
