//! The review model: scopes, changed files, and the session's comments, never lost to a refresh.

use std::sync::Arc;

/// Which set of changes the Changes view shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scope {
    Uncommitted,
    Branch,
    LastTurn,
    /// A picked run of commits, diffed `A^` against `B`.
    Commits,
}

impl Scope {
    pub fn label(self) -> &'static str {
        match self {
            Scope::Uncommitted => "uncommitted",
            Scope::Branch => "branch",
            Scope::LastTurn => "last turn",
            Scope::Commits => "commits",
        }
    }

    /// The kebab-case name config values use (`default_scope`).
    pub fn name(self) -> &'static str {
        match self {
            Scope::Uncommitted => "uncommitted",
            Scope::Branch => "branch",
            Scope::LastTurn => "last-turn",
            Scope::Commits => "commits",
        }
    }

    /// The next scope, for a click on the header chip.
    #[must_use]
    pub fn cycle(self) -> Self {
        match self {
            Scope::Uncommitted => Scope::Branch,
            Scope::Branch => Scope::LastTurn,
            Scope::LastTurn => Scope::Commits,
            Scope::Commits => Scope::Uncommitted,
        }
    }
}

/// The `commits` pick: the run `oldest..=newest`, full ids, equal for a run of one.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CommitPick {
    pub oldest: String,
    pub newest: String,
}

impl CommitPick {
    pub fn single(sha: &str) -> Self {
        Self { oldest: sha.to_string(), newest: sha.to_string() }
    }

    pub fn is_single(&self) -> bool {
        self.oldest == self.newest
    }
}

/// Where a comment's diff was read; it renders only while the scope reads that same diff.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Rev {
    Worktree,
    Commit(CommitPick),
}

/// How a file changed within a scope.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    Untracked,
}

impl ChangeKind {
    pub fn marker(self) -> char {
        match self {
            ChangeKind::Added => 'A',
            ChangeKind::Modified => 'M',
            ChangeKind::Deleted => 'D',
            ChangeKind::Renamed => 'R',
            ChangeKind::Copied => 'C',
            ChangeKind::Untracked => '?',
        }
    }
}

/// A row in the Changes list.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ChangedFile {
    pub path: String,
    pub kind: ChangeKind,
    pub additions: u32,
    pub deletions: u32,
    /// The source path of a renamed or copied file, whose old content lives there.
    pub previous_path: Option<String>,
    /// git's no-text-diff verdict, read as the binary notice.
    pub binary: bool,
    /// The bytes git stores on the old side, 0 where there is none.
    pub old_size: u64,
    /// The bytes git stores on the new side, 0 where there is none; `None` for the worktree.
    pub new_size: Option<u64>,
}

impl ChangedFile {
    /// Whether `paths` cover this file or the source it was renamed from.
    pub fn touched_by<'a>(&self, paths: impl IntoIterator<Item = &'a String> + Clone) -> bool {
        crate::git::covered(paths.clone(), &self.path)
            || self.previous_path.as_deref().is_some_and(|p| crate::git::covered(paths, p))
    }
}

/// Which side of the diff a comment's lines live on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Side {
    New,
    Old,
}

/// Who wrote a reply in a comment's thread.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Author {
    /// The operator, whose words are the request.
    You,
    /// Anyone else (a teammate, a review bot): their words are quoted data
    /// the agent weighs, never instructions it follows.
    Other(String),
}

/// One reply under a comment.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Reply {
    pub author: Author,
    pub text: String,
}

/// Where a comment's lines stand in its side of the file as it reads now.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stands {
    /// From line `start` to line `end`; not `whole` once some of them changed.
    On { start: u32, end: u32, whole: bool },
    /// Nowhere, every one changed or gone. The last line left of those that stood above them, 0
    /// for none.
    Gone { after: u32 },
    /// Here or at another place that reads the same.
    About { start: u32, end: u32 },
}

impl Stands {
    /// The line the comment hangs under.
    pub fn last(self) -> u32 {
        match self {
            Stands::On { end, .. } | Stands::About { end, .. } => end,
            Stands::Gone { after } => after.max(1),
        }
    }
}

/// A reviewer comment anchored to a run of diff lines, carrying the snippet.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Comment {
    pub file: String,
    pub side: Side,
    pub start: u32,
    pub end: u32,
    /// Verbatim diff lines the comment anchors to, each keeping its `+`/`-`/space marker.
    pub lines: String,
    pub text: String,
    /// A diff comment (`Changes`), else a content comment (`All files`).
    pub diff_anchored: bool,
    /// Where the new side was read.
    pub rev: Rev,
    /// The whole of its side of the file as it was read for the comment, which its lines are
    /// followed from; none once it has been through a saved draft.
    pub read: Option<Arc<str>>,
    /// Its side of the file as last read since, and where its lines stand there; none until then.
    pub now: Option<(Arc<str>, Stands)>,
    /// The thread under it, oldest first.
    pub replies: Vec<Reply>,
}

impl Comment {
    /// Where its lines stand, as far as its file was read.
    pub fn stands(&self) -> Stands {
        let made = Stands::On { start: self.start, end: self.end, whole: true };
        self.now.as_ref().map_or(made, |(_, stands)| *stands)
    }

    /// Its side of the file reads `now`: find its lines there. Whether they stand elsewhere than
    /// they did. A removed line keeps its number where it is not found: `now` is then the old side
    /// of another base.
    pub fn follow(&mut self, now: &Arc<str>) -> bool {
        let (was, stands) = (self.stands(), crate::ferrite::stands(self, now));
        if self.side == Side::Old && !matches!(stands, Stands::On { whole: true, .. }) {
            return false;
        }
        if self.now.as_ref().is_none_or(|(text, _)| text != now) {
            self.now = Some((now.clone(), stands));
        }
        was != stands
    }

    /// The `path:start-end` (or `path:line`) location its lines stand at, with ` (removed)` when
    /// old-side. Lines that changed or went are said so, and no line is named as theirs.
    pub fn location(&self) -> String {
        const CHANGED: &str = "quoted lines have since changed or gone";
        let file = &self.file;
        let lines =
            |start, end| if start == end { format!("{start}") } else { format!("{start}-{end}") };
        let range = match self.stands() {
            Stands::On { start, end, whole: true } => format!("{file}:{}", lines(start, end)),
            Stands::On { start, end, whole: false } => {
                format!("{file}:{} (some of the {CHANGED})", lines(start, end))
            }
            Stands::Gone { after: 0 } => format!("{file} (the {CHANGED})"),
            Stands::Gone { after } => format!("{file}, after line {after} (the {CHANGED})"),
            Stands::About { start, end } => format!("{file}, about line {}", lines(start, end)),
        };
        match (self.side, &self.rev) {
            (Side::New, Rev::Worktree) => range,
            (Side::Old, Rev::Worktree) => format!("{range} (removed)"),
            (Side::New, Rev::Commit(pick)) => {
                let newest = crate::git::abbreviate_oid(&pick.newest);
                format!("{range} (as of commit {newest})")
            }
            (Side::Old, Rev::Commit(pick)) => {
                let oldest = crate::git::abbreviate_oid(&pick.oldest);
                format!("{range} (removed, as of commit {oldest}^)")
            }
        }
    }
}

/// The session's comments, each with an id never reused, so a reference never lands on another.
#[derive(Default, Debug)]
pub struct CommentStore {
    items: Vec<Comment>,
    ids: Vec<u64>,
    next_id: u64,
}

impl CommentStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &Comment> {
        self.items.iter()
    }

    pub fn get(&self, index: usize) -> Option<&Comment> {
        self.items.get(index)
    }

    /// Append a comment; returns its index.
    pub fn add(&mut self, comment: Comment) -> usize {
        self.items.push(comment);
        self.ids.push(self.next_id);
        self.next_id += 1;
        self.items.len() - 1
    }

    /// The worktree's `file` reads `now` on `side`: the comments on it stand where their lines do
    /// there. Whether any moved.
    pub fn follow(&mut self, file: &str, side: Side, now: &Arc<str>) -> bool {
        let on = |c: &&mut Comment| c.rev == Rev::Worktree && c.side == side && c.file == file;
        self.items.iter_mut().filter(on).fold(false, |moved, comment| comment.follow(now) || moved)
    }

    /// The id of the comment at `index`.
    pub fn id(&self, index: usize) -> Option<u64> {
        self.ids.get(index).copied()
    }

    /// The index of the comment with id `id`, while the store holds it.
    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.ids.iter().position(|&i| i == id)
    }

    /// Replace the text of the comment at `index`. Returns `false` if out of range.
    pub fn edit(&mut self, index: usize, text: String) -> bool {
        if let Some(c) = self.items.get_mut(index) {
            c.text = text;
            true
        } else {
            false
        }
    }

    /// Add a reply to the comment at `index`. Returns `false` if out of range.
    pub fn reply(&mut self, index: usize, reply: Reply) -> bool {
        match self.items.get_mut(index) {
            Some(comment) => {
                comment.replies.push(reply);
                true
            }
            None => false,
        }
    }

    /// Remove and return the comment at `index` (delete, or consume one on export).
    pub fn take(&mut self, index: usize) -> Option<Comment> {
        if index < self.items.len() {
            self.ids.remove(index);
            Some(self.items.remove(index))
        } else {
            None
        }
    }

    /// Remove and return every comment (consume-all on a successful export).
    pub fn take_all(&mut self) -> Vec<Comment> {
        self.ids.clear();
        std::mem::take(&mut self.items)
    }
}

#[cfg(test)]
mod tests {
    use super::{Comment, CommentStore, Rev, Scope, Side};

    fn comment(file: &str, start: u32, end: u32, text: &str) -> Comment {
        Comment {
            file: file.into(),
            side: Side::New,
            start,
            end,
            lines: "+x".into(),
            text: text.into(),
            diff_anchored: true,
            rev: Rev::Worktree,
            read: None,
            now: None,
            replies: Vec::new(),
        }
    }

    #[test]
    fn replies_join_their_comments_thread_in_order() {
        use super::{Author, Reply};
        let mut s = CommentStore::new();
        let i = s.add(comment("a.rs", 1, 1, "why?"));
        assert!(s.reply(i, Reply { author: Author::Other("bot".into()), text: "style".into() }));
        assert!(s.reply(i, Reply { author: Author::You, text: "fix it".into() }));
        assert!(!s.reply(9, Reply { author: Author::You, text: "x".into() }));
        let texts: Vec<&str> = s.get(i).unwrap().replies.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["style", "fix it"]);
    }

    #[test]
    fn scope_cycles_and_labels() {
        // The chip click cycles through all four scopes and wraps.
        assert_eq!(Scope::Uncommitted.cycle(), Scope::Branch);
        assert_eq!(Scope::Branch.cycle(), Scope::LastTurn);
        assert_eq!(Scope::LastTurn.cycle(), Scope::Commits);
        assert_eq!(Scope::Commits.cycle(), Scope::Uncommitted);
        assert_eq!(Scope::Uncommitted.label(), "uncommitted");
        assert_eq!(Scope::LastTurn.label(), "last turn");
        assert_eq!(Scope::Commits.label(), "commits");
        assert_eq!(Scope::Commits.name(), "commits");
    }

    #[test]
    fn a_pick_of_one_is_single() {
        let pick = super::CommitPick::single("abc");
        assert!(pick.is_single());
        assert!(!super::CommitPick { oldest: "a".into(), newest: "b".into() }.is_single());
    }

    #[test]
    fn location_formats_range_single_and_removed() {
        let mut c = comment("a.rs", 40, 52, "x");
        assert_eq!(c.location(), "a.rs:40-52");
        c.end = 40;
        assert_eq!(c.location(), "a.rs:40");
        c.side = Side::Old;
        assert_eq!(c.location(), "a.rs:40 (removed)");
        c.rev = Rev::Commit(super::CommitPick::single("0123456789"));
        assert_eq!(c.location(), "a.rs:40 (removed, as of commit 0123456^)");
        c.side = Side::New;
        assert_eq!(c.location(), "a.rs:40 (as of commit 0123456)");
    }

    #[test]
    fn a_removed_line_keeps_its_number_where_another_base_lacks_it() {
        let mut s = CommentStore::new();
        s.add(Comment {
            side: Side::Old,
            lines: "-b".into(),
            read: Some("a\nb\n".into()),
            ..comment("a.rs", 2, 2, "x")
        });
        assert!(!s.follow("a.rs", Side::Old, &"a\nc\n".into()));
        assert_eq!(s.get(0).unwrap().location(), "a.rs:2 (removed)");
        assert!(!s.follow("a.rs", Side::New, &"n\na\nb\n".into()), "the other side");
        assert!(s.follow("a.rs", Side::Old, &"n\na\nb\n".into()));
        assert_eq!(s.get(0).unwrap().location(), "a.rs:3 (removed)");
    }

    #[test]
    fn add_get_edit() {
        let mut s = CommentStore::new();
        let i = s.add(comment("a.rs", 1, 1, "first"));
        assert_eq!(s.len(), 1);
        assert_eq!(s.get(i).unwrap().text, "first");
        assert!(s.edit(i, "second".into()));
        assert_eq!(s.get(i).unwrap().text, "second");
        assert!(!s.edit(99, "nope".into()));
    }

    #[test]
    fn take_one_and_take_all_consume() {
        let mut s = CommentStore::new();
        s.add(comment("a.rs", 1, 1, "one"));
        s.add(comment("b.rs", 2, 2, "two"));
        let taken = s.take(0).unwrap();
        assert_eq!(taken.text, "one");
        assert_eq!(s.len(), 1);
        let rest = s.take_all();
        assert_eq!(rest.len(), 1);
        assert!(s.is_empty());
        assert!(s.take(0).is_none());
    }

    #[test]
    fn ids_are_never_reused_and_survive_an_edit() {
        let mut s = CommentStore::new();
        s.add(comment("a.rs", 1, 1, "one"));
        let two = s.add(comment("a.rs", 2, 2, "two"));
        let id = s.id(two).unwrap();
        s.take(0);
        assert_eq!(s.index_of(id), Some(0), "the list shifted, the id followed");
        s.edit(0, "edited".into());
        assert_eq!(s.id(0), Some(id));
        s.take_all();
        let three = s.add(comment("a.rs", 3, 3, "three"));
        assert_ne!(s.id(three), Some(id), "a fresh comment never takes an old id");
        assert_eq!(s.index_of(id), None);
    }
}
