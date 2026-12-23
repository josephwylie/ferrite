//! A Thread's merge and close commands, as its transcript shows them.

use std::collections::{BTreeMap, HashSet};

use ferrite_core::activity::SubjectView;
use ferrite_core::transcript::{tools, Body, BlockId, ToolState};

use super::{closed_by, Closes};

/// A Thread's merge and close commands (`closed_by`). One counts as the
/// agent's own end of the PRs it names while it runs and, if it succeeded,
/// until the read at its end is done (`release`).
#[derive(Default)]
pub struct Commands {
    /// The revisions of the rows last scanned; `None` before the first scan,
    /// which takes the commands already ended as old.
    revision: Option<(u64, u64)>,
    /// The last row scanned.
    scanned: Option<BlockId>,
    /// By call.
    running: BTreeMap<String, Closes>,
    succeeded: BTreeMap<String, Closes>,
    ended: HashSet<String>,
}

impl Commands {
    pub fn closes(&self, number: u64) -> bool {
        self.running
            .values()
            .chain(self.succeeded.values())
            .any(|closes| closes.names(number))
    }

    /// The commands that ended since `main` was last scanned: the call of
    /// each that succeeded, to `release`.
    pub fn scan(&mut self, main: SubjectView) -> Vec<Option<String>> {
        let transcript = main.transcript();
        let revision = (main.revision(), transcript.revision());
        if self.revision == Some(revision) {
            return Vec::new();
        }
        let first = self.revision.replace(revision).is_none();
        let scanned = self.scanned;
        self.scanned = transcript.blocks().last().map(|row| row.id).max(scanned);
        let rows = transcript.blocks().iter().rev();
        let new = rows.take_while(|row| scanned.is_none_or(|scanned| row.id > scanned));
        let new = new.filter_map(|row| match &row.body {
            Body::Tool(tool) => Some(tool),
            _ => None,
        });
        // One that runs may be on a page not held, and its row is here all the
        // same until it has ended.
        let ran: Vec<_> = self.running.keys().cloned().collect();
        let ran = ran.iter().filter_map(|call| transcript.tool(call));
        let mut ended = Vec::new();
        for tool in ran.chain(transcript.running_tools()).chain(new) {
            if tools::policy(&tool.name).kind != tools::ToolKind::Command
                || self.ended.contains(&tool.call)
            {
                continue;
            }
            let Some(closes) = closed_by(&tool.summary) else {
                continue;
            };
            if tool.state == ToolState::Running {
                self.running.insert(tool.call.clone(), closes);
                continue;
            }
            self.running.remove(&tool.call);
            self.ended.insert(tool.call.clone());
            if first {
                continue;
            }
            ended.push((tool.state == ToolState::Ok).then(|| {
                self.succeeded.insert(tool.call.clone(), closes);
                tool.call.clone()
            }));
        }
        ended
    }

    pub fn release(&mut self, call: &str) {
        self.succeeded.remove(call);
    }
}
