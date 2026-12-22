//! One changed file as the diff view draws it, worked out off the UI
//! thread: the Review core's rows, its syntax colours, and its rows with
//! the whitespace-only changes left out.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::path::Path;
use std::sync::Arc;

use ferrite_core::transcript::{highlight_tokens, language_for_path, Class};
use ferrite_reviewr::diff::{collapse_context, FileDiff, Notice, Row};
use ferrite_reviewr::ferrite::{file_rows, FileSides};
use ferrite_reviewr::model::{ChangedFile, Side};

/// A line's coloured runs.
type Ink = Vec<(Range<usize>, Class)>;

pub struct DiffFile {
    pub(super) diff: FileDiff,
    /// `diff`'s rows without its whitespace-only changes.
    pub(super) without_whitespace: Vec<Row>,
    /// The colours of each line of the old side, then of the new one.
    inks: [Vec<Ink>; 2],
    /// Its longest line, in cells, and its highest line number.
    pub(super) longest: usize,
    pub(super) max_number: u32,
    pub additions: u32,
    pub deletions: u32,
    /// Its old side whole, and its new one.
    sides: [Option<Arc<str>>; 2],
    /// The change the scope read; `None` for a file opened whole.
    pub changed: Option<ChangedFile>,
    /// Its change is in git's index.
    pub staged: bool,
    /// What both its sides say, so a mark made on other content is told
    /// from one made on this.
    pub(super) revision: u64,
}

impl DiffFile {
    pub fn of(sides: FileSides, staged: bool) -> Self {
        let diff = sides.rows();
        let revision = {
            let mut hasher = DefaultHasher::new();
            sides.sides.as_ref().ok().hash(&mut hasher);
            hasher.finish()
        };
        let FileSides { file, sides } = sides;
        let (old, new) = sides.map_or((None, None), |(old, new)| (Some(old), Some(new)));
        Self {
            additions: file.additions,
            deletions: file.deletions,
            staged,
            revision,
            changed: Some(file),
            ..Self::lit(diff, old, new)
        }
    }

    /// The file at `path` opened whole, every line unchanged.
    pub fn whole(path: &str, text: String) -> Self {
        Self::lit(file_rows(path, &text), None, Some(text))
    }

    fn lit(diff: FileDiff, old: Option<String>, new: Option<String>) -> Self {
        let language = language_for_path(Path::new(&diff.path));
        let side = |text: &Option<String>| match text {
            Some(text) if diff.notice.is_none() => inks(language, text),
            _ => Vec::new(),
        };
        let mut lines = Vec::new();
        flatten(&diff.rows, &mut lines);
        let longest = lines.iter().map(|row| cells(&row.text())).max().unwrap_or(0);
        let max_number = lines.iter().filter_map(|row| row.old_no().max(row.new_no())).max().unwrap_or(0);
        Self {
            inks: [side(&old), side(&new)],
            without_whitespace: without_whitespace(lines),
            longest,
            max_number,
            sides: [old.map(Arc::from), new.map(Arc::from)],
            additions: 0,
            deletions: 0,
            changed: None,
            staged: false,
            revision: 0,
            diff,
        }
    }

    /// Its path, as git names it.
    pub fn path(&self) -> &str {
        &self.diff.path
    }

    /// What `side` of it reads, whole.
    pub(super) fn side(&self, side: Side) -> Option<&Arc<str>> {
        self.sides[usize::from(side == Side::New)].as_ref()
    }

    /// Whether `other` is the same change, drawn the same. A file opened
    /// whole is always read as new.
    pub(super) fn same(&self, other: &Self) -> bool {
        self.path() == other.path()
            && self.revision == other.revision
            && self.staged == other.staged
            && self.changed.is_some()
            && self.changed == other.changed
            && self.notice() == other.notice()
    }

    pub fn notice(&self) -> Option<Notice> {
        self.diff.notice
    }

    pub fn is_markdown(&self) -> bool {
        Path::new(&self.diff.path)
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("markdown")
            })
    }

    /// `row`'s coloured runs, on the side it is of.
    pub(super) fn ink(&self, row: &Row) -> &[(Range<usize>, Class)] {
        let (side, number) = match row {
            Row::Deletion { old_no, .. } => (0, *old_no),
            _ => (1, row.new_no().unwrap_or(0)),
        };
        (number as usize)
            .checked_sub(1)
            .and_then(|line| self.inks[side].get(line))
            .map_or(&[], Vec::as_slice)
    }
}

/// How many cells `line` is wide, a tab four.
fn cells(line: &str) -> usize {
    line.chars().map(|c| if c == '\t' { 4 } else { 1 }).sum()
}

/// Each line's coloured runs in `text`, a comment or a string that crosses
/// lines coloured on each. A line that is all plain has none.
fn inks(language: Option<&str>, text: &str) -> Vec<Ink> {
    if language.is_none() {
        return Vec::new();
    }
    let mut lines = vec![Ink::new()];
    let mut at = 0;
    for token in highlight_tokens(language, text) {
        for (part, piece) in token.text.split('\n').enumerate() {
            if part > 0 {
                lines.push(Ink::new());
                at = 0;
            }
            let run = at..at + piece.len();
            at = run.end;
            if !run.is_empty() && !matches!(token.class, Class::Plain | Class::Punct) {
                lines.last_mut().expect("a line").push((run, token.class));
            }
        }
    }
    lines
}

/// Every content row, folds opened.
fn flatten(rows: &[Row], out: &mut Vec<Row>) {
    for row in rows {
        match row {
            Row::Fold { lines } => flatten(lines, out),
            row => out.push(row.clone()),
        }
    }
}

/// The most removed-by-added line pairs one changed block is matched over.
const MATCHED_CELLS: usize = 1_000_000;

/// `rows` without the changes that are only whitespace, as `git diff -w`
/// reads two lines as the same: a changed line blank after trimming goes,
/// a removed line and an added one that differ only in whitespace become
/// one unchanged line; then folded again around the changes left.
fn without_whitespace(rows: Vec<Row>) -> Vec<Row> {
    let changed = |row: &Row| !matches!(row, Row::Context { .. });
    let mut out = Vec::with_capacity(rows.len());
    let mut rows = rows.into_iter().peekable();
    while let Some(row) = rows.next() {
        if !changed(&row) {
            out.push(row);
            continue;
        }
        let mut block = vec![row];
        while let Some(next) = rows.next_if(changed) {
            block.push(next);
        }
        out.extend(unchanged_in_block(block));
    }
    collapse_context(&out)
}

/// One run of changed rows, less its blank lines. The removed and added
/// lines are matched in order (a longest common subsequence, whitespace
/// ignored), each match shown as one unchanged line, so a swap of two lines
/// stays a change and the lines keep their file order. A block too big to
/// match cheaply keeps its changes as they are.
fn unchanged_in_block(block: Vec<Row>) -> Vec<Row> {
    let (removed, added): (Vec<Row>, Vec<Row>) = block
        .into_iter()
        .filter(|row| !row.text().trim().is_empty())
        .partition(|row| matches!(row, Row::Deletion { .. }));
    if removed.len().saturating_mul(added.len()) > MATCHED_CELLS {
        return removed.into_iter().chain(added).collect();
    }
    let bare = |row: &Row| -> String { row.text().chars().filter(|c| !c.is_whitespace()).collect() };
    let removed_keys: Vec<String> = removed.iter().map(bare).collect();
    let added_keys: Vec<String> = added.iter().map(bare).collect();
    let (rows, columns) = (removed.len(), added.len());
    let mut common = vec![vec![0usize; columns + 1]; rows + 1];
    for i in (0..rows).rev() {
        for j in (0..columns).rev() {
            common[i][j] = if removed_keys[i] == added_keys[j] {
                common[i + 1][j + 1] + 1
            } else {
                common[i + 1][j].max(common[i][j + 1])
            };
        }
    }
    let (mut removed, mut added) = (removed.into_iter(), added.into_iter());
    let (mut i, mut j) = (0, 0);
    let mut out = Vec::new();
    while i < rows && j < columns {
        if removed_keys[i] == added_keys[j] {
            let (old, new) = (removed.next().expect("i < rows"), added.next().expect("j < columns"));
            out.push(Row::Context {
                old_no: old.old_no().unwrap_or(0),
                new_no: new.new_no().unwrap_or(0),
                spans: new.spans().to_vec(),
            });
            i += 1;
            j += 1;
        } else if common[i + 1][j] >= common[i][j + 1] {
            out.extend(removed.next());
            i += 1;
        } else {
            out.extend(added.next());
            j += 1;
        }
    }
    out.extend(removed);
    out.extend(added);
    out
}

/// Whether `path` reads as a test file (T3's Hide test files): under a
/// `test`/`tests`/`__tests__`/`spec` directory, or named as one
/// (`*_test.*`, `test_*`, `*.test.*`, `*.spec.*`, `tests.rs`).
pub(super) fn is_test_path(path: &str) -> bool {
    let mut parts = path.split('/').collect::<Vec<_>>();
    let name = parts.pop().unwrap_or_default();
    if parts
        .iter()
        .any(|dir| matches!(*dir, "test" | "tests" | "__tests__" | "spec"))
    {
        return true;
    }
    let stem = name.split('.').next().unwrap_or(name);
    stem.ends_with("_test")
        || stem.starts_with("test_")
        || stem == "tests"
        || name.contains(".test.")
        || name.contains(".spec.")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `old` to `new` shows with whitespace hidden, a line per row,
    /// its sign before it; a fold is `~`.
    fn hidden(old: &str, new: &str) -> Vec<String> {
        let mut lines = Vec::new();
        flatten(&super::super::tests::sides("a.rs", old, new).rows().rows, &mut lines);
        without_whitespace(lines)
            .iter()
            .map(|row| match row {
                Row::Fold { .. } => "~".into(),
                row => row.marker_text(),
            })
            .collect()
    }

    #[test]
    fn hiding_whitespace_leaves_the_real_edits_in_the_files_order() {
        assert_eq!(hidden("  a\nb\n", "a\nc\n"), [" a", "-b", "+c"], "beside a line only reindented");
        assert_eq!(hidden("let a = 1;\nlet b = 2;\n", "    let a = 1;\n"), ["     let a = 1;", "-let b = 2;"]);
        let swap = hidden("x\ny\n", "y\nx\n");
        assert!(swap.iter().any(|line| !line.starts_with(' ')), "a swap is still a change: {swap:?}");
    }

    /// A hunk whose change was only whitespace folds away with the rest.
    #[test]
    fn hiding_whitespace_drops_blank_and_reindented_changes() {
        assert_eq!(hidden("a\n", "a\n  \nb\n"), [" a", "+b"], "a blank line added is no change");
        assert_eq!(hidden("fn a() {\n    let x = 1;\n}\n", "fn a() {\n\tlet x = 1; \n}\n"), ["~"]);
    }

    #[test]
    fn a_block_too_big_to_match_keeps_its_changes() {
        let old: String = (0..1_001).map(|n| format!("line {n}\n")).collect();
        let new: String = (0..1_001).map(|n| format!("  line {n}\n")).collect();
        assert_eq!(hidden(&old, &new).len(), 2_002);
    }

    /// A comment over several lines is coloured on each; ranges count from
    /// their own line's start.
    #[test]
    fn a_files_colours_are_kept_by_line() {
        let lines = inks(Some("rust"), "/* a\n b */ let x;\nx\n");
        assert_eq!(lines[0], [(0..4, Class::Comment)]);
        assert_eq!(lines[1], [(0..5, Class::Comment), (6..9, Class::Keyword)]);
        assert!(lines[2].is_empty());
        assert!(inks(None, "let x;\n").is_empty(), "no language, no colour");
    }

    #[test]
    fn test_files_are_told_by_their_path() {
        for test in [
            "tests/a.rs",
            "src/cockpit/tests/pr.rs",
            "a_test.go",
            "test_a.py",
            "a.test.ts",
            "a.spec.js",
            "src/tests.rs",
        ] {
            assert!(is_test_path(test), "{test}");
        }
        for code in ["src/attest.rs", "contest.md", "src/testing.rs", "a.rs"] {
            assert!(!is_test_path(code), "{code}");
        }
    }
}
