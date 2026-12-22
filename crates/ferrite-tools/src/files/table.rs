//! A `.csv` or `.tsv` file read as its table: the first row stands as the
//! head, every column as wide as its widest cell up to a bound. The source
//! is the editor's (`Show source`).

use std::path::Path;
use std::rc::Rc;

use ferrite_ui::theme::*;
use gpui::prelude::*;
use gpui::{div, px, rgb, uniform_list, AnyElement, SharedString, UniformListScrollHandle};

/// The rows a column's width is read from.
const MEASURED: usize = 200;
/// The widest a column is drawn, in characters; a longer cell truncates.
const COLUMN_MAX: usize = 48;

pub(super) struct Table {
    head: Rc<[SharedString]>,
    rows: Rc<Vec<Vec<SharedString>>>,
    /// Each column's width, in characters.
    columns: Rc<[usize]>,
    scroll: UniformListScrollHandle,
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
        let columns = (0..count)
            .map(|column| {
                std::iter::once(head.as_ref())
                    .chain(rows.iter().take(MEASURED).map(Vec::as_slice))
                    .filter_map(|row| row.get(column))
                    .map(|cell| cell.chars().count())
                    .max()
                    .unwrap_or(0)
                    .clamp(1, COLUMN_MAX)
            })
            .collect();
        Some(Self { head, rows: Rc::new(rows), columns, scroll: UniformListScrollHandle::new() })
    }

    /// The file changed: its new cells, read from where the reader was.
    pub(super) fn follow(&mut self, now: Self) {
        let scroll = self.scroll.clone();
        *self = Self { scroll, ..now };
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
                        row(&self.head, &columns)
                            .debug_selector(|| "files-table-head".into())
                            .text_color(rgb(TEXT))
                            .border_b_1()
                            .border_color(LINE),
                    )
                    .child(
                        uniform_list("files-table-rows", rows.len(), move |range, _, _| {
                            range
                                .map(|at| {
                                    row(&rows[at], &columns)
                                        .debug_selector(move || format!("files-table-row-{at}"))
                                        .text_color(rgb(TEXT_2))
                                })
                                .collect::<Vec<_>>()
                        })
                        .track_scroll(&self.scroll)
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

fn row(cells: &[SharedString], columns: &[usize]) -> gpui::Div {
    div().flex().flex_shrink_0().h(px(CTL_SM)).items_center().px(px(S4)).children(
        columns.iter().enumerate().map(|(column, chars)| {
            div()
                .flex_shrink_0()
                .w(px(cell_w(*chars)))
                .pr(px(S5))
                .truncate()
                .children(cells.get(column).cloned())
        }),
    )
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
