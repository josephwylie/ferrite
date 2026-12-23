//! How a row appended live comes in: the bubble's pop, a step's rise, the
//! streamed answer's fade, and what a turn's end brings rising slower.

use std::time::Instant;

use gpui::App;

use super::rows::{RowId, RowKind, TranscriptRows};
use super::TranscriptView;

impl TranscriptView {
    /// Stamp the rows that now follow what was the newest content: appended
    /// live. The working row and the Decision after them do not arrive.
    /// An empty transcript's first rows are its first paint, unless the
    /// operator's send put them there (`sent`). A row in `previous` was
    /// there, and so was a prompt just `read`.
    pub(super) fn note_arrivals(
        &mut self,
        tail: Option<RowId>,
        sent: bool,
        previous: &TranscriptRows,
        read: &[RowId],
        cx: &App,
    ) {
        let now = cx.background_executor().now();
        self.arrivals.retain(|_, arrival| arrival.moving(now));
        let rows = self.rows.rows();
        let from = match tail {
            Some(tail) => match rows.iter().rposition(|row| *row.id() == tail) {
                Some(at) => at + 1,
                None => return,
            },
            None if sent => 0,
            None => return,
        };
        for row in &rows[from..] {
            let arrives = !row.kind().trails() || row.kind() == RowKind::Unread;
            if arrives && previous.position(row.id()).is_none() && !read.contains(row.id()) {
                self.arrivals.insert(
                    row.id().clone(),
                    Arrival::new(Entrance::of(row.kind()).spec(), now),
                );
            }
        }
    }

    /// A running turn just ended (its rows until now `previous`): its
    /// `Worked for` takes the place of its `Working for` and rises in.
    pub(super) fn note_turn_end(&mut self, previous: &TranscriptRows, cx: &App) {
        if let Some((fold, _)) = self.new_fold(previous) {
            let now = cx.background_executor().now();
            self.arrivals
                .insert(fold, Arrival::new(ferrite_ui::motion::RISE_FIN, now));
        }
    }

    /// The prompts that were on their way to the agent in `previous`: it has
    /// read them. Each keeps what its row had, its pop on the way in and its
    /// place at the top of the view.
    pub(super) fn note_read(&mut self, previous: &TranscriptRows) -> Vec<RowId> {
        // Both newest first: a page of older history may come in the same
        // update, with prompts of its own.
        let trailing = previous.rows().iter().rev().take_while(|row| row.kind().trails());
        let read = trailing.filter(|row| row.kind() == RowKind::Unread && self.rows.position(row.id()).is_none());
        let prompts = self.rows.rows().iter().rev();
        let prompts = prompts.filter(|row| row.kind() == RowKind::Prompt && previous.position(row.id()).is_none());
        let mut now_prompts = Vec::new();
        for (unread, prompt) in read.zip(prompts) {
            let prompt = prompt.id().clone();
            if self.send_anchor.as_ref() == Some(unread.id()) {
                self.send_anchor = Some(prompt.clone());
            }
            if let Some(arrival) = self.arrivals.remove(unread.id()) {
                self.arrivals.insert(prompt.clone(), arrival);
            }
            now_prompts.push(prompt);
        }
        now_prompts
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn arrivals(&self) -> usize {
        self.arrivals.len()
    }

    /// How far the sent bubbles still popping in are (`arriving`).
    #[cfg(any(test, feature = "test-support"))]
    pub fn bubbles_arriving(&self, cx: &App) -> Vec<f32> {
        let now = cx.background_executor().now();
        self.arrivals
            .values()
            .filter(|arrival| {
                arrival.spec == ferrite_ui::motion::BUBBLE_IN && arrival.moving(now)
            })
            .map(|arrival| {
                arrival.drawn.map_or(0., |drawn| {
                    arrival
                        .spec
                        .progress_at(now.saturating_duration_since(drawn))
                })
            })
            .collect()
    }

    /// How far along each row still on its way in is now (0 until a frame
    /// draws it), read without starting a clock.
    #[cfg(any(test, feature = "test-support"))]
    pub fn arriving(&self, cx: &App) -> Vec<f32> {
        let now = cx.background_executor().now();
        self.arrivals
            .values()
            .filter(|arrival| arrival.moving(now))
            .map(|arrival| {
                arrival.drawn.map_or(0., |drawn| {
                    arrival
                        .spec
                        .progress_at(now.saturating_duration_since(drawn))
                })
            })
            .collect()
    }

    /// How far a live-appended row is into its motion, while it moves. Its
    /// clock starts on the frame that first draws it: the frame after a
    /// send or a turn's end is the heaviest there is, and a clock started
    /// at the change would have spent most of the entrance before a pixel
    /// of it showed. A row that arrives whole plays its whole fade, the
    /// turn's end or not; only streamed words land early (`landed_at`).
    pub(super) fn arrival(&mut self, row: &RowId, cx: &App) -> Option<f32> {
        if ferrite_ui::motion::reduced_motion(cx) {
            return None;
        }
        let now = cx.background_executor().now();
        let arrival = self.arrivals.get_mut(row)?;
        // The sent bubble pops where it lands, not on its way up: held at
        // its first frame, unstarted, until the send's ease is done.
        if self.scroll.easing() && self.send_anchor.as_ref() == Some(row) {
            *arrival = Arrival::new(arrival.spec, now);
            return Some(0.);
        }
        arrival.drawn(now)
    }

    /// A streamed fade's linear progress, landing with the turn's end.
    fn streamed_progress(&self, at: Instant, now: Instant) -> f32 {
        gpui::base::text::fade_progress(
            at,
            now,
            ferrite_ui::motion::STREAM_FADE.duration(),
            self.landing(),
        )
    }

    /// The turn's end, and how quickly what still fades lands from it.
    fn landing(&self) -> Option<(Instant, std::time::Duration)> {
        self.landed_at
            .map(|ended| (ended, ferrite_ui::motion::STREAM_LAND))
    }

    /// Whether the streaming answer's newest words still fade at `now`.
    pub(super) fn streaming_fade(&self, now: Instant) -> bool {
        self.streamed_at
            .is_some_and(|at| self.streamed_progress(at, now) < 1.)
    }

    /// When the turn ended, while the newest answer's words still land.
    pub(super) fn answer_landing(&self, cx: &App) -> Option<Instant> {
        let now = cx.background_executor().now();
        self.landed_at
            .filter(|_| self.input.presentation.working.is_none() && self.streaming_fade(now))
    }

    /// Whether the rows still move (one arriving, a turn's work folding, a
    /// programmatic scroll): the transcript asks for its next frame, from
    /// this one place. The streaming answer's row asks for its own.
    pub(super) fn fading(&self, cx: &App) -> bool {
        if ferrite_ui::motion::reduced_motion(cx) {
            return false;
        }
        let now = cx.background_executor().now();
        self.scroll.easing()
            || self.arrivals.values().any(|arrival| arrival.moving(now))
            || self.fold_away.is_some()
    }
}

/// A row appended live, on its way in: noted when it arrived, its clock
/// started by the first frame that draws it ([`Arrival::drawn`]).
#[derive(Clone, Copy, Debug)]
pub(super) struct Arrival {
    spec: ferrite_ui::motion::MotionSpec,
    noted: Instant,
    drawn: Option<Instant>,
}

impl Arrival {
    pub(super) fn new(spec: ferrite_ui::motion::MotionSpec, now: Instant) -> Self {
        Self {
            spec,
            noted: now,
            drawn: None,
        }
    }

    /// Whether it still moves at `now`: drawn, for its spec's length; not
    /// yet drawn (scrolled away, say), for as long from its arrival, after
    /// which it simply stands there when it is.
    pub(super) fn moving(&self, now: Instant) -> bool {
        let since = self.drawn.unwrap_or(self.noted);
        now.saturating_duration_since(since) < self.spec.duration()
    }

    /// Drawn now: how far into its motion, while it moves. The first draw
    /// starts its clock.
    pub(super) fn drawn(&mut self, now: Instant) -> Option<f32> {
        if self.drawn.is_none() && self.moving(now) {
            self.drawn = Some(now);
        }
        let drawn = self.drawn?;
        self.moving(now)
            .then(|| self.spec.progress_at(now.saturating_duration_since(drawn)))
    }
}

/// How a row appended live comes in: the operator's bubble pops in over
/// `BUBBLE_IN` (`motion::bubble_face`); a step rises over `RISE_IN` and a
/// next steps over `RISE_FIN` (`motion::rise_face`); what the agent streams
/// fades in over `STREAM_FADE`, opacity only.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Entrance {
    Pop,
    Rise(ferrite_ui::motion::MotionSpec),
    Fade,
}

impl Entrance {
    pub(super) fn of(kind: RowKind) -> Self {
        match kind {
            RowKind::Prompt | RowKind::Unread => Self::Pop,
            RowKind::Activity | RowKind::Group | RowKind::Agents | RowKind::Reasoning => {
                Self::Rise(ferrite_ui::motion::RISE_IN)
            }
            RowKind::TurnFold | RowKind::NextSteps => Self::Rise(ferrite_ui::motion::RISE_FIN),
            _ => Self::Fade,
        }
    }

    fn spec(self) -> ferrite_ui::motion::MotionSpec {
        match self {
            Self::Pop => ferrite_ui::motion::BUBBLE_IN,
            Self::Rise(spec) => spec,
            Self::Fade => ferrite_ui::motion::STREAM_FADE,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Arrival;
    use ferrite_ui::motion::{BUBBLE_IN, STREAM_FADE};
    use std::time::{Duration, Instant};

    /// A row's entrance starts on the frame that first draws it, however
    /// long the frame after its arrival took: the whole entrance plays.
    #[test]
    fn an_arrival_starts_its_clock_on_its_first_draw() {
        let noted = Instant::now();
        let ms = |ms: u64| noted + Duration::from_millis(ms);
        let mut arrival = Arrival::new(BUBBLE_IN, noted);
        assert_eq!(
            arrival.drawn(ms(200)),
            Some(0.0),
            "drawn late, from its start"
        );
        let half = arrival.drawn(ms(200) + BUBBLE_IN.duration() / 2).unwrap();
        assert!(half > 0.0 && half < 1.1, "mid-entrance: {half}");
        assert!(arrival.moving(ms(200) + BUBBLE_IN.duration() - Duration::from_millis(1)));
        assert_eq!(
            arrival.drawn(ms(200) + BUBBLE_IN.duration()),
            None,
            "landed"
        );
    }

    /// A row never drawn (scrolled away) asks for frames no longer than
    /// its entrance would have run, and then simply stands there.
    #[test]
    fn an_arrival_never_drawn_stops_asking() {
        let noted = Instant::now();
        let mut arrival = Arrival::new(STREAM_FADE, noted);
        assert!(arrival.moving(noted + STREAM_FADE.duration() / 2));
        let late = noted + STREAM_FADE.duration();
        assert!(!arrival.moving(late));
        assert_eq!(arrival.drawn(late), None, "drawn after: no entrance");
    }
}
