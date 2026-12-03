//! A Pane's rect on the board, and the shape of the retired Groups'
//! layout tree.
//!
//! The board holds one Pane; the Review and the side panel are columns of
//! the content card beside it (`ferrite-cockpit`'s `columns.rs`), so
//! nothing splits the board. `Tree` stays only as what the retired
//! `Layout` request carries (answered `unsupported`), so a window from
//! before still parses.

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::ThreadId;

/// A rect in the caller's units (px).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Which way a split laid its children out.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Axis {
    Row,
    Column,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Node {
    Leaf(#[serde(with = "thread_id")] ThreadId),
    Split {
        axis: Axis,
        ratio: f32,
        first: Box<Node>,
        second: Box<Node>,
    },
}

/// A retired Group's arrangement. `root: None` is the empty layout.
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
pub struct Tree {
    #[serde(default)]
    pub root: Option<Node>,
}

/// A leaf is spelled as the Thread's number, as generation 1 sends it.
mod thread_id {
    use super::*;

    pub fn serialize<S: Serializer>(id: &ThreadId, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(id.get())
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<ThreadId, D::Error> {
        u64::deserialize(deserializer).map(ThreadId::new)
    }
}
