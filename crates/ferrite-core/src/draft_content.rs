//! What an operator authored in a Composer, as typed parts. The words stay
//! literal; each kind of context (a reply to a passage, a file, a review
//! comment, a captured annotation, a picked token) is its own part, so none
//! has to be read back out of the words. It is what a draft is saved as, put
//! back as, and merged as. `from_prompt` is the one place prompt text is
//! split into parts: for text that only ever existed as a string (legacy
//! drafts, a prompt handed back by a Session).

use std::path::PathBuf;

use ferrite_reviewr::model::{Author, Comment, CommitPick, Reply as ReviewReply, Rev, Side, Stands};
use serde::{Deserialize, Serialize};

use crate::browser_annotations::{self, Annotation, Drawing};
use crate::replies::{self, Reply};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DraftContent {
    /// The line as typed: Markdown stays Markdown, a leading `> ` stays text.
    pub text: String,
    pub files: Vec<PathBuf>,
    /// The `files` that came from this computer (a picker, a drop, a paste)
    /// rather than the Thread's workspace: on a machine they are not there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub local: Vec<PathBuf>,
    /// The `local` files the machine the draft is on has a copy of, each
    /// with that copy's path there: put back on that machine, the draft
    /// sends the copy, and on any other side the file here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub uploaded: Vec<(PathBuf, PathBuf)>,
    /// The `files` that are images drawn on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub marked: Vec<MarkedImage>,
    pub replies: Vec<Reply>,
    pub review: Vec<ReviewNote>,
    pub annotations: Vec<Annotation>,
    /// Tokens picked from a menu (`@path`, `/name`, `$skill`).
    pub chips: Vec<String>,
}

/// An image of a draft that was drawn on. The draft sends `file`, which has
/// the marks in its pixels; the image it was stays beside it until the send,
/// to draw on again or put back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MarkedImage {
    pub file: PathBuf,
    /// The file the draft held before, and whether it was of this computer.
    pub original: PathBuf,
    pub local: bool,
    /// `original` as this computer reads it.
    pub under: PathBuf,
    pub drawings: Vec<Drawing>,
}

impl DraftContent {
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// Both drafts as one, `self`'s parts first and none twice.
    pub fn ahead_of(mut self, newer: Self) -> Self {
        fn join<T: PartialEq>(first: &mut Vec<T>, then: Vec<T>) {
            for part in then {
                if !first.contains(&part) {
                    first.push(part);
                }
            }
        }
        if !self.text.is_empty() && !newer.text.is_empty() {
            self.text.push_str("\n\n");
        }
        self.text.push_str(&newer.text);
        join(&mut self.files, newer.files);
        join(&mut self.local, newer.local);
        join(&mut self.uploaded, newer.uploaded);
        join(&mut self.marked, newer.marked);
        join(&mut self.replies, newer.replies);
        join(&mut self.review, newer.review);
        join(&mut self.annotations, newer.annotations);
        join(&mut self.chips, newer.chips);
        self
    }

    /// The parts of a prompt that only exists as text. Review comments sent
    /// as prose stay prose: nothing marks them apart from the words.
    pub fn from_prompt(prompt: String) -> Self {
        let (text, files, annotations) = browser_annotations::split(prompt);
        let (replies, text) = replies::split(&text);
        Self {
            text: text.to_string(),
            files,
            replies,
            annotations,
            ..Self::default()
        }
    }
}

/// A review comment as saved: `ferrite_reviewr`'s own type, which carries no
/// serde, mirrored field for field.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReviewNote {
    file: String,
    side: NoteSide,
    start: u32,
    end: u32,
    /// Its lines had changed or gone: the place that reads them may be another.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    gone: bool,
    lines: String,
    text: String,
    diff_anchored: bool,
    rev: NoteRev,
    replies: Vec<NoteReply>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
enum NoteSide {
    New,
    Old,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
enum NoteRev {
    Worktree,
    Commit { oldest: String, newest: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct NoteReply {
    /// None is the operator.
    other: Option<String>,
    text: String,
}

impl From<&Comment> for ReviewNote {
    fn from(comment: &Comment) -> Self {
        let stands = comment.stands();
        let (start, end) = match stands {
            Stands::On { start, end, .. } | Stands::About { start, end } => (start, end),
            Stands::Gone { .. } => (comment.start, comment.end),
        };
        Self {
            file: comment.file.clone(),
            side: match comment.side {
                Side::New => NoteSide::New,
                Side::Old => NoteSide::Old,
            },
            start,
            end,
            gone: matches!(stands, Stands::Gone { .. }),
            lines: comment.lines.clone(),
            text: comment.text.clone(),
            diff_anchored: comment.diff_anchored,
            rev: match &comment.rev {
                Rev::Worktree => NoteRev::Worktree,
                Rev::Commit(pick) => NoteRev::Commit {
                    oldest: pick.oldest.clone(),
                    newest: pick.newest.clone(),
                },
            },
            replies: comment
                .replies
                .iter()
                .map(|reply| NoteReply {
                    other: match &reply.author {
                        Author::You => None,
                        Author::Other(name) => Some(name.clone()),
                    },
                    text: reply.text.clone(),
                })
                .collect(),
        }
    }
}

impl From<ReviewNote> for Comment {
    fn from(note: ReviewNote) -> Self {
        Self {
            file: note.file,
            side: match note.side {
                NoteSide::New => Side::New,
                NoteSide::Old => Side::Old,
            },
            start: note.start,
            end: note.end,
            lines: note.lines,
            text: note.text,
            diff_anchored: note.diff_anchored,
            rev: match note.rev {
                NoteRev::Worktree => Rev::Worktree,
                NoteRev::Commit { oldest, newest } => Rev::Commit(CommitPick { oldest, newest }),
            },
            read: None,
            now: note.gone.then(|| ("".into(), Stands::Gone { after: 0 })),
            replies: note
                .replies
                .into_iter()
                .map(|reply| ReviewReply {
                    author: reply.other.map_or(Author::You, Author::Other),
                    text: reply.text,
                })
                .collect(),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn comment() -> Comment {
        Comment {
            file: "src/lib.rs".into(),
            side: Side::Old,
            start: 3,
            end: 5,
            lines: "-a\n-b\n-c".into(),
            text: "why\nremoved?".into(),
            diff_anchored: true,
            rev: Rev::Commit(CommitPick::single("abc")),
            read: None,
            now: None,
            replies: vec![
                ReviewReply {
                    author: Author::You,
                    text: "mine".into(),
                },
                ReviewReply {
                    author: Author::Other("bot".into()),
                    text: "theirs".into(),
                },
            ],
        }
    }

    #[test]
    fn a_review_comment_survives_the_record_whole() {
        let comment = comment();
        let json = serde_json::to_string(&ReviewNote::from(&comment)).unwrap();
        let back: ReviewNote = serde_json::from_str(&json).unwrap();
        assert_eq!(Comment::from(back), comment);
    }

    #[test]
    fn a_saved_comment_keeps_where_its_lines_stood() {
        let mut moved = Comment { side: Side::New, rev: Rev::Worktree, ..comment() };
        (moved.lines, moved.read) = ("+a\n+b\n+c".into(), Some("x\ny\na\nb\nc\n".into()));
        let saved = |comment: &Comment| Comment::from(ReviewNote::from(comment)).location();
        moved.follow(&"x\ny\nz\na\nb\nc\n".into());
        assert_eq!(saved(&moved), "src/lib.rs:4-6");
        moved.follow(&"x\ny\n".into());
        assert_eq!(saved(&moved), "src/lib.rs (the quoted lines have since changed or gone)");
    }

    #[test]
    fn a_prompt_as_text_is_split_into_typed_parts() {
        let file = std::env::temp_dir().join("f");
        let prompt = crate::prompt_files::compose(
            "> quoted\n\n\u{21a9} why\n\nbody",
            std::slice::from_ref(&file),
        );
        let content = DraftContent::from_prompt(prompt);
        assert_eq!(content.replies, vec![Reply::new("quoted", "why")]);
        assert_eq!(content.text, "body");
        assert_eq!(content.files, vec![file]);
    }
}
