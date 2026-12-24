//! What a row says to those who read a Subject's whole history and draw none
//! of it (the digest, a rewind). It is the same whether the row is here or
//! was let go of, and only its `Gist` is.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::{Block, BlockId, Body, ToolBlock, ToolState, Transcript};
use crate::activity::ToolTiming;
use crate::browser_annotations::{self, Annotation};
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
        /// Those of the Browser it carried.
        annotations: Vec<Annotation>,
    },
    Call {
        /// Each file it changed, with the lines added and removed.
        changed: Vec<(String, usize, usize)>,
        test_run: Option<TestRun>,
        tally: Option<Tally>,
        handed_back: Option<HandedBack>,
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

/// Work a call launched into the background, which runs no more.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandedBack {
    pub call: String,
    /// Its provider-authored title, else what the call ran.
    pub title: String,
    pub ended: Ended,
    /// How long it ran, where that is known.
    pub took: Option<Duration>,
}

/// How background work that runs no more came to its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Ended {
    Done,
    Failed,
    Stopped,
    /// Its Session ended first, so how it would have ended is not known.
    CutOff,
}

impl Ended {
    /// `None` while it runs.
    pub fn of(call: &ToolBlock) -> Option<Self> {
        Some(match &call.state {
            ToolState::Running => return None,
            ToolState::Ok => Self::Done,
            ToolState::Failed(_) => Self::Failed,
            ToolState::Stopped => Self::Stopped,
            ToolState::Unavailable => Self::CutOff,
        })
    }
}

impl HandedBack {
    fn of(block: &Block, timings: &HashMap<String, ToolTiming>) -> Option<Self> {
        let Body::Tool(tool) = &block.body else {
            return None;
        };
        tool.background.as_ref()?;
        Some(Self {
            call: tool.call.clone(),
            title: tool.work_title().to_owned(),
            ended: Ended::of(tool)?,
            took: match timings.get(&tool.call) {
                Some(ToolTiming::Done(took)) => Some(*took),
                _ => None,
            },
        })
    }
}

impl Gist {
    /// `None` for a row nobody asks for once it is gone. `timings`: those of
    /// its Subject's calls.
    pub(crate) fn of(block: &Block, timings: &HashMap<String, ToolTiming>) -> Option<Self> {
        let row = Row::Here(block);
        let owned = |text: Option<&str>| text.map(str::to_owned);
        let says = match &block.body {
            Body::Prompt(text) => Says::Prompt {
                id: owned(row.prompt_id()),
                title: row.title(),
                sent_at: owned(row.at()),
                annotations: browser_annotations::split(text.clone()).2,
            },
            Body::Tool(_) => {
                let changed = row.changed().into_iter();
                let changed: Vec<_> = changed
                    .map(|(path, added, removed)| (path.to_owned(), added, removed))
                    .collect();
                let (test_run, tally) = (row.test_run(), row.tally());
                let handed_back = HandedBack::of(block, timings);
                let quiet = test_run.is_none() && tally.is_none() && handed_back.is_none();
                if changed.is_empty() && quiet {
                    return None;
                }
                Says::Call {
                    changed,
                    test_run,
                    tally,
                    handed_back,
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

    pub(crate) fn handed_back(&self) -> Option<&HandedBack> {
        match &self.says {
            Says::Call { handed_back, .. } => handed_back.as_ref(),
            _ => None,
        }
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

    /// Whether it is a prompt Ferrite sent itself, which only the Server sends
    /// again.
    pub fn is_wake(self) -> bool {
        self.is_prompt() && self.title().is_none()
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

    /// The Browser annotation a prompt carried whose capture is the file
    /// `original`.
    pub fn annotation(self, original: &Path) -> Option<Annotation> {
        let of = |it: &Annotation| it.original() == Some(original);
        match self {
            Self::Here(block) => match &block.body {
                Body::Prompt(text) => {
                    browser_annotations::split(text.clone()).2.into_iter().find(of)
                }
                _ => None,
            },
            Self::Gone(gist) => match &gist.says {
                Says::Prompt { annotations, .. } => annotations.iter().find(|it| of(it)).cloned(),
                _ => None,
            },
        }
    }

    /// Whether a turn ended here, however it did.
    pub fn ends_turn(self) -> bool {
        match self {
            Self::Here(block) => matches!(block.body, Body::TurnEnd(_)),
            Self::Gone(gist) => matches!(gist.says, Says::TurnEnd { .. }),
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

    /// The background work of its calls that runs no more, each with its row.
    pub(crate) fn handed_back<'a>(
        &'a self,
        timings: &'a HashMap<String, ToolTiming>,
    ) -> impl Iterator<Item = (BlockId, HandedBack)> + 'a {
        let work = |block: &Block| Some((block.id, HandedBack::of(block, timings)?));
        self.blocks.iter().filter_map(work)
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
        self.section.last().is_some()
    }

    /// The end of a turn that was cut short, if nothing came after it. The
    /// next line may say how long the turn took
    /// (`Input::CompletionObservation`).
    pub(crate) fn untimed_end(&self) -> Option<BlockId> {
        self.blocks.last().filter(|block| block.is_untimed()).map(|block| block.id)
    }
}
