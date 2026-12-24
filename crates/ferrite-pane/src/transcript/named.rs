//! The paths a transcript's calls named, by file name: what a bare `nav.rs`
//! in an answer is read as.
//!
//! An answer reads the calls of the whole history held, the nearest above it
//! first. So its links do not depend on where a page or a stretch is cut, and
//! a call far off never takes a link from a nearer one.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

use ferrite_core::transcript::{Block, Body};

use crate::file_links::file_name;
use crate::pane::tools::argument_is_path;

/// The paths the calls of one stretch named, by file name, each with the
/// index of the Block that did, in order.
#[derive(Debug, Default)]
pub(super) struct Named(HashMap<String, Vec<(usize, String)>>);

impl Named {
    pub(super) fn of<'a>(blocks: impl Iterator<Item = &'a Block>, workspace: Option<&Path>) -> Self {
        let mut named = Self::default();
        for (at, block) in blocks.enumerate() {
            let Body::Tool(tool) = &block.body else {
                continue;
            };
            let argument = argument_is_path(tool).then(|| {
                let inside = workspace.and_then(|root| super::relative_argument(tool, root));
                inside.map_or_else(|| tool.summary.clone(), |inside| inside.to_string_lossy().into_owned())
            });
            for path in argument.into_iter().chain(tool.diffs.iter().map(|diff| diff.path.clone())) {
                match named.0.get_mut(file_name(&path)) {
                    Some(paths) => paths.push((at, path)),
                    None => {
                        named.0.insert(file_name(&path).to_owned(), vec![(at, path)]);
                    }
                }
            }
        }
        named
    }

    fn paths(&self, name: &str) -> &[(usize, String)] {
        self.0.get(name).map_or(&[], Vec::as_slice)
    }
}

/// The paths named `name` in `stretches`, as the Block at `at` of stretch
/// `stretch` reads them: the nearest above it first, then those below.
pub(super) fn nearest<'a>(stretches: &'a [Rc<Named>], (stretch, at): (usize, usize), name: &str) -> Vec<&'a str> {
    let own = stretches[stretch].paths(name);
    let (above, below) = own.split_at(own.partition_point(|(named, _)| *named < at));
    let further_up = stretches[..stretch].iter().rev().flat_map(|named| named.paths(name).iter().rev());
    let further_down = stretches[stretch + 1..].iter().flat_map(|named| named.paths(name));
    let paths = above.iter().rev().chain(further_up).chain(below).chain(further_down);
    paths.map(|(_, path)| path.as_str()).collect()
}

/// The file names that `after` reads otherwise than `before`, the stretches
/// they replace. What stands in one of `after` before the index beside it came
/// with an older page, and does not count: a page that comes above changes no
/// link in the answers held.
pub(super) fn renamed(before: &[Rc<Named>], after: &[(Rc<Named>, usize)]) -> HashSet<String> {
    let names = before.iter().chain(after.iter().map(|(named, _)| named)).flat_map(|named| named.0.keys());
    let names: HashSet<&String> = names.collect();
    let otherwise = |name: &&String| {
        let was = before.iter().flat_map(|named| named.paths(name));
        let now = after.iter().flat_map(|(named, older)| named.paths(name).iter().filter(move |(at, _)| at >= older));
        !in_order(was).eq(in_order(now))
    };
    names.into_iter().filter(otherwise).cloned().collect()
}

/// Each path once for a run of calls that named it.
fn in_order<'a>(paths: impl Iterator<Item = &'a (usize, String)>) -> impl Iterator<Item = &'a str> {
    let mut last = None;
    paths.map(|(_, path)| path.as_str()).filter(move |path| last.replace(*path) != Some(*path))
}
