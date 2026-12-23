use std::collections::{BTreeSet, VecDeque};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// The last ids a Subject was told, oldest first. A copy shares their text:
/// each opening of a Thread copies those of every Subagent.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(from = "Vec<String>", into = "Vec<String>")]
pub(super) struct Ids {
    order: VecDeque<Arc<str>>,
    known: BTreeSet<Arc<str>>,
}

impl Ids {
    /// Know `id`, and no more than `most` of the last ones. `false` for one
    /// it knows.
    pub fn insert(&mut self, id: &str, most: usize) -> bool {
        if self.known.contains(id) {
            return false;
        }
        let id: Arc<str> = id.into();
        self.known.insert(id.clone());
        self.order.push_back(id);
        while self.order.len() > most.max(1) {
            if let Some(oldest) = self.order.pop_front() {
                self.known.remove(&oldest);
            }
        }
        true
    }

    pub fn contains(&self, id: &str) -> bool {
        self.known.contains(id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.order.iter().map(|id| &**id)
    }
}

impl From<Vec<String>> for Ids {
    fn from(ids: Vec<String>) -> Self {
        let order: VecDeque<Arc<str>> = ids.into_iter().map(Into::into).collect();
        let known = order.iter().cloned().collect();
        Self { order, known }
    }
}

impl From<Ids> for Vec<String> {
    fn from(ids: Ids) -> Self {
        ids.iter().map(str::to_owned).collect()
    }
}
