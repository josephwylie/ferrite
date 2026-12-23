//! What a row says to those who read a Subject's whole history and draw none
//! of it (the digest, a rewind). It is the same whether the row is here or
//! was let go of, and only its `Gist` is.

use serde::{Deserialize, Serialize};

use super::{Block, BlockId, Body, Transcript};
use crate::digest::{failing_tests, title_from_prompt};
use crate::docview::{test_run, TestRun};

/// A row, here or let go of.
#[derive(Debug, Clone, Copy)]
pub enum Row<'a> {
    Here(&'a Block),
    Gone(&'a Gist),
}

/// What is kept of a row that was let go of.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Gist {
    row: BlockId,
    says: Says,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
enum Says {
    Prompt {
        id: Option<String>,
        title: Option<String>,
        sent_at: Option<String>,
    },
    Call {
        /// Each file it changed, with the lines added and removed.
        changed: Vec<(String, usize, usize)>,
        test_run: Option<TestRun>,
        tally: Option<Tally>,
    },
    TurnEnd {
        completed: bool,
        worked_ms: Option<u64>,
        at: Option<String>,
    },
    Notice(String),
}

/// What a call that counted its tests printed of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Tally {
    Passed,
    /// `357 passed; 2 failed`.
    Failed(String),
}

impl Gist {
    /// `None` for a row nobody asks for once it is gone.
    pub(crate) fn of(block: &Block) -> Option<Self> {
        let row = Row::Here(block);
        let owned = |text: Option<&str>| text.map(str::to_owned);
        let says = match &block.body {
            Body::Prompt(_) => Says::Prompt {
                id: owned(row.prompt_id()),
                title: row.title(),
                sent_at: owned(row.at()),
            },
            Body::Tool(_) => {
                let changed = row.changed().into_iter();
                let changed: Vec<_> = changed
                    .map(|(path, added, removed)| (path.to_owned(), added, removed))
                    .collect();
                let (test_run, tally) = (row.test_run(), row.tally());
                if changed.is_empty() && test_run.is_none() && tally.is_none() {
                    return None;
                }
                Says::Call {
                    changed,
                    test_run,
                    tally,
                }
            }
            Body::TurnEnd(end) => Says::TurnEnd {
                completed: end.completed(),
                worked_ms: end.elapsed_ms,
                at: owned(row.at()),
            },
            Body::Notice(text) => Says::Notice(text.clone()),
            _ => return None,
        };
        Some(Self {
            row: block.id,
            says,
        })
    }

    pub(crate) fn row(&self) -> BlockId {
        self.row
    }
}

impl<'a> Row<'a> {
    pub fn id(&self) -> BlockId {
        match self {
            Self::Here(block) => block.id,
            Self::Gone(gist) => gist.row,
        }
    }

    pub fn is_prompt(self) -> bool {
        match self {
            Self::Here(block) => matches!(block.body, Body::Prompt(_)),
            Self::Gone(gist) => matches!(gist.says, Says::Prompt { .. }),
        }
    }

    /// The id a prompt was sent under, which a rewind names it by.
    pub fn prompt_id(self) -> Option<&'a str> {
        match self {
            Self::Here(block) => block.prompt_id.as_deref(),
            Self::Gone(gist) => match &gist.says {
                Says::Prompt { id, .. } => id.as_deref(),
                _ => None,
            },
        }
    }

    /// The operator's prompt, shortened.
    pub fn title(self) -> Option<String> {
        match self {
            Self::Here(block) => match &block.body {
                Body::Prompt(text) if block.wake.is_none() => Some(title_from_prompt(text)),
                _ => None,
            },
            Self::Gone(gist) => match &gist.says {
                Says::Prompt { title, .. } => title.clone(),
                _ => None,
            },
        }
    }

    /// The stamp of a prompt sent, or a turn that ended.
    pub fn at(self) -> Option<&'a str> {
        match self {
            Self::Here(block) => match &block.body {
                Body::Prompt(_) => block.sent_at.as_deref(),
                Body::TurnEnd(end) => end.completed_at.as_deref(),
                _ => None,
            },
            Self::Gone(gist) => match &gist.says {
                Says::Prompt { sent_at: at, .. } | Says::TurnEnd { at, .. } => at.as_deref(),
                _ => None,
            },
        }
    }

    /// Whether a turn completed here.
    pub fn completed(self) -> bool {
        match self {
            Self::Here(block) => matches!(&block.body, Body::TurnEnd(end) if end.completed()),
            Self::Gone(gist) => matches!(gist.says, Says::TurnEnd { completed, .. } if completed),
        }
    }

    /// How long the turn that ended here worked.
    pub fn worked_ms(self) -> Option<u64> {
        match self {
            Self::Here(block) => match &block.body {
                Body::TurnEnd(end) => end.elapsed_ms,
                _ => None,
            },
            Self::Gone(gist) => match gist.says {
                Says::TurnEnd { worked_ms, .. } => worked_ms,
                _ => None,
            },
        }
    }

    pub fn notice(self) -> Option<&'a str> {
        match self {
            Self::Here(block) => match &block.body {
                Body::Notice(text) => Some(text),
                _ => None,
            },
            Self::Gone(gist) => match &gist.says {
                Says::Notice(text) => Some(text),
                _ => None,
            },
        }
    }

    /// Each file a call changed, with the lines added and removed.
    pub fn changed(self) -> Vec<(&'a str, usize, usize)> {
        match self {
            Self::Here(block) => match &block.body {
                Body::Tool(tool) => {
                    let diffs = tool.diffs.iter();
                    diffs
                        .map(|diff| (&diff.path[..], diff.added, diff.removed))
                        .collect()
                }
                _ => Vec::new(),
            },
            Self::Gone(gist) => match &gist.says {
                Says::Call { changed, .. } => {
                    let changed = changed.iter();
                    changed
                        .map(|(path, added, removed)| (&path[..], *added, *removed))
                        .collect()
                }
                _ => Vec::new(),
            },
        }
    }

    /// How a call that ran a test suite left it, once it ended.
    pub fn test_run(self) -> Option<TestRun> {
        match self {
            Self::Here(block) => match &block.body {
                Body::Tool(tool) => test_run(tool),
                _ => None,
            },
            Self::Gone(gist) => match gist.says {
                Says::Call { test_run, .. } => test_run,
                _ => None,
            },
        }
    }

    /// What any call's output counts of tests, whatever its command was.
    pub fn tally(self) -> Option<Tally> {
        match self {
            Self::Here(block) => {
                let Body::Tool(tool) = &block.body else {
                    return None;
                };
                let output = tool.output.as_ref().map(|output| output.text.as_str());
                let text = output.or(tool.result_line.as_deref())?;
                let counts = text.contains(" passed;");
                counts.then(|| failing_tests(text).map_or(Tally::Passed, Tally::Failed))
            }
            Self::Gone(gist) => match &gist.says {
                Says::Call { tally, .. } => tally.clone(),
                _ => None,
            },
        }
    }
}

impl Transcript {
    /// Every row it has, those of older pages that lines still land on
    /// included.
    pub fn rows(&self) -> impl DoubleEndedIterator<Item = Row<'_>> {
        self.blocks.iter().map(Row::Here)
    }

    /// The words of the prompt `row`, if it is here.
    pub fn prompt(&self, row: BlockId) -> Option<&str> {
        let block = self.blocks.iter().find(|block| block.id == row)?;
        match &block.body {
            Body::Prompt(text) => Some(text),
            _ => None,
        }
    }

    /// The calls that run, wherever they began, oldest first.
    pub fn running_tools(&self) -> impl DoubleEndedIterator<Item = &super::ToolBlock> {
        self.blocks.iter().filter_map(|block| match &block.body {
            Body::Tool(tool) if tool.state == super::ToolState::Running => Some(tool),
            _ => None,
        })
    }

    /// Whether the next line may go on with the last row: the paragraph being
    /// written.
    pub(crate) fn unfinished(&self) -> bool {
        self.section.block().is_some()
    }

    /// The end of a turn that was cut short, if nothing came after it. The
    /// next line may say how long the turn took
    /// (`Input::CompletionObservation`).
    pub(crate) fn untimed_end(&self) -> Option<BlockId> {
        self.blocks.last().filter(|block| block.is_untimed()).map(|block| block.id)
    }
}
