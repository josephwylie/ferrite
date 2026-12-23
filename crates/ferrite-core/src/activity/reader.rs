//! A Thread as a window reads it: an Activity that lives on, and above each
//! Subject it shows, the older pages scrolled back to. It holds no log. It
//! says what it holds (`held`), the Store answers what that lacks
//! (`History::answer`), and it takes the answer (`take`), in this process or
//! over a link.
//!
//! The caller owes it one thing: every line of the log, once, in order and by
//! its place (`hear`). Answers may come whenever they do. One read from more
//! lines than were heard here, or fewer than its Subject heard, is refused,
//! and `held` asks for it again.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    Activity, ActivityInput, ActivityLimits, ActivityUpdate, ActivityView, RowKey, Rows, Subject,
    ToolTiming,
};
use crate::thread_log::page::{Answer, Held, Older, Opening, Place, Span};
use crate::transcript::{Block, Input};
use crate::SessionEvent;

pub struct Reader {
    activity: Activity,
    shown: BTreeMap<Subject, Shown>,
    /// How many Blocks a newest page may hold before it is asked to start
    /// later.
    most: usize,
}

/// What a window shows of one Subject beside its newest page, which the
/// Activity lives on from.
#[derive(Default)]
struct Shown {
    /// The last line its newest page was read from; `None` until one that
    /// goes on from all its history comes.
    read: Option<Place>,
    /// The pages before it, newest first.
    older: Vec<Rows>,
    more: bool,
}

/// What an answer changed (`Reader::take`).
#[derive(Debug, Default)]
pub struct Taken {
    /// What it did to the newest page. `rejected`: nothing was taken, and
    /// `held` asks again.
    pub newest: ActivityUpdate,
    /// The rows of older pages are other ones now.
    pub older: bool,
}

impl Reader {
    /// The Thread as its log leaves it, showing Main's newest page.
    pub fn open(opening: Opening) -> Self {
        let read = Some(opening.newest.span.read);
        let main = Shown {
            read,
            ..Shown::default()
        };
        Self {
            activity: Activity::open(opening),
            shown: [(Subject::Main, main)].into(),
            most: ActivityLimits::default().blocks_per_subject,
        }
    }

    /// Who is in the Thread and how each Subject stands. Of a Subject that is
    /// shown, its newest page's rows are its Transcript's; `rows` has all.
    pub fn view(&self) -> ActivityView<'_> {
        self.activity.view()
    }

    /// Hear `input`, the line at `place` when the log keeps it. The rows its
    /// update names are there to draw: those of a shown Subject's newest
    /// page, and the held ones (`rows`) an older page shows.
    pub fn hear(&mut self, place: Option<Place>, input: ActivityInput) -> ActivityUpdate {
        let starts_over = matches!(
            &input,
            ActivityInput::Main {
                input: Input::Event(SessionEvent::ConversationReset { .. }),
                ..
            }
        );
        let mut update = self.activity.hear(place, input);
        if starts_over {
            self.shown.retain(|subject, _| *subject == Subject::Main);
            for shown in self.shown.values_mut() {
                shown.older.clear();
            }
        }
        for (from, to) in &update.redirects {
            self.join(from, to);
        }
        for subject in &update.changed {
            let landed = self.activity.landed(subject);
            let Some(shown) = self.shown.get(subject).filter(|_| !landed.is_empty()) else {
                continue;
            };
            let drawn = landed.into_iter().filter(|(key, _)| shown.draws(*key));
            let dirty: Vec<_> = drawn.map(|(_, row)| row).collect();
            if !dirty.is_empty() {
                let blocks = crate::transcript::Update {
                    dirty,
                    ..Default::default()
                };
                update.blocks.push((subject.clone(), blocks));
            }
        }
        update
    }

    /// Two names are one Subject: what was shown of either shows of it, from
    /// pages that hold both.
    fn join(&mut self, from: &super::AgentKey, to: &super::AgentKey) {
        let [from, to] = [from, to].map(|key| Subject::Subagent(key.clone()));
        let Some(other) = self.shown.remove(&from) else {
            if let Some(shown) = self.shown.get_mut(&to) {
                shown.read = None;
            }
            return;
        };
        let shown = self.shown.entry(to).or_default();
        shown.read = None;
        shown.more |= other.more;
        shown.older.extend(other.older);
    }

    /// Show `subject`, from its newest page once that comes.
    pub fn show(&mut self, subject: &Subject) {
        let subject = self.now(subject);
        self.shown.entry(subject).or_default();
    }

    /// Let go of every row of `subject`, a Subagent.
    pub fn hide(&mut self, subject: &Subject) {
        let subject = self.now(subject);
        if subject != Subject::Main {
            self.shown.remove(&subject);
            self.activity.hide(&subject);
        }
    }

    /// Ask for one page more of `subject`. `false` where nothing comes before
    /// what it shows.
    pub fn scroll_back(&mut self, subject: &Subject) -> bool {
        let subject = self.now(subject);
        let first = self.starts_at(&subject);
        let Some(shown) = self.shown.get_mut(&subject) else {
            return false;
        };
        let first = shown.older.last().map(|rows| rows.span.start).or(first);
        shown.more = first != Some(Place::at(0));
        shown.more
    }

    /// What it holds of each Subject it shows. Whatever a log says since is
    /// the Store's to find.
    pub fn held(&self) -> Vec<Held> {
        let held = self.shown.iter().map(|(subject, shown)| {
            let newest = shown.read.zip(self.starts_at(subject));
            let view = self.activity.view().subject(subject);
            // Where a call is still being written no page has its row, so the
            // one it is on stays.
            let long = view.is_some_and(|view| {
                let transcript = view.transcript();
                transcript.blocks().len() > self.most && transcript.drafts().is_empty()
            });
            Held {
                subject: subject.clone(),
                newest: newest.map(|(read, start)| Span {
                    start,
                    end: None,
                    read,
                }),
                long,
                older: shown.older.iter().map(|rows| rows.span).collect(),
                more: shown.more,
            }
        });
        held.collect()
    }

    /// Take what `held` lacked.
    pub fn take(&mut self, answer: Answer) -> Taken {
        let refused = || Taken {
            newest: ActivityUpdate {
                rejected: true,
                ..ActivityUpdate::default()
            },
            older: false,
        };
        if self.activity.said < answer.read.offset() {
            return refused();
        }
        let subject = self.now(&answer.subject);
        let starts_at = self.starts_at(&subject);
        let Some(shown) = self.shown.get_mut(&subject) else {
            return refused();
        };
        let newest = answer.newest.as_ref().map(|page| page.span.start);
        // Each page ends where the one after it starts, or a row would be
        // missing or told twice.
        let mut end = newest.or(starts_at);
        for older in &answer.older {
            let span = older.span();
            let here = match older {
                Older::Held(span) => shown.older.iter().any(|rows| rows.span == *span),
                Older::Read(_) => true,
            };
            if span.end != end || !here {
                return refused();
            }
            end = Some(span.start);
        }
        let mut update = ActivityUpdate::default();
        if let Some(page) = answer.newest {
            update = self.activity.show(page);
            if update.rejected {
                return refused();
            }
            shown.read = Some(answer.read);
        }
        shown.more = false;
        let held = shown.older.len();
        let mut had = std::mem::take(&mut shown.older);
        let mut read = false;
        for older in answer.older {
            shown.older.extend(match older {
                Older::Held(span) => {
                    let at = had.iter().position(|rows| rows.span == span);
                    at.map(|at| had.swap_remove(at))
                }
                Older::Read(page) => {
                    read = true;
                    page.rows()
                }
            });
        }
        Taken {
            newest: update,
            older: read || shown.older.len() != held,
        }
    }

    /// Every row it shows of `subject`, oldest first. One that a line may
    /// still land on is the Activity's own, wherever it stands, so that it is
    /// drawn once and as it is now. A `RowKey` names its row for good. A
    /// Block's `id` and `markdown_run` name nothing outside its own page:
    /// other pages number theirs from the same start, and no run of words
    /// crosses from one page into the next.
    pub fn rows(&self, subject: &Subject) -> Vec<(RowKey, &Block)> {
        let subject = self.now(subject);
        let Some(shown) = self.shown.get(&subject) else {
            return Vec::new();
        };
        let live: BTreeMap<_, _> = self.activity.unseen(&subject).collect();
        let older = shown.older.iter().rev().flat_map(Rows::keyed);
        let older = older.map(|(key, row)| (key, live.get(&key).copied().unwrap_or(row)));
        older.chain(self.activity.keyed(&subject)).collect()
    }

    /// How long `call` of `subject` took, or since when it runs.
    pub fn timing(&self, subject: &Subject, call: &str) -> Option<ToolTiming> {
        let subject = self.now(subject);
        let lives = self.activity.view().subject(&subject)?;
        let older = || {
            let older = &self.shown.get(&subject)?.older;
            older.iter().find_map(|rows| rows.timings.get(call))
        };
        lives.timings().get(call).or_else(older).copied()
    }

    /// The Subjects it shows.
    pub fn shown(&self) -> BTreeSet<&Subject> {
        self.shown.keys().collect()
    }

    fn starts_at(&self, subject: &Subject) -> Option<Place> {
        self.activity.starts_at(subject)
    }

    fn now(&self, subject: &Subject) -> Subject {
        self.activity.view().canonical_subject(subject)
    }
}

impl Shown {
    fn draws(&self, key: RowKey) -> bool {
        self.older.iter().any(|rows| rows.keys.contains(&key))
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Reader {
    /// Let a newest page hold `most` Blocks before it is asked to start later.
    pub fn grow_to(&mut self, most: usize) {
        self.most = most;
    }

    pub fn activity(&self) -> &Activity {
        &self.activity
    }
}
