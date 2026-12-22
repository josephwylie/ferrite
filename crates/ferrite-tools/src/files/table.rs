//! A `.csv` or `.tsv` file read as its table: the first row stands as the
//! head, every column as wide as its widest cell up to a bound. A cell longer
//! than that wraps, its row as tall as it takes. The source is the editor's
//! (`Show source`).

use std::path::Path;
use std::rc::Rc;

use ferrite_ui::components::Tip as _;
use ferrite_ui::theme::*;
use gpui::prelude::*;
use gpui::{div, list, px, rgb, AnyElement, ListAlignment, ListState, ScrollHandle, SharedString};
use unicode_width::UnicodeWidthStr as _;

use super::PAGE_OVERDRAW;

/// The widest a column is drawn, in characters.
const COLUMN_MAX: usize = 48;

pub(super) struct Table {
    head: Rc<[SharedString]>,
    rows: Rc<Vec<Vec<SharedString>>>,
    /// Each column's width, in characters.
    columns: Rc<[usize]>,
    pub(super) list: ListState,
    /// How far across it is scrolled.
    across: ScrollHandle,
}

impl Table {
    /// `source` as a table, when `path` names one.
    pub(super) fn read(path: &Path, source: &str) -> Option<Self> {
        let extension = path.extension()?.to_str()?.to_ascii_lowercase();
        let separator = match extension.as_str() {
            "tsv" => '\t',
            "csv" => separator(source),
            _ => return None,
        };
        let mut rows = parse(source, separator);
        if rows.is_empty() {
            return None;
        }
        let head: Rc<[SharedString]> = rows.remove(0).into();
        let count = rows.iter().map(Vec::len).max().unwrap_or(0).max(head.len());
        let mut columns = vec![1; count];
        for row in std::iter::once(head.as_ref()).chain(rows.iter().map(Vec::as_slice)) {
            for (widest, cell) in columns.iter_mut().zip(row) {
                *widest = cell.width().min(COLUMN_MAX).max(*widest);
            }
        }
        let list = ListState::new(rows.len(), ListAlignment::Top, px(PAGE_OVERDRAW));
        Some(Self { head, rows: Rc::new(rows), columns: columns.into(), list, across: ScrollHandle::new() })
    }

    /// The file changed: its new cells, read from where the reader was.
    pub(super) fn follow(&mut self, now: Self) {
        now.list.scroll_to(self.list.logical_scroll_top());
        *self = Self { across: self.across.clone(), ..now };
    }

    pub(super) fn draw(&self) -> AnyElement {
        let (rows, columns) = (self.rows.clone(), self.columns.clone());
        let width = columns.iter().map(|column| cell_w(*column)).sum::<f32>();
        div()
            .id("files-table")
            .debug_selector(|| "files-table".into())
            .flex_1()
            .min_h_0()
            .overflow_x_scroll()
            .restrict_scroll_to_axis()
            .track_scroll(&self.across)
            .font_family(FONT_CODE)
            .font_weight(W_CODE)
            .text_size(px(T_SM))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .h_full()
                    .min_w_full()
                    .w(px(width))
                    .child(
                        // A heading keeps to its line, so that rows show under it.
                        row(columns.iter().enumerate().map(|(column, chars)| {
                            let heading = self.head.get(column).cloned().unwrap_or_default();
                            cell(*chars)
                                .id(column)
                                .truncate()
                                .when(heading.width() > *chars, |cell| cell.tip(heading.clone()))
                                .child(heading)
                        }))
                            .debug_selector(|| "files-table-head".into())
                            .text_color(rgb(TEXT))
                            .border_b_1()
                            .border_color(LINE),
                    )
                    .child(
                        list(self.list.clone(), move |at, _, _| {
                            let cells = &rows[at];
                            row(columns.iter().enumerate().map(|(column, chars)| {
                                cell(*chars).children(cells.get(column).cloned())
                            }))
                            .debug_selector(move || format!("files-table-row-{at}"))
                            .text_color(rgb(TEXT_2))
                            .into_any_element()
                        })
                        .flex_1()
                        .min_h_0(),
                    ),
            )
            .into_any_element()
    }

    #[cfg(test)]
    fn cells(&self) -> Vec<Vec<String>> {
        std::iter::once(self.head.as_ref())
            .chain(self.rows.iter().map(Vec::as_slice))
            .map(|row| row.iter().map(ToString::to_string).collect())
            .collect()
    }
}

fn cell_w(chars: usize) -> f32 {
    (chars as f32 * T_SM * CODE_ADVANCE).ceil() + S5
}

fn row(cells: impl IntoIterator<Item = impl IntoElement>) -> gpui::Div {
    div().flex().flex_shrink_0().px(px(S4)).children(cells)
}

/// A cell in a column `chars` wide, `CTL_SM` high while it takes one line.
fn cell(chars: usize) -> gpui::Div {
    div()
        .flex_shrink_0()
        .w(px(cell_w(chars)))
        .pr(px(S5))
        .py(px((CTL_SM - LH_MD) / 2.))
        .min_h(px(CTL_SM))
        .line_height(px(LH_MD))
}

/// A `.csv` from a locale whose decimal sign is the comma separates its
/// cells with `;`.
fn separator(source: &str) -> char {
    let first = source.lines().next().unwrap_or_default();
    if first.matches(';').count() > first.matches(',').count() { ';' } else { ',' }
}

/// RFC 4180: a quoted cell holds separators, line ends and doubled quotes.
/// A line end inside a cell reads as a space.
fn parse(source: &str, separator: char) -> Vec<Vec<SharedString>> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut cell = String::new();
    let mut quoted = false;
    let mut chars = source.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' if quoted && chars.peek() == Some(&'"') => {
                chars.next();
                cell.push('"');
            }
            '"' if quoted => quoted = false,
            '"' if cell.is_empty() => quoted = true,
            '\r' if chars.peek() == Some(&'\n') => {}
            '\n' if quoted => cell.push(' '),
            '\n' => {
                row.push(std::mem::take(&mut cell).into());
                rows.push(std::mem::take(&mut row));
            }
            ch if ch == separator && !quoted => row.push(std::mem::take(&mut cell).into()),
            ch => cell.push(ch),
        }
    }
    if !cell.is_empty() || !row.is_empty() {
        row.push(cell.into());
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(name: &str, source: &str) -> Vec<Vec<String>> {
        Table::read(Path::new(name), source).map(|table| table.cells()).unwrap_or_default()
    }

    #[test]
    fn a_csv_reads_as_its_cells() {
        assert_eq!(cells("a.csv", "a,b\r\n1,\"x, \"\"y\"\"\"\r\n"), [["a", "b"], ["1", "x, \"y\""]]);
        assert_eq!(cells("a.csv", "a\n\"two\nlines\"\n"), [["a"], ["two lines"]]);
        assert_eq!(cells("a.csv", "a;b\n1,5;2\n"), [["a", "b"], ["1,5", "2"]], "a decimal comma's file");
        assert_eq!(cells("a.TSV", "a\tb,c"), [["a", "b,c"]]);
        assert_eq!(cells("a.csv", "a,b\n1\n1,2,3\n"), [vec!["a", "b"], vec!["1"], vec!["1", "2", "3"]]);
        assert!(cells("a.csv", "").is_empty(), "nothing to draw as a table");
        assert!(cells("a.txt", "a,b").is_empty());
    }
}
