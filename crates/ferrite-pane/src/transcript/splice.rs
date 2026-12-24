//! What changes in the list when its rows do.

use std::{collections::HashMap, hash::Hash, ops::Range, rc::Rc};

use super::rows::TranscriptRow;

/// One structural replacement in a [`gpui::ListState`].
///
/// Apply splices in their stored order. Each `old_range` is relative to the
/// list after preceding splices have run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RowSplice {
    pub(crate) old_range: Range<usize>,
    pub(crate) new_count: usize,
}

/// A list reconciliation plan for one new [`TranscriptRows`] snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RowDelta {
    pub(crate) splices: Vec<RowSplice>,
    /// Final row indices whose existing content changed and need measuring.
    pub(crate) remeasure: Vec<usize>,
}

impl RowDelta {
    pub(super) fn between(previous: &[Rc<TranscriptRow>], next: &[Rc<TranscriptRow>]) -> Self {
        // Whole stretches of rows are the same rows: only what lies between
        // those at either end is compared by name.
        let same = |(left, right): &(&Rc<TranscriptRow>, &Rc<TranscriptRow>)| Rc::ptr_eq(left, right);
        let start = previous.iter().zip(next).take_while(same).count();
        let (previous, next) = (&previous[start..], &next[start..]);
        let end = previous.iter().rev().zip(next.iter().rev()).take_while(same).count();
        let (previous, next) = (&previous[..previous.len() - end], &next[..next.len() - end]);

        let ids = |rows: &[Rc<TranscriptRow>]| rows.iter().map(|row| row.id.clone()).collect::<Vec<_>>();
        let mut splices = splices(&ids(previous), &ids(next));
        for splice in &mut splices {
            splice.old_range = start + splice.old_range.start..start + splice.old_range.end;
        }

        let previous_by_id: HashMap<_, _> = previous.iter().map(|row| (&row.id, row)).collect();
        let remeasure = next
            .iter()
            .enumerate()
            .filter(|(_, row)| {
                previous_by_id
                    .get(&row.id)
                    .is_some_and(|old| !Rc::ptr_eq(old, row) && old != row)
            })
            .map(|(index, _)| start + index)
            .collect();

        Self { splices, remeasure }
    }
}

fn common_prefix<T: Eq>(left: &[T], right: &[T]) -> usize {
    left.iter()
        .zip(right)
        .take_while(|(left, right)| left == right)
        .count()
}

fn common_suffix_after_prefix<T: Eq>(left: &[T], right: &[T], prefix: usize) -> usize {
    left[prefix..]
        .iter()
        .rev()
        .zip(right[prefix..].iter().rev())
        .take_while(|(left, right)| left == right)
        .count()
}

/// The splices that turn `previous` into `next`. Past their common start
/// (any rows before the first change), they align on the first previous
/// row `next` still holds: the head before it on either side is one splice
/// — history evicted from the far end, rows prepended, or a group renamed
/// for a new oldest call — and the rest a common prefix, one splice and a
/// common suffix. So the rows between keep their place in the list,
/// whatever changes at both ends in one update.
fn splices<T: Eq + Hash>(previous: &[T], next: &[T]) -> Vec<RowSplice> {
    let start = common_prefix(previous, next);
    let (previous, next) = (&previous[start..], &next[start..]);
    let at_in_next: HashMap<&T, usize> = next.iter().enumerate().map(|(at, id)| (id, at)).collect();
    // With no previous row left, the whole remainder is the head.
    let (kept, at) = previous
        .iter()
        .enumerate()
        .find_map(|(index, id)| Some((index, *at_in_next.get(id)?)))
        .unwrap_or((previous.len(), next.len()));
    let mut splices = Vec::new();
    if kept > 0 || at > 0 {
        splices.push(RowSplice {
            old_range: start..start + kept,
            new_count: at,
        });
    }
    // After the head splice, `previous[kept]` sits at `start + at`.
    let (old, new) = (&previous[kept..], &next[at..]);
    let prefix = common_prefix(old, new);
    let suffix = common_suffix_after_prefix(old, new, prefix);
    let (old_end, new_end) = (old.len() - suffix, new.len() - suffix);
    if prefix != old_end || prefix != new_end {
        let from = start + at;
        splices.push(RowSplice {
            old_range: from + prefix..from + old_end,
            new_count: new_end - prefix,
        });
    }
    splices
}
