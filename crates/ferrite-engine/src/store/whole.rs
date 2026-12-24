//! How a Thread goes on with its provider, worked out of all its records: what
//! the tests hold the index's answers to (`Resumption`).

use super::*;
use ferrite_core::thread_log::{HeldPrompt, HeldPrompts};

impl ThreadSnapshot {
    /// The provider-native id the next Session resumes with — the latest the
    /// provider announced, so a provider that renames its session on resume
    /// still resumes from the newest name. `None` before any Session spoke,
    /// and `None` while a handover is undelivered. An Init can arrive before
    /// the first prompt creates any provider-side conversation to resume.
    pub fn resume_target(&self) -> Option<&str> {
        if self
            .last_handover()
            .is_some_and(|handover| !handover.delivered)
        {
            return None;
        }
        self.records.iter().rev().find_map(|record| match record {
            Record::Init { session_id, .. } => Some(Some(session_id.as_str())),
            Record::ConversationReset { session_id } => Some(Some(session_id.as_str()).filter(|id| !id.is_empty())),
            Record::ResumeAt { session, .. } => Some(Some(session.as_str())),
            Record::Handover { .. } => Some(None),
            _ => None,
        })?
    }

    /// The last provider switch in this log, with the conversation before
    /// it as prompt/answer pairs (answer = the assistant text that followed
    /// the prompt, tool runs and reasoning left out). `None` for a Thread
    /// that never switched.
    pub fn last_handover(&self) -> Option<Handover> {
        let at = self
            .records
            .iter()
            .rposition(|record| matches!(record, Record::Handover { .. }))?;
        if self.records[at + 1..]
            .iter()
            .any(|record| matches!(record, Record::ConversationReset { .. }))
        {
            return None;
        }
        let Record::Handover { from, .. } = &self.records[at] else {
            unreachable!("rposition matched a handover");
        };
        Some(Handover {
            from: *from,
            exchanges: self.exchanges_before(at),
            delivered: self.records[at + 1..]
                .iter()
                .any(|record| matches!(record, Record::Prompt { .. } | Record::Wake { .. })),
        })
    }

    /// The prompts no agent is known to have read, the first held first.
    pub fn held_prompts(&self) -> Vec<HeldPrompt> {
        let mut held = HeldPrompts::default();
        for record in &self.records {
            held.observe(record, record);
        }
        held.prompts()
    }

    /// The ids its prompts were sent under.
    pub fn prompt_ids(&self) -> Vec<String> {
        let sent = self.records.iter().filter_map(|record| match record {
            Record::PromptObservation { prompt_id, .. } => prompt_id.clone(),
            _ => None,
        });
        sent.collect()
    }

    /// Whether these records have a prompt of the operator's.
    pub(super) fn prompted(&self) -> bool {
        let mut records = self.records.iter();
        records.any(|record| matches!(record, Record::Prompt { .. }))
    }

    /// Where the next Session resumes the provider's conversation when not
    /// at its end: the newest resume point not yet taken. A fork's is taken
    /// by the Init of the conversation it forked; an in-place one by the
    /// next prompt, which branches the conversation there for good.
    pub fn resume_at(&self) -> Option<ResumePoint> {
        let mut started = false;
        for record in self.records.iter().rev() {
            match record {
                // A fork resumes at its entry or at the end; an in-place
                // point names its entry.
                Record::ResumeAt {
                    session,
                    at,
                    fork,
                    drops,
                } if (at.is_some() || *fork) && !(started && *fork) => {
                    return Some(ResumePoint {
                        session: session.clone(),
                        at: at.clone(),
                        fork: *fork,
                        drops: drops.clone(),
                    })
                }
                Record::ResumeAt { .. }
                | Record::Prompt { .. }
                | Record::Wake { .. }
                | Record::ConversationReset { .. }
                | Record::Handover { .. } => return None,
                Record::Init { .. } => started = true,
                _ => {}
            }
        }
        None
    }
}
