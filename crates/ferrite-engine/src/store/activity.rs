//! The names a Subagent was given, read back off its log.

use ferrite_core::activity::{AgentKey, Subject};
use ferrite_core::thread_log::activity::PersistedActivity;

#[derive(Default)]
pub(super) struct Aliases(std::collections::HashMap<String, String>);

impl Aliases {
    pub(super) fn new(records: &[super::Record]) -> Self {
        Self(
            records
                .iter()
                .filter_map(|record| match record {
                    super::Record::Activity {
                        observation: PersistedActivity::Alias { from, to },
                        ..
                    } => Some((from.clone(), to.clone())),
                    _ => None,
                })
                .collect(),
        )
    }

    fn resolve(&self, start: &str) -> String {
        let mut key = start;
        let mut seen = std::collections::HashSet::new();
        while seen.insert(key) {
            let Some(next) = self.0.get(key) else {
                break;
            };
            key = next;
        }
        key.to_string()
    }

    pub(super) fn subject(&self, subject: Subject) -> Subject {
        match subject {
            Subject::Main => Subject::Main,
            Subject::Subagent(key) => {
                Subject::Subagent(AgentKey::from_stored(self.resolve(key.as_str())))
            }
        }
    }
}
