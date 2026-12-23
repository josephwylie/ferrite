use std::collections::{BTreeSet, VecDeque};

use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine as _};
use serde::{de::Error, Deserialize, Deserializer, Serialize, Serializer};

/// The last ids a Subject was told, oldest first, each by its fingerprint:
/// nobody reads them back, and each opening of a Thread carries those of
/// every Subagent it ever had.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Ids {
    order: VecDeque<Id>,
    known: BTreeSet<Id>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Id(u64);

impl From<&str> for Id {
    /// FNV-1a: a window and its Server must agree on it.
    fn from(id: &str) -> Self {
        let mixed = |hash: u64, byte| (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
        Self(id.bytes().fold(0xcbf2_9ce4_8422_2325, mixed))
    }
}

impl Ids {
    /// Know `id`, and no more than `most` of the last ones. `false` for one
    /// it knows.
    pub fn insert(&mut self, id: impl Into<Id>, most: usize) -> bool {
        let id = id.into();
        if !self.known.insert(id) {
            return false;
        }
        self.order.push_back(id);
        while self.order.len() > most.max(1) {
            if let Some(oldest) = self.order.pop_front() {
                self.known.remove(&oldest);
            }
        }
        true
    }

    pub fn contains(&self, id: &str) -> bool {
        self.known.contains(&id.into())
    }

    pub fn iter(&self) -> impl Iterator<Item = Id> + '_ {
        self.order.iter().copied()
    }
}

/// One word of text, which costs less to read than a list of as many numbers.
impl Serialize for Ids {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let bytes: Vec<u8> = self.order.iter().flat_map(|id| id.0.to_le_bytes()).collect();
        serializer.serialize_str(&STANDARD_NO_PAD.encode(bytes))
    }
}

impl<'de> Deserialize<'de> for Ids {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        let bytes = STANDARD_NO_PAD.decode(text).map_err(D::Error::custom)?;
        let (ids, []) = bytes.as_chunks() else {
            return Err(D::Error::custom("ids cut short"));
        };
        let order: VecDeque<Id> = ids.iter().map(|id| Id(u64::from_le_bytes(*id))).collect();
        let known = order.iter().copied().collect();
        Ok(Self { order, known })
    }
}
