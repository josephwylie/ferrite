//! Finding text in the grid. What is searched is the lines as they were
//! written: one the grid wrapped is one line, so a match may cross rows.

use std::ops::Range;

use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::Term;
use gpui::SharedString;

use crate::session::Listener;

/// What a find looks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Needle {
    pub text: SharedString,
    pub case_sensitive: bool,
}

impl Needle {
    fn matches(&self, text: &str) -> Vec<Range<usize>> {
        gpui::base::text::find_matches(text, &self.text, self.case_sensitive)
    }
}

/// A place in the lines searched: the line, and the bytes of it.
pub type Place = (usize, Range<usize>);

const SPACER: Flags = Flags::WIDE_CHAR_SPACER.union(Flags::LEADING_WIDE_CHAR_SPACER);

/// Rows the find bar covers at the top of the grid.
const UNDER_BAR: i32 = 2;

fn wraps(term: &Term<Listener>, line: Line) -> bool {
    term.grid()[line][term.last_column()]
        .flags
        .contains(Flags::WRAPLINE)
}

/// The written lines from grid line `from` to `to`, and the grid line each
/// starts on.
fn lines(term: &Term<Listener>, from: Line, to: Line) -> (Vec<String>, Vec<Line>) {
    let (mut texts, mut starts) = (Vec::new(), Vec::new());
    let mut text = String::new();
    let mut start = from;
    let mut line = from;
    while line <= to {
        let row = &term.grid()[line];
        text.extend(
            (0..term.columns())
                .map(|at| &row[Column(at)])
                .filter(|cell| !cell.flags.intersects(SPACER))
                .map(|cell| cell.c),
        );
        let wrapped = wraps(term, line);
        line += 1i32;
        if !wrapped || line > to {
            text.truncate(text.trim_end().len());
            texts.push(std::mem::take(&mut text));
            starts.push(start);
            start = line;
        }
    }
    (texts, starts)
}

/// The cells `range` of `text` stands in, the written line that starts on
/// grid line `start`: the first and the last.
fn cells(
    term: &Term<Listener>,
    start: Line,
    text: &str,
    range: &Range<usize>,
) -> Option<(Point, Point)> {
    let first = text[..range.start].chars().count();
    let last = first + text[range.clone()].chars().count().checked_sub(1)?;
    let mut written = (start.0..=term.bottommost_line().0)
        .flat_map(|line| {
            (0..term.columns()).map(move |column| Point::new(Line(line), Column(column)))
        })
        .filter(|at| !term.grid()[*at].flags.intersects(SPACER));
    let from = written.nth(first)?;
    let to = if last == first {
        from
    } else {
        written.nth(last - first - 1)?
    };
    Some((from, to))
}

/// Search every line, the scrollback's first. `pick` is given the lines and
/// where the match the find was on starts, and names the match it goes to:
/// that one is selected and brought into view.
pub(crate) fn find(
    term: &mut Term<Listener>,
    pick: impl FnOnce(&[String], Option<(usize, usize)>) -> Option<Place>,
) {
    let (texts, starts) = lines(term, term.topmost_line(), term.bottommost_line());
    let on = term
        .selection
        .as_ref()
        .and_then(|selection| selection.to_range(term))
        .and_then(|range| {
            let line = starts
                .iter()
                .rposition(|start| *start <= range.start.line)?;
            let before = (starts[line].0..=range.start.line.0)
                .flat_map(|line| {
                    (0..term.columns()).map(move |column| Point::new(Line(line), Column(column)))
                })
                .take_while(|at| *at < range.start)
                .filter(|at| !term.grid()[*at].flags.intersects(SPACER))
                .count();
            let byte = texts[line]
                .char_indices()
                .nth(before)
                .map_or(texts[line].len(), |(byte, _)| byte);
            Some((line, byte))
        });
    let place = pick(&texts, on)
        .and_then(|(line, range)| cells(term, *starts.get(line)?, &texts[line], &range));
    let Some((from, to)) = place else {
        term.selection = None;
        return;
    };
    let mut selection = Selection::new(SelectionType::Simple, from, Side::Left);
    selection.update(to, Side::Right);
    term.selection = Some(selection);
    let rows = term.screen_lines() as i32;
    let row = from.line.0 + term.grid().display_offset() as i32;
    if row < UNDER_BAR || row >= rows {
        term.scroll_display(Scroll::Delta(rows / 2 - row));
    }
}

/// A match on screen: a row and its columns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Mark {
    pub row: usize,
    pub from: usize,
    pub to: usize,
    /// The match the find is on.
    pub active: bool,
}

/// Every match on the screen, a mark for each row it stands on.
pub(crate) fn marks(term: &Term<Listener>, needle: &Needle) -> Vec<Mark> {
    let offset = term.grid().display_offset() as i32;
    let (mut top, bottom) = (Line(-offset), Line(term.screen_lines() as i32 - 1 - offset));
    while top > term.topmost_line() && wraps(term, top - 1i32) {
        top -= 1i32;
    }
    let active = term
        .selection
        .as_ref()
        .and_then(|selection| selection.to_range(term))
        .map(|range| range.start);
    let (texts, starts) = lines(term, top, bottom);
    let mut marks = Vec::new();
    for (text, start) in texts.iter().zip(starts) {
        for range in needle.matches(text) {
            let Some((from, to)) = cells(term, start, text, &range) else {
                continue;
            };
            for line in from.line.0..=to.line.0 {
                let Ok(row) = usize::try_from(line + offset) else {
                    continue;
                };
                marks.push(Mark {
                    row,
                    from: if line == from.line.0 {
                        from.column.0
                    } else {
                        0
                    },
                    to: if line == to.line.0 {
                        to.column.0 + 1
                    } else {
                        term.columns()
                    },
                    active: active == Some(from),
                });
            }
        }
    }
    marks
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::Processor;

    /// A grid ten columns by four rows that has been written `text`.
    fn grid(text: &str) -> Term<Listener> {
        let mut term = Term::new(
            Config::default(),
            &TermSize::new(10, 4),
            Listener::unheard(),
        );
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new()
            .advance(&mut term, text.as_bytes());
        term
    }

    fn needle(text: &str) -> Needle {
        Needle {
            text: text.to_string().into(),
            case_sensitive: false,
        }
    }

    /// Go to the `at`th match of `needle`.
    fn go(term: &mut Term<Listener>, needle: &Needle, at: usize) {
        find(term, |lines, _| {
            lines
                .iter()
                .enumerate()
                .flat_map(|(line, text)| {
                    needle
                        .matches(text)
                        .into_iter()
                        .map(move |range| (line, range))
                })
                .nth(at)
        });
    }

    #[test]
    fn a_match_in_the_scrollback_is_selected_and_brought_into_view() {
        let mut term = grid("one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix\r\nseven\r\neight");
        let needle = needle("TWO");
        assert_eq!(marks(&term, &needle), [], "off the screen");
        go(&mut term, &needle, 0);
        assert_eq!(term.selection_to_string().as_deref(), Some("two"));
        let on_screen = marks(&term, &needle);
        assert_eq!(on_screen.len(), 1);
        assert!(on_screen[0].active);
        assert_eq!((on_screen[0].from, on_screen[0].to), (0, 3));
    }

    #[test]
    fn a_match_across_a_wrapped_row_is_one_match() {
        let mut term = grid("0123456needle");
        let needle = needle("needle");
        go(&mut term, &needle, 0);
        assert_eq!(term.selection_to_string().as_deref(), Some("needle"));
        assert_eq!(
            marks(&term, &needle),
            [
                Mark {
                    row: 0,
                    from: 7,
                    to: 10,
                    active: true
                },
                Mark {
                    row: 1,
                    from: 0,
                    to: 3,
                    active: true
                },
            ]
        );
    }

    #[test]
    fn wide_letters_before_a_match_do_not_move_it() {
        let mut term = grid("日本 cat cat");
        let needle = needle("cat");
        go(&mut term, &needle, 0);
        assert_eq!(term.selection_to_string().as_deref(), Some("cat"));
        assert_eq!(
            marks(&term, &needle)[0],
            Mark {
                row: 0,
                from: 5,
                to: 8,
                active: true
            }
        );
    }

    #[test]
    fn output_that_scrolls_the_match_does_not_lose_it() {
        let mut term = grid("cat\r\ncat\r\n");
        go(&mut term, &needle("cat"), 1);
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new()
            .advance(&mut term, "a\r\nb\r\nc\r\nd\r\ne\r\nf".as_bytes());
        let mut on = None;
        find(&mut term, |_, was| {
            on = was;
            None
        });
        assert_eq!(on, Some((1, 0)));
        assert_eq!(
            term.selection_to_string(),
            None,
            "nothing picked, nothing selected"
        );
    }
}
