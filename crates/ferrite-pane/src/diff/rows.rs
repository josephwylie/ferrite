//! What the diff view draws: the list, a file's row, a line on its gutter,
//! and the comments under it.

use ferrite_reviewr::diff::Row;
use ferrite_reviewr::model::Comment as ReviewComment;
use ferrite_ui::components::{self, ContextPress as _, IconSize, IconState, Tip as _};
use ferrite_ui::file_row::{file_row, FileRowState};
use ferrite_ui::icons;
use ferrite_ui::pointer::Pointer as _;
use ferrite_ui::theme::*;
use gpui::prelude::*;
use gpui::{
    div, list, px, rgb, AnyElement, ClickEvent, Context, Div, Entity, HighlightStyle, MouseButton, MouseDownEvent,
    MouseMoveEvent, ScrollWheelEvent, SharedString, StyledText,
};

use super::*;
use crate::pane::DiffKind;

/// A highlighted run of a line.
type Run = (Range<usize>, HighlightStyle);

/// The column a line is drawn in: the one there is, or a side of two.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Column {
    Only,
    Old,
    New,
}

impl DiffView {
    /// Where the code starts, past the gutter: its number, its sign.
    pub(super) fn code_left(&self) -> f32 {
        S6 + (self.gutter as f32 + DIFF_NUMBER_PAD_CELLS + DIFF_SIGN_CELLS) * self.grid.cell()
    }

    /// The files and their lines, only those in view laid out.
    pub(super) fn list(&self, cx: &mut Context<Self>) -> Div {
        div()
            .debug_selector(|| "diff-scroll".into())
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .font_family(FONT_CODE)
            .font_weight(W_CODE)
            .text_size(px(self.grid.size))
            .line_height(px(self.grid.line))
            .when(!self.wrap, |lines| {
                lines.on_scroll_wheel(cx.listener(|view, event: &ScrollWheelEvent, _, cx| {
                    let by = event.delta.pixel_delta(px(view.grid.line));
                    let by = if event.modifiers.shift && by.x == px(0.) { by.y } else { by.x };
                    view.scroll_sideways(f32::from(by), cx);
                }))
            })
            .child(list(self.scroll.clone(), cx.processor(|view, item, _, cx| view.child(item, cx))).size_full())
    }

    fn child(&self, item: usize, cx: &mut Context<Self>) -> AnyElement {
        match self.children.get(item) {
            Some(&Child::Line(at)) => match self.lines[at] {
                Line::File(index) => {
                    let file = self.file_line(at, index, cx);
                    self.over_hung(file, [Some(at), None], cx)
                }
                Line::Row { file, .. } => self.row_line(at, file, cx),
            },
            Some(&Child::Pair { old, new }) => self.pair(old, new, cx),
            Some(&Child::Notice(file)) => self.notice_line(file),
            Some(&Child::Markdown(file)) => self.markdown_block(file),
            None => div().into_any_element(),
        }
    }

    /// An id unique in the window for one of this diff's controls, though
    /// several may be drawn: its hover is its own.
    fn control_id(&self, name: String, cx: &Context<Self>) -> SharedString {
        format!("diff-{}-{name}", cx.entity_id()).into()
    }

    /// File `index`'s row at line `at` (`.frow`): its fold's chevron, its
    /// name and folder (a rename's old name after them), what it adds up
    /// to, and under the pointer its doors; a press opens or folds it.
    fn file_line(&self, at: usize, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let file = &self.files[index];
        let open = self.is_open(index);
        let reviewed = self.is_reviewed(file);
        let state = if self.focused && self.selection.is_some_and(|picked| picked.contains(at)) {
            FileRowState::Picked
        } else if open {
            FileRowState::Open
        } else {
            FileRowState::Rest
        };
        let (dir, name) = file.path().rsplit_once('/').unwrap_or(("", file.path()));
        let previous = file.diff.previous_path.as_deref().map(|previous| {
            let name = previous.rsplit('/').next().unwrap_or(previous);
            SharedString::from(format!("\u{2190} {name}"))
        });
        let id = self.control_id(format!("file-{index}"), cx);
        // The doors show while the row is under the pointer.
        let lit = ferrite_ui::motion::hover_t(&ferrite_ui::pointer::hover_key(&id.clone().into())) > 0.0;
        let mut parts = vec![
            components::fold_chevron(SharedString::from(format!("{id}-fold")), open, ICON_SM, state.ink())
                .into_any_element(),
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .gap(px(S4))
                .overflow_hidden()
                .whitespace_nowrap()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .when(reviewed, |name| name.text_color(rgb(TEXT_3)))
                        .child(SharedString::from(name.to_string())),
                )
                .children(previous.map(|previous| div().flex_shrink_0().text_color(rgb(TEXT_3)).child(previous)))
                .child(
                    // The folder gives way before the name does.
                    div()
                        .flex_shrink(1_000.)
                        .min_w_0()
                        .truncate()
                        .text_color(rgb(TEXT_3))
                        .child(SharedString::from(dir.to_string())),
                )
                .into_any_element(),
        ];
        // A file opened whole counts nothing.
        if file.changed.is_some() {
            let count = |ink: u32, count: String| {
                components::tabular(div().flex_shrink_0().text_color(rgb(ink))).child(count).into_any_element()
            };
            if file.additions > 0 {
                parts.push(count(OK, format!("+{}", file.additions)));
            }
            if file.deletions > 0 {
                parts.push(count(DANGER, format!("\u{2212}{}", file.deletions)));
            }
            parts.push(self.file_doors(index, cx).when(!lit, |doors| doors.hidden()).into_any_element());
        }
        file_row(id, state, parts, cx)
            .debug_selector(move || format!("diff-file-{index}"))
            .on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                window.focus(&view.focus, cx);
                view.toggle_file(index, cx);
            }))
            .into_any_element()
    }

    /// File `index`'s doors: its stage, its reviewed mark, and `↗`.
    fn file_doors(&self, index: usize, cx: &mut Context<Self>) -> Div {
        let file = &self.files[index];
        let (staged, reviewed) = (file.staged, self.is_reviewed(file));
        let (stage_path, open_path) = (file.path().to_string(), file.path().to_string());
        let door = |name: &'static str, glyph: &'static str, tip: &'static str, done: bool, cx: &Context<Self>| {
            let state = if done { IconState::Done } else { IconState::Plain };
            components::icon_button_as(
                self.control_id(format!("{name}-{index}"), cx),
                glyph,
                IconSize::Inline,
                tip,
                state,
                cx,
            )
            .debug_selector(move || format!("diff-{name}-{index}"))
            .tip(tip)
        };
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(S1))
            .when(self.doors.stage, |doors| {
                let (glyph, tip) = if staged { (icons::CHECK, "Unstage") } else { (icons::PLUS, "Stage") };
                doors.child(door("stage", glyph, tip, staged, cx).on_click(cx.listener(
                    move |_, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        cx.emit(DiffEvent::Stage { path: stage_path.clone(), stage: !staged });
                    },
                )))
            })
            .child({
                let (glyph, tip) = if reviewed {
                    (icons::CHECK_CIRCLE, "Mark as not reviewed")
                } else {
                    (icons::CIRCLE_DASHED, "Mark as reviewed")
                };
                door("reviewed", glyph, tip, reviewed, cx).on_click(cx.listener(
                    move |view, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        view.toggle_reviewed(index, cx);
                    },
                ))
            })
            .when(self.doors.open, |doors| {
                doors.child(door("open", icons::EXTERNAL, "Open file", false, cx).on_click(cx.listener(
                    move |_, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        cx.emit(DiffEvent::Open { path: open_path.clone() });
                    },
                )))
            })
    }

    /// `row`'s code cut at its indent, with its colours, its changed words
    /// and the find's occurrences on it, inked for the selection's ground
    /// when `picked`.
    fn code(&self, at: usize, file: &DiffFile, row: &Row, kind: DiffKind, picked: bool) -> (usize, String, Vec<Run>) {
        let text = row.text();
        let ink = file
            .ink(row)
            .iter()
            .filter(|(range, _)| text.is_char_boundary(range.start) && text.is_char_boundary(range.end))
            .map(|(range, class)| (range.clone(), crate::rich::syntax_style(*class)))
            .collect();
        let ink = if picked { find::over_highlight(ink, 0..text.len()) } else { ink };
        let hue = if kind == DiffKind::Removed { DANGER } else { OK };
        let words: Vec<(Range<usize>, Paint)> =
            row.emphasis().iter().map(|chars| (bytes(&text, *chars), mix(hue, DIFF_WORD_ALPHA))).collect();
        let runs = find::washed(ink, &words);
        let runs = find::washed(runs, &self.found_in(at, &text));
        hang(&text, runs)
    }

    /// Line `at`'s find occurrences.
    fn found_in(&self, at: usize, text: &str) -> Vec<(Range<usize>, Paint)> {
        let Some(find) = &self.find else {
            return Vec::new();
        };
        let active = find.active().filter(|hit| hit.unit == at);
        find.query()
            .matches(text)
            .into_iter()
            .enumerate()
            .map(|(ordinal, range)| {
                let strong = active.is_some_and(|hit| hit.ordinal == ordinal);
                (range, if strong { FIND_ACTIVE_WASH } else { FIND_MARK })
            })
            .collect()
    }

    /// The row at line `at`, of file `index`: split, an unchanged line
    /// stands on both sides.
    fn row_line(&self, at: usize, index: usize, cx: &mut Context<Self>) -> AnyElement {
        if self.split && self.row_of(at).is_some_and(Row::is_content) {
            return self.pair(Some(at), Some(at), cx);
        }
        let cells = self.cells(at, index, Column::Only, cx);
        self.over_hung(cells, [Some(at), None], cx)
    }

    /// The old side's line beside the new side's, either of them blank, and
    /// under both what hangs off them.
    fn pair(&self, old: Option<usize>, new: Option<usize>, cx: &mut Context<Self>) -> AnyElement {
        let half = |at: Option<usize>, column: Column, cx: &mut Context<Self>| {
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .when(column == Column::New, |half| half.border_l_1().border_color(LINE))
                .children(at.map(|at| self.cells(at, self.lines[at].file(), column, cx)))
        };
        let halves = div()
            .flex()
            .w_full()
            .child(half(old, Column::Old, cx))
            .child(half(new, Column::New, cx));
        self.over_hung(halves.into_any_element(), [old.filter(|_| old != new), new], cx)
    }

    /// `drawn` over what hangs under the `lines` it draws: the comments that
    /// end on each, and the open field.
    fn over_hung(&self, drawn: AnyElement, lines: [Option<usize>; 2], cx: &mut Context<Self>) -> AnyElement {
        let mut stack = div().flex().flex_col().w_full().child(drawn);
        for at in lines.into_iter().flatten() {
            for (id, comment) in self.comments_at(at) {
                stack = stack.child(self.comment_card(*id, comment, cx));
            }
            if let Some(writing) = self.writing.as_ref().filter(|_| self.field_under(at)) {
                stack = stack.child(self.editor_card(writing.field.clone(), cx));
            }
        }
        stack.into_any_element()
    }

    /// Line `at`, of file `index`, in `column` (`.diff > div`): its gutter
    /// and its code, washed added or removed.
    fn cells(&self, at: usize, index: usize, column: Column, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.row_of(at) else {
            return div().into_any_element();
        };
        let file = &self.files[index];
        let selection = self.selection.filter(|_| self.focused);
        let picked = selection.is_some_and(|picked| picked.contains(at));
        let last_picked = selection.is_some_and(|picked| picked.last() == at);
        let kind = match row {
            Row::Insertion { .. } => DiffKind::Added,
            Row::Deletion { .. } => DiffKind::Removed,
            _ => DiffKind::Context,
        };
        let paint = kind.paint();
        let cell = self.grid.cell();
        let number = match row {
            Row::Fold { .. } => None,
            row if column == Column::Old => row.old_no(),
            row => row.new_no().or(row.old_no()),
        };
        let code: AnyElement = if let Row::Fold { lines } = row {
            let hidden = lines.len();
            div()
                .text_color(rgb(TEXT_3))
                .child(format!("\u{22ef} {hidden} line{}", if hidden == 1 { "" } else { "s" }))
                .into_any_element()
        } else {
            // The line's own indent stands as padding, so a wrapped line's
            // rest hangs under its code rather than the gutter.
            let (indent, code, runs) = self.code(at, file, row, kind, picked);
            div()
                .pl(px(indent as f32 * cell))
                .child(StyledText::new(SharedString::from(code)).with_highlights(runs))
                .into_any_element()
        };
        let code = if self.wrap {
            div().flex_1().min_w_0().whitespace_normal().child(code)
        } else {
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(div().flex().ml(px(-self.sideways)).child(div().flex_none().child(code)))
        };
        let ordinal = at - self.file_lines[index].map_or(0, |head| head + 1);
        let this = cx.entity();
        div()
            .id((if column == Column::Old { "diff-old" } else { "diff-line" }, at))
            .debug_selector(move || {
                let side = if column == Column::Old { "old" } else { "row" };
                format!("diff-{side}-{index}-{ordinal}")
            })
            .relative()
            .w_full()
            .cursor_pointer()
            .when_some(paint.wash, |line, wash| line.bg(wash))
            .when(!row.is_content(), |line| line.hover_row(self.control_id(format!("fold-{at}"), cx)))
            .child(
                // The pick lays the selection over the wash, so a picked
                // run still reads added or removed.
                div()
                    .flex()
                    .w_full()
                    .min_h(px(self.grid.line))
                    .px(px(S6))
                    .when(picked, |cells| cells.bg(SEL))
                    .text_color(rgb(paint.code_color))
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px((self.gutter as f32 + DIFF_NUMBER_PAD_CELLS) * cell))
                            .pr(px(DIFF_NUMBER_PAD_CELLS * cell))
                            .text_right()
                            .text_color(rgb(paint.number_color))
                            .children(number.map(|number| number.to_string())),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(DIFF_SIGN_CELLS * cell))
                            .text_color(rgb(paint.sign_color))
                            .child(paint.sign),
                    )
                    .child(code),
            )
            .when(
                last_picked
                    && (column != Column::Old || row.new_no().is_none())
                    && self.writing.is_none() && self.composer.is_some() && row.is_content(),
                |line| line.child(self.comment_door(at, cx)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, event: &MouseDownEvent, window, cx| {
                    window.focus(&view.focus, cx);
                    if view.row_of(at).is_some_and(Row::is_content) {
                        view.pick(at, event.modifiers.shift, cx);
                        view.dragging = true;
                    } else {
                        view.unfold(at, cx);
                    }
                }),
            )
            .on_mouse_move(cx.listener(move |view, event: &MouseMoveEvent, _, cx| {
                if view.dragging && event.dragging() {
                    view.pick(at, true, cx);
                }
            }))
            // A right-click keeps a pick that holds the line, else picks it.
            .context_press(move |position, window, cx| {
                this.update(cx, |view, cx| {
                    window.focus(&view.focus, cx);
                    if !view.selection.is_some_and(|picked| picked.contains(at)) {
                        view.pick(at, false, cx);
                    }
                    cx.emit(DiffEvent::Menu { at: position, line: at });
                })
            })
            .into_any_element()
    }

    /// The pick's button, at the end of its last line `at`.
    fn comment_door(&self, at: usize, cx: &mut Context<Self>) -> Div {
        div()
            .absolute()
            .top_0()
            .right(px(S2))
            .h(px(self.grid.line))
            .flex()
            .items_center()
            .child(
                components::icon_button(
                    self.control_id(format!("comment-{at}"), cx),
                    icons::MESSAGE_CIRCLE,
                    IconSize::Inline,
                    "Comment",
                    cx,
                )
                .debug_selector(|| "diff-add-comment".into())
                .tip_with_key("Comment", components::bound_chord_in("review::Comment", Some(KEY_CONTEXT)))
                .on_click(cx.listener(|view, _: &ClickEvent, window, cx| view.act_on_pick(window, cx))),
            )
    }

    /// A comment's card under the line it ends on (`.cmt`): its words, and
    /// a `×` that takes it, by `id`, off the Composer's shelf.
    fn comment_card(&self, id: u64, comment: &ReviewComment, cx: &mut Context<Self>) -> AnyElement {
        comment_shell()
            .debug_selector(|| "diff-comment".into())
            .child(div().flex_1().min_w_0().child(SharedString::from(comment.text.clone())))
            .child(hung(
                card_door(self.control_id(format!("uncomment-{id}"), cx), icons::CLOSE, "Remove the comment", cx)
                    .debug_selector(|| "diff-uncomment".into())
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| view.remove_comment(id, cx))),
            ))
            .into_any_element()
    }

    /// The comment being written, in a comment's card: the field, then its
    /// add and its cancel.
    pub(super) fn editor_card(&self, editor: Entity<Composer>, cx: &mut Context<Self>) -> AnyElement {
        let bound = |action| components::bound_chord_in(action, Some("ReviewComment"));
        comment_shell()
            .debug_selector(|| "diff-comment-field".into())
            .child(ferrite_ui::field::hinted(editor.clone(), "Add a comment", editor.read(cx).text().is_empty()))
            .child(hung(
                card_door(self.control_id("comment-save".into(), cx), icons::CHECK, "Add the comment", cx)
                    .debug_selector(|| "diff-comment-save".into())
                    .tip_with_key("Add the comment", bound("review::SaveComment"))
                    .on_click(cx.listener(|view, _: &ClickEvent, window, cx| view.save(window, cx))),
            ))
            .child(hung(
                card_door(self.control_id("comment-cancel".into(), cx), icons::CLOSE, "Cancel", cx)
                    .debug_selector(|| "diff-comment-cancel".into())
                    .tip_with_key("Cancel", bound("review::CancelComment"))
                    .on_click(cx.listener(|view, _: &ClickEvent, window, cx| view.close_editor(window, cx))),
            ))
            .into_any_element()
    }

    /// An open file with no rows to show: why, on the code's line.
    fn notice_line(&self, index: usize) -> AnyElement {
        use ferrite_reviewr::diff::Notice;
        let message = match self.files[index].notice() {
            Some(Notice::Binary) => "Binary file",
            Some(Notice::TooLarge) => "File too large to show",
            Some(Notice::Unreadable) => "Couldn't read this file",
            None => "No lines changed",
        };
        div()
            .debug_selector(move || format!("diff-notice-{index}"))
            .min_h(px(self.grid.line))
            .px(px(S6))
            .text_color(rgb(TEXT_3))
            .child(message)
            .into_any_element()
    }

    /// An open Markdown file's new side, rendered.
    fn markdown_block(&self, index: usize) -> AnyElement {
        let file = &self.files[index];
        div()
            .debug_selector(move || format!("diff-markdown-{index}"))
            .px(px(S6))
            .pb(px(S4))
            .font_family(FONT_UI)
            .text_size(px(T_MD))
            .line_height(px(LH_TX))
            .child(crate::rich::Markdown::new(
                format!("diff-markdown-{}", file.path()),
                file.side(Side::New).map(|text| text.to_string()).unwrap_or_default(),
                self.rich.clone(),
            ))
            .into_any_element()
    }
}

/// A comment's card (`.cmt`): `FLOAT` in a `LINE_2` ring at `R_CTL`, hung
/// `COMMENT_INDENT` in from the diff's edge and `S6` from its right, `S2`
/// above and below, its words on `LH_COMMENT`.
fn comment_shell() -> Div {
    div()
        .relative()
        .flex()
        .items_start()
        .gap(px(S4))
        .my(px(S2))
        .ml(px(COMMENT_INDENT))
        .mr(px(S6))
        .px(px(S6))
        .rounded(px(R_CTL))
        .bg(rgb(FLOAT))
        .child(components::outer_ring(R_CTL, LINE_2))
        .font_family(FONT_UI)
        .text_size(px(T_MD))
        .line_height(px(LH_COMMENT))
        .font_weight(W_BODY)
        .text_color(rgb(TEXT))
        .whitespace_normal()
}

/// A comment card's door (`.cmt`'s `×`): the shared icon frame at
/// `IconSize::Inline`, its mark in the card's own `TEXT`, as the prototype
/// draws it.
fn card_door(
    id: SharedString,
    glyph: &'static str,
    label: &'static str,
    cx: &App,
) -> gpui::component::button::Button {
    components::icon_frame(id, IconSize::Inline, label, IconState::Plain, cx, move |_| {
        icons::icon(glyph, ICON_SM, TEXT).into_any_element()
    })
}

/// A door hung at the middle of the card's first line, in its mark's
/// `ICON_SM` width, the button around it hanging past the slot so the card
/// keeps its line.
fn hung(door: impl IntoElement) -> Div {
    let past = |slot: f32| px((slot - CTL_XS) / 2.0);
    div()
        .relative()
        .flex_shrink_0()
        .w(px(ICON_SM))
        .h(px(LH_COMMENT))
        .child(div().absolute().top(past(LH_COMMENT)).left(past(ICON_SM)).child(door))
}

/// A diff line cut at its indent: the indent's width in cells (a tab four),
/// the code after it, and its runs moved to match (a run over the indent
/// alone is dropped).
pub(super) fn hang(text: &str, runs: Vec<Run>) -> (usize, String, Vec<Run>) {
    let code = text.trim_start_matches([' ', '\t']);
    let cut = text.len() - code.len();
    let cells = text[..cut].chars().map(|c| if c == '\t' { 4 } else { 1 }).sum();
    let runs = runs
        .into_iter()
        .filter_map(|(range, style)| {
            let start = range.start.max(cut);
            (range.end > start).then(|| (start - cut..range.end - cut, style))
        })
        .collect();
    (cells, code.to_string(), runs)
}
