//! A window's end of one Thread's history: what it holds of it, and what it
//! has to say to its Server to hold the rest (`pages`). It is the same for an
//! Engine in this process and a Server on another machine.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use super::*;
use crate::activity::{ActivityInput, ActivityUpdate, Look, Reader, DRAWN};
use crate::clock;
use crate::thread_log::heard::Heard;
use crate::thread_log::page::Place;
use crate::transcript::Input;
use crate::SessionEvent;

/// How long what could not be read waits before it is asked for again, at
/// first and at most: a log that is damaged stays so.
const AGAIN: (Duration, Duration) = (Duration::from_secs(5), Duration::from_secs(80));

pub struct Follower {
    /// What it was last sent whole. One that has a hole or is of a
    /// conversation that ended goes on showing as it was until the next
    /// opening comes, and hears nothing more.
    reader: Reader,
    /// Whether that is of the Thread: it was opened.
    opened: bool,
    /// The Subagents the window shows, by the name it had for each: every
    /// opening goes on with them.
    shows: BTreeSet<Subject>,
    stands: Stands,
    unread: Option<Unread>,
    /// How often its rows became others than its lines made them: it was
    /// opened, or pages came.
    paged: u64,
}

/// Where it stands with its Server.
enum Stands {
    /// The window does not watch the Thread.
    Unwatched,
    /// To be asked for: what came after the `seq` it has, or all of it.
    Unasked { after: Option<u64> },
    /// Its opening is on its way.
    Opening,
    /// Each input to `seq` is in it, and the next is `seq + 1`.
    Follows { seq: u64 },
}

/// What it asked for last could not be read.
struct Unread {
    why: String,
    /// When it is asked for again; `None` once it was.
    again: Option<Instant>,
    /// How long it waited.
    waited: Duration,
}

/// What a message changed for the window.
pub enum Told {
    /// Every row is another.
    Opened,
    Changed {
        update: ActivityUpdate,
        /// Whether it may change what a Pane shows of the Subject.
        content: bool,
    },
}

impl Default for Follower {
    fn default() -> Self {
        Self {
            reader: Reader::starting(Place::at(0)).drawing(DRAWN),
            opened: false,
            shows: BTreeSet::new(),
            stands: Stands::Unwatched,
            unread: None,
            paged: 0,
        }
    }
}

impl Follower {
    /// What it holds: nothing until it is opened.
    pub fn reader(&self) -> &Reader {
        &self.reader
    }

    pub fn reader_mut(&mut self) -> &mut Reader {
        &mut self.reader
    }

    pub fn is_opened(&self) -> bool {
        self.opened
    }

    /// Another number whenever its rows changed by more than what a Subject
    /// heard (`SubjectView::presentation_revision`).
    pub fn paged(&self) -> u64 {
        self.paged
    }

    pub fn is_watching(&self) -> bool {
        !matches!(self.stands, Stands::Unwatched)
    }

    /// Why it lacks some of what the log has, while that cannot be read.
    pub fn unread(&self) -> Option<&str> {
        self.unread.as_ref().map(|unread| unread.why.as_str())
    }

    pub fn watch(&mut self) {
        if !self.is_watching() {
            self.stands = Stands::Unasked { after: None };
        }
    }

    /// Let go of all it holds, but for where it looks.
    pub fn unwatch(&mut self) {
        let shows = std::mem::take(&mut self.shows);
        let before = std::mem::replace(self, Self { shows, paged: self.paged + 1, ..Self::default() });
        self.shows.iter().for_each(|subject| self.reader.show(subject));
        self.reader.look_as(&before.reader);
    }

    /// The window reached its Server on another connection, which was told
    /// nothing. `resumes`: it is the boot this one's `seq` counts in.
    pub fn attached(&mut self, resumes: bool) {
        let after = match self.stands {
            Stands::Unwatched => return,
            Stands::Follows { seq } | Stands::Unasked { after: Some(seq) } if resumes => Some(seq),
            _ => None,
        };
        self.unread = None;
        self.stands = Stands::Unasked { after };
        self.reader.unanswered();
    }

    /// Show `subject` too, once its newest page comes.
    pub fn show(&mut self, subject: &Subject) {
        self.shows.insert(subject.clone());
        if self.opened {
            self.reader.show(subject);
        }
        self.ask_again();
    }

    /// The window looks elsewhere in `subject` now. Answers whether what it
    /// draws of it is another (`Reader::drawn`). Before it is opened that is
    /// where its opening goes to.
    pub fn look(&mut self, subject: &Subject, look: Look) -> bool {
        let other = self.reader.look(subject, look);
        self.paged += u64::from(other);
        other
    }

    /// Ask at once for what could not be read.
    pub fn ask_again(&mut self) {
        if let Some(again) = self.unread.as_mut().and_then(|unread| unread.again.as_mut()) {
            *again = clock::instant();
        }
    }

    /// Let go of the rows of `subject`, a Subagent.
    pub fn hide(&mut self, subject: &Subject) {
        let view = self.reader.view();
        let hidden = view.canonical_subject(subject);
        self.shows.retain(|shown| view.canonical_subject(shown) != hidden);
        self.reader.hide(subject);
    }

    /// What it has to tell its Server now, if anything. `boot_id`: that of the
    /// boot its `seq` counts in.
    pub fn say(&mut self, thread: ThreadId, boot_id: Option<&str>) -> Option<ClientMessage> {
        if let Some(unread) = &mut self.unread {
            if unread.again.is_some_and(|again| clock::instant() < again) {
                return None;
            }
            if unread.again.take().is_some() {
                self.reader.unanswered();
            }
        }
        match self.stands {
            Stands::Unwatched | Stands::Opening => None,
            Stands::Unasked { after } => {
                let resume = after.zip(boot_id);
                self.stands = match resume {
                    Some((seq, _)) => Stands::Follows { seq },
                    None => Stands::Opening,
                };
                let resume = resume.map(|(after, boot_id)| Resume { boot_id: boot_id.into(), after });
                Some(ClientMessage::Watch { thread, resume })
            }
            Stands::Follows { .. } => {
                let question = self.reader.ask()?;
                Some(ClientMessage::ReadHistory { thread, question })
            }
        }
    }

    /// Take a message of this Thread's history; any other is not its. `boot`
    /// is the Server's clock zero on this side.
    pub fn hear(&mut self, message: ServerMessage, boot: Instant, told: &mut dyn FnMut(Told)) {
        if !self.is_watching() {
            return;
        }
        match message {
            ServerMessage::Opening { seq, opening, .. } => {
                self.open(Reader::open(opening.open(boot)).drawing(DRAWN));
                self.opened = true;
                self.paged += 1;
                self.stands = Stands::Follows { seq };
                self.unread = None;
                told(Told::Opened);
            }
            ServerMessage::Answer { answer, .. } => {
                self.unread = None;
                if let Some(update) = self.reader.take(*answer) {
                    self.paged += 1;
                    told(Told::Changed { update, content: true });
                }
            }
            ServerMessage::Unread { number, error, .. } => {
                let opens = number.is_none();
                match self.stands {
                    // One that resumes is opened too, where the Server no
                    // longer has what it missed.
                    Stands::Opening | Stands::Follows { .. } if opens => {
                        self.stands = Stands::Unasked { after: None }
                    }
                    Stands::Follows { .. } => {}
                    _ => return,
                }
                match error {
                    Some(why) => self.wait(why),
                    None => self.reader.unanswered(),
                }
            }
            ServerMessage::Reset { .. } => self.lose(),
            ServerMessage::Input { heard, .. } => self.input(heard, boot, told),
            ServerMessage::ToolDraft { id, name, input, .. } => {
                if let Stands::Follows { .. } = self.stands {
                    let event = SessionEvent::ToolDraft { id, name, input };
                    let input = Input::Event(event);
                    let at = clock::instant();
                    self.take(Heard::unlogged(ActivityInput::Main { input, at }), told);
                }
            }
            _ => {}
        }
    }

    /// Go on with `reader`, which shows what the window does.
    fn open(&mut self, reader: Reader) {
        let before = std::mem::replace(&mut self.reader, reader);
        let view = before.view();
        self.reader.set_watching(view.watching().clone());
        self.reader.set_delegating(view.delegating().clone());
        for subject in &self.shows {
            if self.reader.view().subject(subject).is_some() {
                self.reader.show(subject);
            }
        }
        self.reader.look_as(&before);
    }

    fn input(&mut self, heard: WireHeard, boot: Instant, told: &mut dyn FnMut(Told)) {
        let Stands::Follows { seq: has } = self.stands else {
            return;
        };
        if heard.seq > has + 1 {
            return self.lose();
        }
        let (first, last) = (heard.seq, heard.last());
        // An opening has what was heard while it was asked for.
        let new = (has + 1).saturating_sub(first) as usize;
        for heard in heard.heard(self.reader.view().generation(), boot).skip(new) {
            // One this build cannot read changes nothing it could show.
            if let Some(heard) = heard {
                self.take(heard, told);
            }
        }
        self.stands = Stands::Follows { seq: has.max(last) };
    }

    fn take(&mut self, heard: Heard, told: &mut dyn FnMut(Told)) {
        let content = crate::pane_update::input_changes_content(heard.input());
        let update = self.reader.hear(heard);
        told(Told::Changed { update, content });
    }

    /// Something was heard that it was not told: it is opened again.
    fn lose(&mut self) {
        if let Stands::Follows { .. } = self.stands {
            self.stands = Stands::Unasked { after: None };
            self.unread = None;
        }
    }

    fn wait(&mut self, why: String) {
        let waited = self.unread.as_ref().map(|unread| unread.waited);
        let waited = waited.map_or(AGAIN.0, |waited| (waited * 2).min(AGAIN.1));
        let again = Some(clock::instant() + waited);
        self.unread = Some(Unread { why, again, waited });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::ThreadFixture;

    const THREAD: ThreadId = ThreadId::new(1);

    fn hear(follower: &mut Follower, message: ServerMessage) {
        follower.hear(message, clock::instant(), &mut |_| {});
    }

    fn unread(error: Option<&str>) -> ServerMessage {
        ServerMessage::Unread { thread: THREAD, number: None, error: error.map(Into::into) }
    }

    /// The Server no longer has what a window missed, and cannot read what
    /// opens the Thread in its place: the window says so and asks again.
    #[test]
    fn a_resume_whose_opening_cannot_be_read_is_asked_for_again() {
        let time = ThreadFixture::install(clock::now());
        let mut follower = Follower { opened: true, ..Follower::default() };
        follower.stands = Stands::Follows { seq: 7 };
        follower.attached(true);
        let resumes = follower.say(THREAD, Some("boot"));
        assert!(matches!(resumes, Some(ClientMessage::Watch { resume: Some(_), .. })));

        hear(&mut follower, unread(Some("the disk is gone")));
        assert_eq!(follower.unread(), Some("the disk is gone"));
        assert_eq!(follower.say(THREAD, Some("boot")), None, "not at once");
        time.advance(AGAIN.0);
        let whole = Some(ClientMessage::Watch { thread: THREAD, resume: None });
        assert_eq!(follower.say(THREAD, Some("boot")), whole);

        // One whose turn never came is asked for at once.
        hear(&mut follower, unread(None));
        assert_eq!(follower.say(THREAD, Some("boot")), whole);
    }
}
