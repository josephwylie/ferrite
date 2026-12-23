//! What a Pane renders, decided by how much room it has.
//!
//! Semantic zoom is not a mode: nothing here is switched by the operator.
//! A cell's size is the whole input, so resizing the grid re-renders every
//! Pane at the altitude its cell can carry.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::transcript::{BlockId, Row, ToolBlock, ToolState, Transcript};

/// What L2 shows: the Thread's work, without reading the Thread.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Instruments {
    pub added: usize,
    pub removed: usize,
    /// Every file this Thread's edits touched, rolled up, in first-touch
    /// order — what `files()` counts for the L2 instruments line.
    /// `added`/`removed` above are the same numbers summed.
    pub changed: Vec<FileChange>,
    /// How the most recent test run ended, if one has run at all.
    pub tests: Option<Tests>,
    /// Tool calls still in flight — what the Thread is doing right now.
    pub running: usize,
    /// What is running right now, named — the newest in-flight tool, as one
    /// trimmed line for L2's `◐` activity row. L3 never pays for this
    /// (`Instruments::of` walks every Block); the wall shows status words.
    pub activity: Option<String>,
    /// The call id behind `activity`, for looking up the running call's
    /// clock in the cockpit's timings.
    pub running_call: Option<String>,
}

/// One touched file's rolled-up diff stat.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileChange {
    pub path: String,
    pub added: usize,
    pub removed: usize,
}

/// How the latest test run ended — with the run's own count where its
/// result line reported one, so a chip can say `✓ 41` rather than only
/// pass/fail. `None` is the honest fallback: a line with no number keeps
/// the countless chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tests {
    Passed { count: Option<usize> },
    Failed { count: Option<usize> },
}

/// How a call that ran a test suite left it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TestRun {
    /// It was stopped, or its stream ended: it passed nothing.
    Unfinished,
    Ended(Tests),
}

impl Instruments {
    /// Read the Blocks a Pane already holds. Nothing here asks the provider
    /// for anything it did not already say.
    ///
    /// Cost: O(blocks), paid per frame by every L2 cell — never by L1,
    /// which reads its own Blocks, and never by the wall, whose 24-cell
    /// frame budget is why L3 reads status words instead. If a grid of near
    /// Panes ever dips, the deepening is instruments folded incrementally
    /// on `apply` — its own ticket, not a render-side cache.
    pub fn of(transcript: &Transcript) -> Self {
        let rows: Vec<Row> = transcript.rows().collect();
        let changed = changed_files(&rows);
        let mut running = transcript.running_tools();
        // The newest still-running call wins the activity line.
        let newest = running.next_back();
        let count = running.count() + usize::from(newest.is_some());
        Self {
            added: changed.iter().map(|file| file.added).sum(),
            removed: changed.iter().map(|file| file.removed).sum(),
            changed,
            tests: latest_tests(&rows),
            running: count,
            activity: newest
                .map(activity_line)
                .or_else(|| transcript.progress().caption()),
            // For the activity row to look up the call's clock.
            running_call: newest.map(|tool| tool.call.clone()),
        }
    }

    /// How many distinct files this Thread has touched.
    pub fn files(&self) -> usize {
        self.changed.len()
    }
}

/// Every file `rows` changed, in first-touch order.
pub fn changed_files(rows: &[Row]) -> Vec<FileChange> {
    let mut changed = Changed::default();
    changed.hear(rows.iter().copied());
    changed.files()
}

/// The files that rows changed, whatever order the rows come in.
#[derive(Default)]
pub(crate) struct Changed<'a> {
    files: HashMap<&'a str, (Touch, FileStat)>,
    /// How many of the Thread's Subjects came before the one being told.
    subject: usize,
}

/// The first change of a file: whose it is, its row, and which of the row's.
type Touch = (usize, BlockId, usize);

#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct FileStat {
    added: usize,
    removed: usize,
}

/// `Changed`, of rows that are told of again and again.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Tallied(Vec<(String, BlockId, usize, FileStat)>);

impl<'a> Changed<'a> {
    /// What comes next is of the next Subject, whose files follow.
    pub(crate) fn next_subject(&mut self) {
        self.subject += 1;
    }

    pub(crate) fn hear(&mut self, rows: impl Iterator<Item = Row<'a>>) {
        for row in rows {
            for (nth, (path, added, removed)) in row.changed().into_iter().enumerate() {
                self.add(path, row.id(), nth, FileStat { added, removed });
            }
        }
    }

    pub(crate) fn hear_tally(&mut self, tallied: &'a Tallied) {
        for (path, row, nth, stat) in &tallied.0 {
            self.add(path, *row, *nth, *stat);
        }
    }

    fn add(&mut self, path: &'a str, row: BlockId, nth: usize, more: FileStat) {
        let touch = (self.subject, row, nth);
        let (first, stat) = self.files.entry(path).or_insert((touch, FileStat::default()));
        *first = touch.min(*first);
        stat.added += more.added;
        stat.removed += more.removed;
    }

    fn in_order(self) -> Vec<(&'a str, Touch, FileStat)> {
        let files = self.files.into_iter();
        let mut files: Vec<_> = files.map(|(path, (first, stat))| (path, first, stat)).collect();
        files.sort_unstable_by_key(|(_, first, _)| *first);
        files
    }

    pub(crate) fn files(self) -> Vec<FileChange> {
        let files = self.in_order().into_iter();
        files
            .map(|(path, _, FileStat { added, removed })| FileChange {
                path: path.to_owned(),
                added,
                removed,
            })
            .collect()
    }

    pub(crate) fn tallied(self) -> Tallied {
        let files = self.in_order().into_iter();
        Tallied(files.map(|(path, (_, row, nth), stat)| (path.to_owned(), row, nth, stat)).collect())
    }
}

/// How the newest test run of `rows` ended. A Pane flying a stale red flag is
/// worse than one flying none, so one that never finished clears it.
pub fn latest_tests(rows: &[Row]) -> Option<Tests> {
    match rows.iter().rev().find_map(|row| row.test_run())? {
        TestRun::Ended(tests) => Some(tests),
        TestRun::Unfinished => None,
    }
}

/// How `tool` left the test suite it ran. `None` for one that runs on, and for
/// a call that ran none.
pub(crate) fn test_run(tool: &ToolBlock) -> Option<TestRun> {
    if tool.state == ToolState::Running || !is_test_run(tool) {
        return None;
    }
    let failed = |line: &str| test_count(line, &["failed", "failing"]);
    Some(match &tool.state {
        ToolState::Unavailable | ToolState::Stopped => TestRun::Unfinished,
        // The runner's own tally, wherever its output put it (cargo: the
        // closing `test result:` line).
        ToolState::Failed(message) => TestRun::Ended(Tests::Failed {
            count: tool
                .output
                .as_ref()
                .and_then(|output| output.text.lines().rev().find_map(failed))
                .or_else(|| failed(message)),
        }),
        _ => TestRun::Ended(Tests::Passed {
            count: tool.result_line.as_deref().and_then(passed_count),
        }),
    })
}

/// `41 passed (41)` → 41 — the pass count a runner's own result line
/// reports. Shared with the tool-row badge, so the row and the L2 chip can
/// never read the same line differently.
pub fn passed_count(line: &str) -> Option<usize> {
    test_count(line, &["passed", "pass"])
}

/// The number standing directly before one of `words` — `357 passed; 2
/// failed` asked for "failed" is 2. No number, no count: a chip that
/// guessed one would lie, so callers fall back to the countless label.
fn test_count(line: &str, words: &[&str]) -> Option<usize> {
    let line = line.to_lowercase();
    let tokens: Vec<&str> = line
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    tokens.windows(2).find_map(|pair| {
        words
            .contains(&pair[1])
            .then(|| pair[0].parse().ok())
            .flatten()
    })
}

/// How much of a running tool's name+argument the activity line keeps —
/// one glanceable fragment, not the whole command.
const ACTIVITY_CHARS: usize = 40;

/// `Bash cargo test --workspace` → the fragment an L2 cell's `◐` row shows.
fn activity_line(tool: &ToolBlock) -> String {
    let line = if tool.summary.is_empty() {
        tool.name.clone()
    } else {
        format!("{} {}", tool.name, tool.summary)
    };
    if line.chars().count() <= ACTIVITY_CHARS {
        return line;
    }
    line.chars().take(ACTIVITY_CHARS).chain(['…']).collect()
}

/// A tool row that ran a test suite. Gated on the tool actually being a
/// command run: an Edit of `tests/foo.rs` or a Read under `tests/` would
/// otherwise clear a red suite that nobody had rerun. Public because the
/// tool row's pass badge asks the same question the instruments do.
pub fn is_test_run(tool: &ToolBlock) -> bool {
    if !crate::transcript::tools::is_command_run(&tool.name) {
        return false;
    }
    let command = tool.summary.to_lowercase();
    // Whole words: "inspect" is not a spec run, and "latest" is not a test.
    command
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| {
            matches!(
                word,
                "test" | "tests" | "spec" | "specs" | "vitest" | "pytest"
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::{Input, Transcript};
    use crate::{Hunk, SessionEvent, ToolResult};

    fn tool(id: &str, name: &str, command: &str) -> Input {
        Input::Event(SessionEvent::ToolStarted {
            id: id.into(),
            name: name.into(),
            input: serde_json::json!({ "command": command }),
        })
    }

    fn finished(id: &str, is_error: bool, result: ToolResult) -> Input {
        Input::Event(SessionEvent::ToolCompleted {
            id: id.into(),
            output: String::new(),
            is_error,
            result,
        })
    }

    fn edit(path: &str, lines: &[&str]) -> ToolResult {
        ToolResult::FileEdit {
            path: path.into(),
            hunks: vec![Hunk {
                old_start: 1,
                old_lines: 1,
                new_start: 1,
                new_lines: 1,
                lines: lines.iter().map(|line| line.to_string()).collect(),
                section: None,
            }],
        }
    }

    /// Everything L2 shows comes out of Blocks the Pane already folded — no
    /// new provider event, and nothing the transcript did not already know.
    #[test]
    fn instruments_are_derived_from_blocks_already_folded() {
        let mut transcript = Transcript::default();
        transcript.apply(tool("t1", "Edit", "edit one"));
        transcript.apply(finished(
            "t1",
            false,
            edit("a.rs", &["+one", "+two", "-gone"]),
        ));
        transcript.apply(tool("t2", "Edit", "edit two"));
        transcript.apply(finished("t2", false, edit("b.rs", &["+three"])));
        transcript.apply(tool("t3", "Bash", "cargo test --workspace"));
        transcript.apply(finished("t3", true, ToolResult::Opaque));

        let instruments = Instruments::of(&transcript);

        assert_eq!((instruments.added, instruments.removed), (3, 1));
        assert_eq!(instruments.files(), 2);
        assert_eq!(
            instruments.changed,
            vec![
                FileChange {
                    path: "a.rs".into(),
                    added: 2,
                    removed: 1,
                },
                FileChange {
                    path: "b.rs".into(),
                    added: 1,
                    removed: 0,
                },
            ]
        );
        assert_eq!(instruments.tests, Some(Tests::Failed { count: None }));
    }

    /// Editing a file under tests/ is not a test result. The instrument reads
    /// commands that ran, never the paths other tools touched — otherwise a
    /// tidy-up after a red suite quietly turns the Pane green.
    #[test]
    fn touching_a_test_file_is_not_a_test_result() {
        let mut transcript = Transcript::default();
        transcript.apply(tool("t1", "Bash", "cargo test --workspace"));
        transcript.apply(finished("t1", true, ToolResult::Opaque));
        assert_eq!(
            Instruments::of(&transcript).tests,
            Some(Tests::Failed { count: None })
        );

        // An Edit whose path merely contains "test".
        transcript.apply(Input::Event(SessionEvent::ToolStarted {
            id: "t2".into(),
            name: "Edit".into(),
            input: serde_json::json!({ "file_path": "tests/foo.rs" }),
        }));
        transcript.apply(finished("t2", false, edit("tests/foo.rs", &["+ok"])));
        assert_eq!(
            Instruments::of(&transcript).tests,
            Some(Tests::Failed { count: None }),
            "an edit under tests/ must not clear a red suite"
        );

        // And a command that merely contains "spec".
        transcript.apply(tool("t3", "Bash", "git inspect-nothing"));
        transcript.apply(finished("t3", false, ToolResult::Opaque));
        assert_eq!(
            Instruments::of(&transcript).tests,
            Some(Tests::Failed { count: None })
        );
    }

    #[test]
    fn the_latest_test_run_is_the_one_that_counts() {
        let mut transcript = Transcript::default();
        assert_eq!(Instruments::of(&transcript).tests, None);

        transcript.apply(tool("t1", "Bash", "cargo test"));
        transcript.apply(finished("t1", true, ToolResult::Opaque));
        transcript.apply(tool("t2", "Bash", "cargo test"));
        transcript.apply(finished("t2", false, ToolResult::Opaque));

        // Green after red is green: the wall must not keep flying an old flag.
        assert_eq!(
            Instruments::of(&transcript).tests,
            Some(Tests::Passed { count: None })
        );

        // A command that is not a test run says nothing about tests.
        transcript.apply(tool("t3", "Bash", "git status"));
        transcript.apply(finished("t3", true, ToolResult::Opaque));
        assert_eq!(
            Instruments::of(&transcript).tests,
            Some(Tests::Passed { count: None })
        );
    }

    /// #22 C8: a runner's own result line gives the chip its count — `✓ 41`
    /// instead of a bare pass flag — and a line with no number falls back
    /// honestly to `None`, which renders the countless chip.
    #[test]
    fn test_counts_fold_from_the_runners_own_lines() {
        let mut transcript = Transcript::default();
        transcript.apply(tool("t1", "Bash", "vitest run tests/unit"));
        transcript.apply(Input::Event(SessionEvent::ToolCompleted {
            id: "t1".into(),
            output: "41 passed (41)".into(),
            is_error: false,
            result: ToolResult::Opaque,
        }));
        assert_eq!(
            Instruments::of(&transcript).tests,
            Some(Tests::Passed { count: Some(41) })
        );

        transcript.apply(tool("t2", "Bash", "cargo test --workspace"));
        transcript.apply(Input::Event(SessionEvent::ToolCompleted {
            id: "t2".into(),
            output: "test result: FAILED. 357 passed; 2 failed".into(),
            is_error: true,
            result: ToolResult::Opaque,
        }));
        assert_eq!(
            Instruments::of(&transcript).tests,
            Some(Tests::Failed { count: Some(2) })
        );

        // A run whose line carries no number stays countless — never a
        // guessed digit.
        transcript.apply(tool("t3", "Bash", "cargo test --workspace"));
        transcript.apply(Input::Event(SessionEvent::ToolCompleted {
            id: "t3".into(),
            output: "all suites green".into(),
            is_error: false,
            result: ToolResult::Opaque,
        }));
        assert_eq!(
            Instruments::of(&transcript).tests,
            Some(Tests::Passed { count: None })
        );

        // Whole tokens only, and both failure words.
        assert_eq!(passed_count("41 passed (41)"), Some(41));
        assert_eq!(passed_count("ok. 359 passed; 0 failed"), Some(359));
        assert_eq!(passed_count("compassed nothing"), None);
        assert_eq!(passed_count("all passed"), None);
        assert_eq!(test_count("2 FAILING checks", &["failing"]), Some(2));
        assert_eq!(test_count("it failed", &["failed", "failing"]), None);
    }

    /// The comps' running cells name the tool in flight; the activity line
    /// is folded here so the Pane never re-derives it.
    #[test]
    fn the_newest_running_tool_names_the_activity_line() {
        let mut transcript = Transcript::default();
        assert_eq!(Instruments::of(&transcript).activity, None);

        transcript.apply(tool("t1", "Bash", "vitest run tests/unit"));
        assert_eq!(
            Instruments::of(&transcript).activity.as_deref(),
            Some("Bash vitest run tests/unit")
        );

        // A second call supersedes the first; a settled one names nothing.
        transcript.apply(tool("t2", "Bash", "cargo check"));
        assert_eq!(
            Instruments::of(&transcript).activity.as_deref(),
            Some("Bash cargo check")
        );
        transcript.apply(finished("t2", false, ToolResult::Opaque));
        assert_eq!(
            Instruments::of(&transcript).activity.as_deref(),
            Some("Bash vitest run tests/unit"),
            "t1 is still in flight"
        );
        transcript.apply(finished("t1", false, ToolResult::Opaque));
        assert_eq!(
            Instruments::of(&transcript).activity.as_deref(),
            Some("Working")
        );

        // An overlong command is cut to a glanceable fragment.
        transcript.apply(tool("t3", "Bash", &"x".repeat(100)));
        let line = Instruments::of(&transcript).activity.unwrap();
        assert_eq!(line.chars().count(), 41);
        assert!(line.ends_with('…'));
    }
}
