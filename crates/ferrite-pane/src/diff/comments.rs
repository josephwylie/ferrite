//! The diff's comments: the one being written, and where each hangs.
//!
//! A comment is about the lines it was opened on: its file, its side, their
//! numbers and their text are fixed as its field opens. Where it stands is
//! found again from what those lines say (`reviewr::stands`): it hangs there
//! after every layout, and is sent as there (`follow_files`), so lines that
//! come in above it move it along. The field, whose words are nowhere else
//! yet, is always drawn: under its file's row while its lines are not shown,
//! and over the list while its file is not (`field_alone` for a host that
//! shows no list).

use ferrite_reviewr::model::Comment as ReviewComment;

use gpui::{rgb, SharedString};

use super::*;

/// A comment being written: what it is about, its words still to come, and
/// the field they are typed in.
pub(super) struct Writing {
    about: ReviewComment,
    pub(super) field: Entity<Composer>,
}

/// Where the comments hang in the lines as laid out.
#[derive(Default)]
pub(super) struct Hung {
    /// The Composer's comments, each with its id, that this was worked out
    /// for; `None` to work it out again.
    of: Option<Vec<(u64, ReviewComment)>>,
    /// The comments under each line, by their place in `of`.
    at: HashMap<usize, Vec<usize>>,
    /// The line the field is under, if there is one for it.
    field: Option<usize>,
}

/// `diff`'s open comment field by itself, for a host with no diff to draw.
pub fn field_alone(diff: &Entity<DiffView>, cx: &mut App) -> Option<Div> {
    let field = diff.update(cx, |diff, cx| diff.adrift_field(cx))?;
    Some(keyed(div(), diff, cx).flex_shrink_0().child(field))
}

impl DiffView {
    /// `c` or ⏎: open or fold the picked file, open the picked fold, or
    /// comment on the picked rows — the first, when nothing is picked. Words
    /// already in a field are not left for another: the keyboard goes back
    /// to them.
    pub fn act_on_pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection.is_none() {
            self.selection = self.first_content().map(Selection::at);
        }
        let Some(selection) = self.selection else {
            return;
        };
        if selection.anchor == selection.head {
            match self.lines[selection.head] {
                Line::File(index) => return self.toggle_file(index, cx),
                Line::Row { .. } if !self.row_of(selection.head).is_some_and(Row::is_content) => {
                    return self.unfold(selection.head, cx);
                }
                Line::Row { .. } => {}
            }
        }
        if self.composer.is_none() {
            return;
        }
        if let Some(writing) = self.writing.as_ref().filter(|it| !it.field.read(cx).text().trim().is_empty()) {
            window.focus(&writing.field.focus_handle(cx), cx);
            if let Some(at) = self.hung.field {
                self.scroll_to(at);
            }
            return cx.notify();
        }
        let Some(about) = self.about_pick(selection) else {
            return;
        };
        let field = cx.new(Composer::new);
        field.update(cx, |field, cx| field.set_role(Role::Field(Some("ReviewComment")), cx));
        // Its hint shows while it is empty: draw again as that turns.
        let empty = std::cell::Cell::new(true);
        cx.subscribe(&field, move |_, field, _: &Edited, cx| {
            if empty.replace(field.read(cx).text().is_empty()) != empty.get() {
                cx.notify();
            }
        })
        .detach();
        window.focus(&field.focus_handle(cx), cx);
        self.writing = Some(Writing { about, field });
        self.hung.of = None;
        cx.notify();
    }

    /// A comment on `picked`'s rows, with no words yet.
    fn about_pick(&self, picked: Selection) -> Option<ReviewComment> {
        let (side, start, end, lines) = reviewr::anchor(&self.picked()?)?;
        let file = &self.files[self.lines[picked.first()].file()];
        Some(ReviewComment {
            file: file.path().to_string(),
            side,
            start,
            end,
            lines,
            text: String::new(),
            diff_anchored: file.changed.is_some(),
            rev: self.rev.clone(),
            read: file.side(side).cloned(),
            now: None,
            replies: Vec::new(),
        })
    }

    pub fn close_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.writing = None;
        self.hung.of = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// ⏎ in the field: the comment joins the Composer's shelf. Blank words
    /// add nothing; the field closes either way.
    pub fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(writing), Some(composer)) = (&self.writing, &self.composer) else {
            return;
        };
        let text = writing.field.read(cx).text().trim().to_string();
        if !text.is_empty() {
            let comment = ReviewComment { text, ..writing.about.clone() };
            composer.update(cx, |composer, cx| composer.add_review_comment(comment, cx));
        }
        self.close_editor(window, cx);
    }

    /// The files were read again: the comments on the worktree's, and the one
    /// being written, stand where their lines do now.
    pub(super) fn follow_files(&mut self, cx: &mut Context<Self>) {
        if self.rev != Rev::Worktree {
            return;
        }
        for file in &self.files {
            for side in [Side::New, Side::Old] {
                let Some(now) = file.side(side) else {
                    continue;
                };
                if let Some(Writing { about, .. }) = &mut self.writing {
                    if about.rev == Rev::Worktree && about.side == side && about.file == file.path() {
                        about.follow(now);
                    }
                }
                if let Some(composer) = &self.composer {
                    composer.update(cx, |composer, cx| composer.follow_review(file.path(), side, now, cx));
                }
            }
        }
    }

    /// Find where the comments and the field hang, where that is not known.
    pub(super) fn hang_comments(&mut self, cx: &App) {
        let store = self.composer.as_ref().map(|composer| composer.read(cx).review_comments());
        let comments = || {
            let store = store.into_iter();
            store.flat_map(|store| store.iter().enumerate().filter_map(move |(at, comment)| Some((store.id(at)?, comment))))
        };
        if self.hung.of.as_ref().is_some_and(|of| of.iter().map(|(id, comment)| (*id, comment)).eq(comments())) {
            return;
        }
        let of: Vec<_> = comments().map(|(id, comment)| (id, comment.clone())).collect();
        let mut at = HashMap::<usize, Vec<usize>>::new();
        for (index, (_, comment)) in of.iter().enumerate() {
            if let Some(line) = self.file_of(comment).and_then(|file| self.last_line_of(comment, file)) {
                at.entry(line).or_default().push(index);
            }
        }
        let field = self.writing.as_ref().and_then(|Writing { about, .. }| {
            let file = self.file_of(about)?;
            self.last_line_of(about, file).or(self.file_lines[file])
        });
        self.hung = Hung { of: Some(of), at, field };
    }

    /// The file `comment` was made on, where this diff shows it.
    fn file_of(&self, comment: &ReviewComment) -> Option<usize> {
        self.files.iter().position(|file| {
            comment.file == file.path()
                && comment.diff_anchored == file.changed.is_some()
                && comment.rev == self.rev
        })
    }

    /// The last of `comment`'s lines in file `index`: its row, else the fold
    /// it is in, else the row before it. None in a file that shows no rows.
    fn last_line_of(&self, comment: &ReviewComment, index: usize) -> Option<usize> {
        let end = reviewr::stands(comment, self.files[index].side(comment.side)?).last();
        let head = self.file_lines[index]?;
        (head + 1..self.lines.len())
            .take_while(|at| self.lines[*at].file() == index)
            .filter(|at| {
                let row = self.row_of(*at).map(|row| match row {
                    Row::Fold { lines } => lines.first().unwrap_or(row),
                    row => row,
                });
                let number = row.and_then(|row| match comment.side {
                    Side::New => row.new_no(),
                    Side::Old => row.old_no(),
                });
                number.is_some_and(|number| number <= end)
            })
            .last()
    }

    /// Whether the field is under line `at`.
    pub(super) fn field_under(&self, at: usize) -> bool {
        self.writing.is_some() && self.hung.field == Some(at)
    }

    /// Whether a comment is being written that has no line to be under.
    pub(super) fn adrift(&self) -> bool {
        self.writing.is_some() && self.hung.field.is_none()
    }

    /// The field with no line over it, so it says where it belongs.
    pub(super) fn adrift_field(&self, cx: &mut Context<Self>) -> Option<Div> {
        let Writing { about, field } = self.writing.as_ref()?;
        let place = about.location();
        let place = place.rsplit('/').next().unwrap_or(&place).to_string();
        Some(
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .py(px(S2))
                .child(
                    div()
                        .debug_selector(|| "diff-comment-place".into())
                        .px(px(S6))
                        .font_family(FONT_CODE)
                        .text_size(px(T_SM))
                        .text_color(rgb(TEXT_3))
                        .child(SharedString::from(place)),
                )
                .child(self.editor_card(field.clone(), cx)),
        )
    }

    /// The comments hanging under line `at`, with their ids: those made on
    /// this diff, or on this file where it is open whole.
    pub(super) fn comments_at(&self, at: usize) -> impl DoubleEndedIterator<Item = &(u64, ReviewComment)> {
        let hung = self.hung.at.get(&at).into_iter().flatten();
        hung.filter_map(|index| self.hung.of.as_ref()?.get(*index))
    }

    /// ⌫: the latest comment hanging under the pick's last row leaves the
    /// Composer's shelf.
    pub fn uncomment(&mut self, cx: &mut Context<Self>) {
        self.hang_comments(cx);
        let Some(selection) = self.selection else {
            return;
        };
        let latest = self.comments_at(selection.last()).next_back().map(|(id, _)| *id);
        if let Some(id) = latest {
            self.remove_comment(id, cx);
        }
    }

    pub(super) fn remove_comment(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(composer) = &self.composer {
            composer.update(cx, |composer, cx| composer.remove_review_comment(id, cx));
        }
        cx.notify();
    }
}
