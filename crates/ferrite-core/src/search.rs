//! Search across past Threads (ADR 0060) and find in one: what a window asks
//! a Server, what comes back, and the matchers both sides use, the Server to
//! find a text and the window to mark its words.

use std::cmp::Reverse;
use std::ops::Range;

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::activity::Subject;
use crate::thread_log::page::Place;
use crate::transcript::{Block, BlockId};
use crate::ThreadId;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Request {
    /// The messages that hold every word of `query`.
    Find { query: String },
    /// Every row of `subject` that says `needle`.
    Within { thread: ThreadId, subject: Subject, needle: Needle },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Reply {
    Found(Found),
    Within(Occurrences),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Found {
    /// In the order to list them.
    pub hits: Vec<Hit>,
    /// How many messages matched, those cut from `hits` included.
    pub total: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Who {
    You,
    Agent,
}

/// A message that matched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hit {
    pub thread: ThreadId,
    /// The lines of the log from the one it began on to where the next message
    /// does.
    pub lines: Range<Place>,
    pub who: Who,
    /// The message cut round the match, on one line.
    pub line: String,
    /// When it was said, in ms since the epoch; `None` in a log from before
    /// times were kept.
    pub said_ms: Option<i64>,
    /// The words stand together, as typed.
    pub together: bool,
}

impl Hit {
    /// Sorts the hits of several Servers as each sorted its own: words
    /// together before words apart, then newest first.
    pub fn rank(&self) -> Rank {
        Reverse((self.together, self.said_ms))
    }
}

/// Whether a message's words stand together, and when it was said.
pub type Rank = Reverse<(bool, Option<i64>)>;

/// Where a Subject's history says a `Needle`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Occurrences {
    /// The last line the log had when it was read.
    pub read: Place,
    /// The rows that say it, oldest first, and how often each does.
    pub rows: Vec<(BlockId, usize)>,
}

/// A text a find looks for, as typed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Needle {
    pub text: String,
    pub match_case: bool,
}

impl Needle {
    /// How often `row` says it.
    pub fn count(&self, row: &Block) -> usize {
        row.words().iter().map(|text| self.count_in(text)).sum()
    }

    /// How often `text` has it, no two of them over one another. Letters of
    /// either case are one where their first lowercase form is.
    fn count_in(&self, text: &str) -> usize {
        if self.match_case {
            return text.matches(&self.text).count();
        }
        let fold = |c: char| c.to_lowercase().next().unwrap_or(c);
        let mut needle = self.text.chars().map(fold);
        let Some(first) = needle.next() else { return 0 };
        let (mut count, mut rest) = (0, text.chars());
        while let Some(c) = rest.next() {
            let mut on = rest.clone();
            if fold(c) == first && needle.clone().all(|want| on.next().is_some_and(|c| fold(c) == want)) {
                count += 1;
                rest = on;
            }
        }
        count
    }
}

/// How many characters a search needs.
pub const SHORTEST: usize = 2;

/// Words to look for, whatever their case.
#[derive(Debug, Clone)]
pub struct Query {
    words: Vec<Regex>,
    /// All of them in the order typed, apart by whitespace alone.
    phrase: Regex,
}

impl Eq for Query {}

impl PartialEq for Query {
    fn eq(&self, other: &Self) -> bool {
        self.phrase.as_str() == other.phrase.as_str()
    }
}

impl Query {
    /// `None` when too little is typed to search for.
    pub fn of(typed: &str) -> Option<Self> {
        if typed.trim().chars().count() < SHORTEST {
            return None;
        }
        let words: Vec<String> = typed.split_whitespace().map(regex::escape).collect();
        Some(Self {
            words: words.iter().map(|word| any_case(word)).collect::<Option<_>>()?,
            phrase: any_case(&words.join(r"\s+"))?,
        })
    }

    /// Where `text` holds the words together, or else the first of them it
    /// holds. `None` unless it holds every one.
    pub fn find(&self, text: &str) -> Option<Match> {
        if !self.words.iter().all(|word| word.is_match(text)) {
            return None;
        }
        let phrase = self.phrase.find(text).map(|found| Match { at: found.range(), together: true });
        phrase.or_else(|| {
            let at = self.words.iter().filter_map(|word| word.find(text)).map(|found| found.range());
            at.min_by_key(|at| at.start).map(|at| Match { at, together: false })
        })
    }

    /// What to mark in `text`: the words together wherever they are, or
    /// else each word.
    pub fn marks(&self, text: &str) -> Vec<Range<usize>> {
        let together = self.phrases(text);
        if together.is_empty() {
            return self.words(text);
        }
        together
    }

    /// Everywhere `text` holds the words together.
    pub fn phrases(&self, text: &str) -> Vec<Range<usize>> {
        self.phrase.find_iter(text).map(|found| found.range()).collect()
    }

    /// Everywhere `text` holds any of the words, in order, none touching
    /// another.
    pub fn words(&self, text: &str) -> Vec<Range<usize>> {
        let mut marks: Vec<_> =
            self.words.iter().flat_map(|word| word.find_iter(text)).map(|found| found.range()).collect();
        marks.sort_by_key(|mark| (mark.start, mark.end));
        marks.dedup_by(|next, last| {
            let touches = next.start <= last.end;
            last.end = last.end.max(if touches { next.end } else { 0 });
            touches
        });
        marks
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub at: Range<usize>,
    pub together: bool,
}

fn any_case(pattern: &str) -> Option<Regex> {
    RegexBuilder::new(pattern).case_insensitive(true).build().ok()
}

/// How much of a line stands before its match, at most: few enough that a
/// narrow row still shows the match.
const LEAD: usize = 24;
/// More than a row draws.
const LINE: usize = 200;

/// `text` cut round `at` and put on one line.
pub fn line(text: &str, at: Range<usize>) -> String {
    let before = &text[..at.start];
    let start = before.char_indices().rev().take(LEAD).last().map_or(at.start, |(from, _)| from);
    // Whole words, when there is a space to cut at.
    let start = match before[start..].find(char::is_whitespace) {
        Some(space) if start > 0 => start + space,
        _ => start,
    };
    let mut line = String::new();
    if !text[..start].trim().is_empty() {
        line.push('…');
    }
    for word in text[start..].split_whitespace() {
        if !line.is_empty() && line != "…" {
            line.push(' ');
        }
        let room = LINE.saturating_sub(line.chars().count());
        if word.chars().count() > room {
            line.extend(word.chars().take(room));
            line.push('…');
            break;
        }
        line.push_str(word);
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(typed: &str) -> Query {
        Query::of(typed).expect("enough to search for")
    }

    #[test]
    fn a_search_needs_two_characters() {
        assert!(Query::of("").is_none());
        assert!(Query::of(" a ").is_none());
        assert!(Query::of("ab").is_some());
        assert!(Query::of("a b").is_some());
    }

    #[test]
    fn every_word_must_be_there_in_any_case_and_order() {
        let query = query("Port  forward");
        assert_eq!(query.find("a PORT\nforwarded"), Some(Match { at: 2..14, together: true }));
        assert_eq!(query.find("forward the port"), Some(Match { at: 0..7, together: false }));
        assert_eq!(query.find("the port"), None);
    }

    #[test]
    fn letters_outside_ascii_have_a_case_too() {
        assert!(query("ÉTAT").find("l'état").is_some());
        assert!(query("ПОРТ").find("порт").is_some());
    }

    #[test]
    fn what_is_typed_is_text_not_a_pattern() {
        assert!(query("a.b").find("acb").is_none());
        assert!(query("f(x").find("call f(x)").is_some());
    }

    #[test]
    fn marks_are_the_phrase_or_else_each_word_once() {
        assert_eq!(query("red fox").marks("a red fox, a red hen"), [2..9]);
        assert_eq!(query("fox red").marks("a red fox, a red hen"), [2..5, 6..9, 13..16]);
        assert_eq!(query("foxes fox").marks("foxes"), [0..5]);
        assert_eq!(query("nothing").marks("a red fox"), Vec::<Range<usize>>::new());
    }

    #[test]
    fn a_line_is_cut_round_its_match() {
        assert_eq!(line("short and\nsweet", 10..15), "short and sweet");
        let long = format!("{} the needle {}", "before ".repeat(20), "after ".repeat(80));
        let at = query("needle").find(&long).unwrap().at;
        let cut = line(&long, at);
        assert!(cut.starts_with("…before before the needle after"), "{cut}");
        assert!(cut.ends_with('…'));
        assert!(cut.chars().count() <= LINE + 1);
    }

    #[test]
    fn a_line_cuts_between_characters() {
        let text = format!("{}ñeedle{}", "é".repeat(60), "ü".repeat(400));
        let at = query("ñeedle").find(&text).unwrap().at;
        assert!(line(&text, at).contains("ñeedle"));
    }

    #[test]
    fn a_needle_is_counted_as_typed_or_in_either_case() {
        let count = |text: &str, match_case, said| Needle { text: text.into(), match_case }.count_in(said);
        assert_eq!(count("cargo", false, "Cargo cargo CARGO"), 3);
        assert_eq!(count("Cargo", true, "Cargo cargo CARGO"), 1);
        assert_eq!(count("caf\u{e9}", false, "caf\u{e9} CAF\u{c9}"), 2);
        assert_eq!(count("aa", false, "aaaaa"), 2);
        assert_eq!(count("ab", false, "aab"), 1);
        assert_eq!(count("", false, "aab"), 0);
    }

    #[test]
    fn words_together_come_before_newer_words_apart() {
        let hit = |together, said_ms| Hit {
            thread: ThreadId::new(1),
            lines: Place::FIRST..Place::LAST,
            who: Who::You,
            line: String::new(),
            said_ms,
            together,
        };
        let mut hits = [hit(false, Some(9)), hit(true, None), hit(true, Some(1)), hit(true, Some(5))];
        hits.sort_by_key(Hit::rank);
        assert_eq!(hits.map(|hit| (hit.together, hit.said_ms)), [
            (true, Some(5)),
            (true, Some(1)),
            (true, None),
            (false, Some(9))
        ]);
    }
}
