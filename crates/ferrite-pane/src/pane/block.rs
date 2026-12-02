//! A block's row body: the reading grid, prose, code and the row each
//! kind of block draws.

use super::*;
use super::prompt::{prompt_row, wake_row, PromptFace};
use super::tools::{activity_note, disclosure_parts, edge_cut, render_tool, thought_label, Disclosure, DISCLOSURE_ROW};
use super::turn_end::{notice_line, separators, turn_end};

/// The grid a transcript row is set on (the WP-A grammar in `theme.rs`):
/// the reading size, its 1.5x line and its cell. The transcript list sets
/// the size and the line once; rows read the numbers for their gutters,
/// elbows and folds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub size: f32,
    pub line: f32,
}

impl Grid {
    /// A Solo transcript's grid (and a reader's, a review's): the reading
    /// size on its line.
    pub fn of(reading: ferrite_core::settings::ReadingSize) -> Self {
        Self::sized(theme::answer_text_size(reading))
    }

    /// The grid of a Solo (`solo`) or a side chat's transcript
    /// (`theme::tx_size`).
    pub fn pane(reading: ferrite_core::settings::ReadingSize, solo: bool) -> Self {
        Self::sized(theme::tx_size(reading, solo))
    }

    fn sized(size: f32) -> Self {
        Self {
            size,
            line: theme::prose_line_height(size),
        }
    }

    /// The grid a diff or a code fence inside this one is set on:
    /// `TX_BLOCK_STEP` smaller.
    pub fn block(self) -> Self {
        Self::sized(self.size - theme::TX_BLOCK_STEP)
    }

    /// The grid activity's words are set on (a call line, a group's
    /// summary, their trails): the block size on this grid's line, so the
    /// agent's work recedes beside its prose and keeps the rows' rhythm.
    pub(crate) fn activity(self) -> Self {
        Self {
            size: self.block().size,
            line: self.line,
        }
    }

    /// One cell of the grid.
    pub fn cell(self) -> f32 {
        theme::tx_cell(self.size)
    }

    /// The 2-cell glyph gutter.
    pub(crate) fn gutter(self) -> f32 {
        theme::tx_gutter(self.size)
    }

    /// Half a line, whole pixels.
    pub fn half(self) -> f32 {
        theme::tx_half(self.line)
    }
}

/// A row's leading mark (`❯ ✻`, typed; `∴`, drawn): centred on the row's
/// first line, its words a small gap after it.
pub(crate) fn mark_gutter(grid: Grid, mark: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .h(px(grid.line))
        .mr(px(theme::S4))
        .child(mark)
}

/// Something literal laid out on the grid's cells (a call's failure, its
/// open body, a diff): Geist Mono whatever face the transcript reads in.
pub(crate) fn on_cells(row: Div) -> Div {
    row.font_family(theme::FONT_CODE)
}

/// A row on the column's edge, as every row's words are.
pub(super) fn content_row(_grid: Grid) -> Div {
    div().flex().items_start().w_full().min_w_0()
}

/// Everything one transcript row reads besides its block: the selection its
/// runs register with, the preview host, the grid, and the Session's skills.
pub(crate) struct RowCx<'a> {
    pub selection: &'a TextRuns,
    pub preview: &'a crate::preview::Preview,
    pub grid: Grid,
    /// The Session's skills: a prompt's `/name` that names one is blue.
    pub skills: &'a [ferrite_core::SessionCommand],
}

impl RowCx<'_> {
    pub(super) fn grid(&self) -> Grid {
        self.grid
    }
}

/// A tool row's disclosure state: whether its details (its output fold,
/// its diffs) are open, whether it stands in a group's list, the keyboard's
/// target and toggle, and when it began.
pub(crate) struct ToolCx {
    pub expanded: bool,
    pub grouped: bool,
    pub disclosure: Option<Disclosure>,
    /// Its work running in the background: `View live output ▸`, pressed
    /// to open the Background tasks pane (`working::background_link`).
    pub live: Option<AnyElement>,
    /// Its block's stamp (`Block::at`): the row's hover time.
    pub at: Option<String>,
}

/// One Block as a transcript row, in the terminal grammar of `theme.rs`'s
/// WP-A section: a mark in the 2-cell gutter, the content after it. Rows own
/// no spacing; the list gives each row its gap from the gap table.
///
/// Every text run routes through the selection overlay (#27) — that is what
/// makes it selectable and copyable; the marks, elbows, trails, the `$` and
/// the diff numbers around the runs are chrome, and stay plain. Anything a
/// row registers is mirrored by its `pane/text.rs` collector.
pub(crate) fn render_block(
    block: &Block,
    row_cx: &RowCx,
    expanded: bool,
    live: bool,
    disclosure: Option<Disclosure>,
) -> AnyElement {
    let grid = row_cx.grid();
    let selection = row_cx.selection;
    let row = div().w_full().min_w_0().flex_shrink_0();
    match &block.body {
        // A visual's row owns a live page, so the transcript's `Shelf`
        // draws it, a wrap-up's steps are presses the transcript wires
        // (`TranscriptView::render_row`), and a kept plan draws no row
        // (`rows::draws_nothing`): none reaches here.
        Body::Visual(_) | Body::WrapUp(_) | Body::Plan(_) => row.into_any_element(),
        Body::Prompt(text) => match &block.wake {
            Some(wake) => wake_row(block, wake, text, row_cx, expanded, disclosure),
            None => prompt_row(block, text, row_cx, PromptFace::default(), None),
        },
        // Fallback prose (a block with no Markdown source) reads as the
        // answer does, on the content column.
        Body::Paragraph { spans } => row
            .child(
                content_row(grid).text_color(rgb(TEXT)).child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(prose(block.id, spans, selection)),
                ),
            )
            .into_any_element(),
        Body::Heading { spans, .. } => row
            .child(
                content_row(grid)
                    .font_weight(theme::W_STRONG)
                    .text_color(rgb(TEXT))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(prose(block.id, spans, selection)),
                    ),
            )
            .into_any_element(),
        // A fallback list item: a dim `•` hanging in two cells, its text
        // after it.
        Body::Bullet { spans } => row
            .child(
                content_row(grid)
                    .text_color(rgb(TEXT))
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(2.0 * grid.cell()))
                            .text_color(rgb(TEXT_2))
                            .child("\u{2022}"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(prose(block.id, spans, selection)),
                    ),
            )
            .into_any_element(),
        // A blank thought from an older log (redacted thinking, before the
        // fold learned to drop it) draws nothing — not even its margin.
        Body::Thinking(thought) if thought.trim().is_empty() => div().into_any_element(),
        // A thought (T3's): the brain, the thought flattened to one line
        // and cut, always with its chevron. Open, the row reads `Thinking`
        // while it is `live`, then `Thought` (`thought_label`), and the whole thought stands under it past the icon gutter, at
        // full ink, at most `THOUGHT_BODY_MAX_H` tall and scrolling in
        // itself.
        Body::Thinking(thought) => {
            let (overlay, _, targeted) = disclosure_parts(disclosure);
            let label = thought_label(thought, expanded, live);
            let header = work_row::work_row(work_row::WorkRow {
                key: SharedString::from(format!("reasoning-row-{:?}", block.id)),
                icon: ferrite_core::transcript::tools::ToolIcon::Brain,
                failed: false,
                error: false,
                label: div()
                    .debug_selector(|| "reasoning-summary".into())
                    .min_w_0()
                    .truncate()
                    .child(label)
                    .into_any_element(),
                ink: work_row::tool_ink(),
                at: block.at.clone(),
                slot: work_row::Slot::Chevron { open: expanded },
                listed: false,
                press: overlay,
            })
            .group(DISCLOSURE_ROW);
            let header = Disclosure::ground(targeted, header);
            let body = expanded.then(|| {
                div()
                    .id(SharedString::from(format!("reasoning-body-{:?}", block.id)))
                    .debug_selector(|| "reasoning-body".into())
                    .ml(px(theme::WORK_DETAIL_INDENT))
                    .px(px(theme::S1))
                    .py(px(theme::S2))
                    .max_h(px(theme::THOUGHT_BODY_MAX_H))
                    .overflow_y_scroll()
                    .text_color(rgb(TEXT))
                    .child(selection.markdown(block.id, thought.trim().to_owned()))
            });
            row.child(header).children(body).into_any_element()
        }
        // A notice: an update's work row (T3's), its words `TEXT` at
        // `WORK_UPDATE_ALPHA`, cut at the column's edge with the whole of
        // it one hover away. A Decision never leaves one (it is its own row,
        // at the tail).
        Body::Notice(whole) => {
            let text = notice_line(whole);
            let highlights = separators(&text);
            let text = SharedString::from(text);
            let label = div()
                .id(SharedString::from(format!("notice-{:?}", block.id)))
                .debug_selector({
                    let id = block.id;
                    move || format!("notice-{id:?}")
                })
                .flex_shrink(1.)
                .min_w_0()
                .tooltip(ferrite_ui::menu::tooltip(whole.clone()))
                .child(edge_cut(
                    theme::LH_TX,
                    TEXT,
                    selection.line(block.id, text, highlights),
                ));
            row.child(work_row::work_row(work_row::WorkRow {
                key: SharedString::from(format!("notice-row-{:?}", block.id)),
                icon: ferrite_core::transcript::tools::ToolIcon::Zap,
                failed: false,
                error: false,
                label: label.into_any_element(),
                ink: work_row::update_ink(),
                at: block.at.clone(),
                slot: work_row::Slot::Empty,
                listed: false,
                press: None,
            }))
            .into_any_element()
        }
        // A decision record (`allowed Write`) or a revival note, under the
        // row it answers.
        Body::Meta(text) => row
            .child(
                activity_note(grid).child(div().flex_1().min_w_0().child(selection.line(
                    block.id,
                    text.clone(),
                    separators(text),
                ))),
            )
            .into_any_element(),
        Body::TurnEnd(end) => row
            .child(turn_end(block.id, end, row_cx))
            .into_any_element(),
        Body::Compaction(compaction) => crate::transcript::divider::compaction_divider(compaction)
            .into_any_element(),
        // Code keeps literal indentation and highlighting on a 1px rule,
        // with no ground.
        Body::Code {
            language: _,
            source,
            tokens,
        } => row
            .child(
                content_row(grid).child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .pl(px(2.0 * grid.cell()))
                        .border_l_1()
                        .border_color(theme::LINE)
                        .font_family(theme::FONT_CODE)
                        .text_color(rgb(TEXT))
                        .children(code_lines(
                            block.id,
                            source,
                            code(source, tokens.as_deref()),
                            selection,
                        )),
                ),
            )
            .into_any_element(),
        Body::Tool(tool) => render_tool(
            block.id,
            tool,
            row_cx,
            ToolCx {
                expanded,
                grouped: false,
                disclosure,
                live: None,
                at: block.at.clone(),
            },
        ),
    }
}

/// Markdown spans flattened to one wrapping run — its text and highlight
/// runs, for the selection overlay to wash and register (#27) — so inline
/// code keeps its place in the sentence instead of becoming its own box.
/// Bold and links carry their own styles (#22 C13); links stay inert —
/// paths render, nothing opens.
pub(super) fn inline(spans: &[Span]) -> (String, Vec<(std::ops::Range<usize>, HighlightStyle)>) {
    let mut text = String::new();
    let mut highlights = Vec::new();
    for span in spans {
        let start = text.len();
        text.push_str(&span.text);
        if let Some(style) = span_style(span.style) {
            highlights.push((start..text.len(), style));
        }
    }
    (text, highlights)
}

/// One span's highlight, or none where the run wears the block's own ink.
fn span_style(style: Style) -> Option<HighlightStyle> {
    match style {
        Style::Plain => None,
        // Inline code's ink (its chip is the Markdown path's).
        Style::Code => Some(HighlightStyle {
            color: Some(rgb(TEXT).into()),
            ..Default::default()
        }),
        // `strong`: weight 600 in `TEXT`.
        Style::Bold => Some(HighlightStyle {
            color: Some(rgb(TEXT).into()),
            font_weight: Some(W_STRONG),
            ..Default::default()
        }),
        // A link or a path reads `TEXT`, with no underline at rest.
        // Inert — paths render, nothing opens.
        Style::Link => Some(HighlightStyle {
            color: Some(rgb(theme::TEXT).into()),
            ..Default::default()
        }),
    }
}

/// A prose Block's text: one wrapping run, so a sentence breaks where the
/// terminal's does. Narration (`quiet`) takes its row's ink: its bold and
/// links keep their weight, its code a step brighter.
fn prose(block: BlockId, spans: &[Span], selection: &TextRuns) -> AnyElement {
    let (text, highlights) = inline(spans);
    selection.line(block, text, highlights).into_any_element()
}

/// A fenced block's rows: the whole block as one literal run, so a copy
/// takes it back exactly and the indentation is the text's own.
fn code_lines(
    block: BlockId,
    source: &str,
    highlights: Vec<(std::ops::Range<usize>, HighlightStyle)>,
    selection: &TextRuns,
) -> Vec<Div> {
    // Native text views expose their own bounds to the test harness.
    vec![div().child(selection.line(block, source.to_string(), highlights))]
}

/// Syntax highlight runs for a code Block, or none while the highlighter is
/// still thinking.
pub fn code(
    source: &str,
    tokens: Option<&[Token]>,
) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    let Some(tokens) = tokens else {
        return Vec::new();
    };
    let mut highlights = Vec::new();
    let mut at = 0;
    for token in tokens {
        let end = at + token.text.len();
        // A highlighter that disagrees with the source is ignored, not trusted
        // into a panic.
        if end > source.len() {
            return Vec::new();
        }
        highlights.push((at..end, crate::rich::syntax_style(token.class)));
        at = end;
    }
    joined_runs(source, highlights)
}

/// Runs joined as a page's markup joins them: neighbours of one style are
/// one run, and so are two of one style with only blanks between them
/// (`pub const`, `let mut`). A browser lays each run out as its own inline
/// box, so where the runs break decides where the glyphs after them fall.
fn joined_runs(
    source: &str,
    highlights: Vec<(std::ops::Range<usize>, HighlightStyle)>,
) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    let blank = |range: &std::ops::Range<usize>| source[range.clone()].trim().is_empty();
    let mut joined: Vec<(std::ops::Range<usize>, HighlightStyle)> = Vec::new();
    let mut at = 0;
    while at < highlights.len() {
        let (range, style) = highlights[at].clone();
        match joined.last_mut() {
            Some((last, last_style)) if *last_style == style && last.end == range.start => {
                last.end = range.end;
            }
            // `a␠b`: a blank run between two of one style.
            Some((last, last_style))
                if blank(&range)
                    && last.end == range.start
                    && highlights.get(at + 1).is_some_and(|(next, next_style)| {
                        next_style == last_style && next.start == range.end
                    }) =>
            {
                last.end = highlights[at + 1].0.end;
                at += 1;
            }
            _ => joined.push((range, style)),
        }
        at += 1;
    }
    joined
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_core::transcript::Class;

    #[test]
    fn a_fenced_block_paints_every_syntax_class() {
        let tokens = |pairs: &[(&str, Class)]| -> Vec<Token> {
            pairs
                .iter()
                .map(|(text, class)| Token {
                    text: text.to_string(),
                    class: *class,
                })
                .collect()
        };
        let source = "let s = \"hi\"; // 42";
        let runs = code(
            source,
            Some(&tokens(&[
                ("let", Class::Keyword),
                (" s = ", Class::Plain),
                ("\"hi\"", Class::Str),
                ("; ", Class::Plain),
                ("// 42", Class::Comment),
            ])),
        );
        let inks: Vec<(std::ops::Range<usize>, gpui::Hsla, Option<gpui::FontStyle>)> = runs
            .iter()
            .map(|(range, style)| (range.clone(), style.color.unwrap(), style.font_style))
            .collect();
        assert_eq!(
            inks,
            vec![
                (0..3, rgb(SYN_KEYWORD).into(), None),
                (3..8, rgb(theme::SYN_PLAIN).into(), None),
                (8..12, rgb(SYN_STRING).into(), None),
                (12..14, rgb(theme::SYN_PLAIN).into(), None),
                (
                    14..19,
                    rgb(theme::SYN_COMMENT).into(),
                    Some(gpui::FontStyle::Italic)
                ),
            ]
        );
        for (class, ink) in [
            (Class::Number, SYN_NUMBER),
            (Class::Function, theme::SYN_FUNCTION),
            (Class::Type, theme::SYN_TYPE),
            (Class::Punct, theme::SYN_PUNCT),
        ] {
            let runs = code("x", Some(&tokens(&[("x", class)])));
            assert_eq!(runs[0].1.color, Some(rgb(ink).into()), "{class:?}");
        }
        assert!(
            code(
                source,
                Some(&tokens(&[("far too long a token", Class::Plain)]))
            )
            .is_empty(),
            "a highlighter that disagrees with the source is ignored"
        );
        assert!(code(source, None).is_empty());
    }

    #[test]
    fn inline_code_and_links_carry_their_own_ink() {
        let code = span_style(Style::Code).unwrap();
        assert_eq!(code.color, Some(rgb(TEXT).into()));
        assert_eq!(code.background_color, None, "inline code has no chip");
        // Terminal-native: a link reads cyan like every path, with no
        // underline at rest.
        let link = span_style(Style::Link).unwrap();
        assert_eq!(link.color, Some(rgb(theme::TEXT).into()));
        assert_eq!(link.underline, None);
        assert!(span_style(Style::Plain).is_none());
    }
}
