//! What of a log says how its Thread goes on with its provider: which
//! conversation the next Session resumes, where in it, what of a provider
//! switch the next prompt still owes, and the prompts no agent is known to
//! have read.

use ferrite_core::provider::Provider;
use ferrite_core::thread_log::activity::{Execution as PersistedExecution, PersistedActivity};
use ferrite_core::thread_log::page::Place;
use ferrite_core::thread_log::{HeldPrompts, Record};
use serde::{Deserialize, Serialize};

use super::history::Run;

/// A log followed line by line, as far as it says how its Thread goes on.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Resumption {
    /// The conversation the provider last named, since the last switch.
    session: Option<String>,
    point: Option<ResumePoint>,
    switched: Option<Switch>,
    /// Whether a prompt was ever sent: what locks the provider choice.
    pub prompted: bool,
    /// The lines of the prompts it holds, whatever a rewind or a reset takes.
    pub held: HeldPrompts<Run>,
    /// The ids an agent was sent prompts under, whatever of them is left.
    pub sent: Vec<String>,
}

/// The last provider switch of the conversation.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub(super) struct Switch {
    /// The provider the conversation before it was held with.
    pub from: Provider,
    pub at: Place,
    delivered: bool,
}

impl Resumption {
    /// `record`, at `line`, comes next.
    pub fn observe(&mut self, line: Run, record: &Record) {
        self.held.observe(record, line);
        match record {
            Record::Init { session_id, .. } => {
                self.session = Some(session_id.clone());
                // The conversation it forked is there now.
                self.point.take_if(|point| point.fork);
            }
            Record::ConversationReset { session_id } => {
                self.session = Some(session_id.clone()).filter(|session| !session.is_empty());
                self.point = None;
                self.switched = None;
            }
            Record::ResumeAt {
                session,
                at,
                fork,
                drops,
            } => {
                self.session = Some(session.clone());
                // A fork resumes at its entry or at the end; an in-place
                // point names its entry.
                self.point = (at.is_some() || *fork).then(|| ResumePoint {
                    session: session.clone(),
                    at: at.clone(),
                    fork: *fork,
                    drops: drops.clone(),
                });
            }
            Record::Handover { from, .. } => {
                self.session = None;
                self.point = None;
                self.switched = Some(Switch {
                    from: *from,
                    at: Place::at(line.at),
                    delivered: false,
                });
            }
            Record::Prompt { .. } | Record::Wake { .. } => {
                self.prompted |= matches!(record, Record::Prompt { .. });
                self.point = None;
                if let Some(switched) = &mut self.switched {
                    switched.delivered = true;
                }
            }
            Record::PromptObservation { prompt_id, .. } => self.sent.extend(prompt_id.clone()),
            _ => {}
        }
    }

    /// The conversation the next Session resumes: none while the new provider
    /// was told nothing of the one before the switch.
    pub fn session(&self) -> Option<&str> {
        let owes = self.owed().is_some();
        self.session.as_deref().filter(|_| !owes)
    }

    /// Where in it, when not at its end.
    pub fn point(&self) -> Option<&ResumePoint> {
        self.point.as_ref()
    }

    /// The switch no prompt went out since: the next one carries what was
    /// said before it.
    pub fn owed(&self) -> Option<Switch> {
        self.switched.filter(|switched| !switched.delivered)
    }
}

/// Where the next Session takes up a provider conversation
/// (`ThreadSnapshot::resume_at`): `session`, at its entry `at` when not at
/// its end (Claude's `--resume-session-at`), forked into a conversation of
/// its own when `fork` (`--fork-session`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumePoint {
    pub session: String,
    pub at: Option<String>,
    pub fork: bool,
    /// A rewind's: the prompt whose turn the cut drops, which the provider
    /// checks the cut against (`ClaudeConfig::resume_drops`, HD79).
    pub drops: Option<String>,
}

impl ResumePoint {
    pub(super) fn record(&self) -> Record {
        Record::ResumeAt {
            session: self.session.clone(),
            at: self.at.clone(),
            fork: self.fork,
            drops: self.drops.clone(),
        }
    }
}

/// The last provider switch a log records, and what the next prompt on
/// the new provider owes it.
pub struct Handover {
    /// The provider the conversation before the switch was held with.
    pub from: Provider,
    /// Every prompt before the switch with the answer text that followed
    /// it — the material of the carry digest.
    pub exchanges: Vec<(String, String)>,
    /// Whether a prompt has gone out since the switch: the carry travelled
    /// with it, and a revive must not send it again.
    pub delivered: bool,
}

/// The Main-only answer projection used for Handover. An authoritative item
/// replaces its own accumulated deltas, not the whole answer or another actor.
#[derive(Default)]
struct AnswerText {
    parts: Vec<String>,
    ids: std::collections::HashMap<String, usize>,
    settled: std::collections::HashSet<String>,
    retracted: std::collections::HashSet<String>,
}

impl AnswerText {
    fn observe(&mut self, id: Option<&str>, event: &PersistedExecution) {
        if let PersistedExecution::Retract { ids } = event {
            for id in ids {
                self.retracted.insert(id.clone());
                if let Some(index) = self.ids.get(id) {
                    self.parts[*index].clear();
                }
            }
            return;
        }
        let (text, complete) = match event {
            PersistedExecution::TextDelta { text } => (text, false),
            PersistedExecution::Text { text } | PersistedExecution::TextSnapshot { text } => {
                (text, true)
            }
            _ => return,
        };
        let Some(id) = id else {
            self.parts.push(text.clone());
            return;
        };
        if self.retracted.contains(id) {
            return;
        }
        if matches!(event, PersistedExecution::Text { .. }) && self.settled.contains(id) {
            return;
        }
        let index = *self.ids.entry(id.into()).or_insert_with(|| {
            self.parts.push(String::new());
            self.parts.len() - 1
        });
        if complete {
            self.parts[index] = text.clone();
            if matches!(event, PersistedExecution::Text { .. }) {
                self.settled.insert(id.into());
            }
        } else {
            self.parts[index].push_str(text);
        }
    }
}

/// The ids a log's prompts were sent under, in order, as a replay meets
/// them: where a rewind cuts. It cuts at the *first* prompt sent under its
/// id — an older log can hold one prompt twice under the same id (its echo
/// taken for a queued prompt starting, fixed in a779f0e3), and the
/// rewind's own count then names only the echo. A prompt it cannot find came
/// before all there is, as the Transcript has it (`truncate_from`).
#[derive(Default)]
pub(super) struct PromptIds(Vec<Option<String>>);

impl PromptIds {
    pub(super) fn prompt(&mut self) {
        self.0.push(None);
    }

    /// The prompt just recorded was sent under `id`.
    pub(super) fn observe(&mut self, id: &Option<String>) {
        if let Some(last) = self.0.last_mut().filter(|last| last.is_none()) {
            *last = id.clone();
        }
    }

    /// How many prompts stay after the rewind to `prompt`.
    pub(super) fn cut(&mut self, prompt: &str) -> usize {
        let keep = self
            .0
            .iter()
            .position(|id| id.as_deref() == Some(prompt))
            .unwrap_or(0);
        self.0.truncate(keep);
        keep
    }
}

/// A conversation followed line by line: every prompt since the last reset,
/// with the answer text that followed it (tool runs and reasoning left out).
#[derive(Default)]
pub(super) struct Exchanges {
    exchanges: Vec<(String, AnswerText)>,
    ids: PromptIds,
}

impl Exchanges {
    /// Whether `record` says any of it.
    pub fn hears(record: &Record) -> bool {
        match record {
            Record::ConversationReset { .. }
            | Record::Prompt { .. }
            | Record::Wake { .. }
            | Record::PromptObservation { .. }
            | Record::Rewind { .. }
            | Record::Text { .. } => true,
            Record::Activity { observation: PersistedActivity::MainContent { event, .. }, .. } => {
                matches!(
                    event,
                    PersistedExecution::Retract { .. }
                        | PersistedExecution::TextDelta { .. }
                        | PersistedExecution::Text { .. }
                        | PersistedExecution::TextSnapshot { .. }
                )
            }
            _ => false,
        }
    }

    pub fn observe(&mut self, record: &Record) {
        match record {
            Record::ConversationReset { .. } => *self = Self::default(),
            // A wake is said to the agent as a prompt is, and answered.
            Record::Prompt { text, .. } | Record::Wake { text, .. } => {
                self.ids.prompt();
                self.exchanges.push((text.clone(), AnswerText::default()))
            }
            Record::PromptObservation { prompt_id, .. } => self.ids.observe(prompt_id),
            Record::Rewind { prompt, .. } => self.exchanges.truncate(self.ids.cut(prompt)),
            Record::Text { text } => {
                if let Some((_, answer)) = self.exchanges.last_mut() {
                    answer.parts.push(text.clone());
                }
            }
            Record::Activity {
                observation: PersistedActivity::MainContent { id, event, .. },
                ..
            } => {
                if matches!(event, PersistedExecution::Retract { .. }) {
                    for (_, answer) in &mut self.exchanges {
                        answer.observe(id.as_deref(), event);
                    }
                } else if let Some((_, answer)) = self.exchanges.last_mut() {
                    answer.observe(id.as_deref(), event);
                }
            }
            _ => {}
        }
    }

    pub fn finish(self) -> Vec<(String, String)> {
        self.exchanges
            .into_iter()
            .map(|(prompt, answer)| (prompt, answer.parts.concat()))
            .collect()
    }
}
