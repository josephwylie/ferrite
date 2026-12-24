//! `scroll-back`: the wheel, from a long Thread's live end to its first line
//! and back down.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ferrite_client::cockpit::Cockpit;
use ferrite_core::activity::{Look, Subject};
use ferrite_core::search::{Needle, Reply, Request};
use ferrite_core::thread_log::page::Place;
use ferrite_core::transcript::BlockId;
use ferrite_core::ThreadKey;

use crate::scenarios::{beside, ms, percentile, wait_for, Before, Beside};
use crate::window::{self, Window};
use crate::{median, Sample};

const FRAME: Duration = Duration::from_micros(16_667);
/// What the wheel scrolls each frame: a screen of 1080 lines in nine of them.
const NOTCH: f32 = 120.;
/// How many frames in which nothing moves are the end of the way: many screens
/// of the wheel.
const STILL: usize = 30;
/// How many turns go by between two looks at the process's memory.
const TURNS: usize = 40;

/// The lowest prompt in the window: its turn, and where it stands.
fn prompt(window: &mut Window) -> Option<(usize, f32)> {
    let words = window.text("transcript-prompt").pop()?;
    let turn = words.split("step ").nth(1)?.split(' ').next()?.parse().ok()?;
    Some((turn, window.bounds("transcript-prompt")?.top().into()))
}

/// One way through the whole history, a notch of the wheel a frame.
#[derive(Default)]
struct Way {
    /// How long the window worked in each frame's time.
    frames: Vec<f64>,
    /// The frames that showed the end of the rows there are.
    waited: usize,
    /// The frames in which a prompt that stayed in view was found where the
    /// wheel took it, and the most that one was off by.
    held: usize,
    off: f32,
    memory: Vec<f64>,
}

impl Way {
    /// `notch` a frame until nothing moves any more.
    fn go(window: &mut Window, pane: &str, notch: f32) -> Self {
        let mut way = Self::default();
        let boundary = if notch > 0. { "earlier-boundary" } else { "later-boundary" };
        let mut still = 0;
        let mut measured = prompt(window).map(|(turn, _)| turn);
        let mut words = window.text(pane);
        while still < STILL && way.frames.len() < 100_000 {
            let before = prompt(window);
            let started = Instant::now();
            window.wheel(notch);
            let mut busy = started.elapsed();
            let wheel = busy;
            let (mut tasks, mut frame) = (Duration::ZERO, Duration::ZERO);
            while started.elapsed() < FRAME {
                let step = window.step();
                busy += step.busy();
                tasks += step.tasks;
                frame += step.frame;
                std::thread::sleep(Duration::from_millis(1));
            }
            if ms(busy) > 60. { eprintln!("SLOW {} {:.0} wheel {:.0} tasks {:.0} frame {:.0} waits {}", way.frames.len(), ms(busy), ms(wheel), ms(tasks), ms(frame), window.bounds(boundary).is_some()); }
            let after = prompt(window);
            let waits = window.bounds(boundary).is_some();
            let drawn = window.text(pane);
            still = if before == after && drawn == words && !waits { still + 1 } else { 0 };
            words = drawn;
            way.frames.push(ms(busy));
            way.waited += usize::from(waits);
            let Some(((was, from), (is, to))) = before.zip(after) else { continue };
            if was == is && !waits {
                way.held += 1;
                way.off = way.off.max((to - from - notch).abs());
            }
            if measured.is_none_or(|turn| turn.abs_diff(is) >= TURNS) {
                measured = Some(is);
                way.memory.push(private_mb());
            }
        }
        way.frames.truncate(way.frames.len() - still);
        way
    }

    fn report(&self, name: &str, sample: &mut Sample) {
        sample.set(&format!("{name}_frame_ms"), median(&self.frames));
        sample.set(&format!("{name}_frame_p99_ms"), percentile(&self.frames, 0.99));
        sample.set(&format!("{name}_frame_worst_ms"), percentile(&self.frames, 1.));
        let late = self.frames.iter().filter(|frame| **frame > ms(FRAME)).count();
        sample.set(&format!("{name}_frames_late"), late as f64);
        sample.set(&format!("{name}_frames_waited"), self.waited as f64);
        sample.set(&format!("{name}_off_px"), f64::from(self.off));
        for (at, memory) in self.memory.iter().enumerate() {
            sample.set(&format!("{name}_private_{at}_mb"), *memory);
        }
    }
}

fn private_mb() -> f64 {
    window::working_set_mb(std::process::id(), "PrivateMemorySize64")
}

/// The first row `core` draws of `thread`, and whether it is the first there is.
fn first(core: &Cockpit, thread: ThreadKey) -> Option<(BlockId, bool)> {
    let drawn = core.thread(thread)?.drawn(&Subject::Main)?;
    let first = drawn.rows().next()?.id;
    Some((first, drawn.starts))
}

fn until(core: &mut Cockpit, what: &'static str, mut done: impl FnMut(&Cockpit) -> bool) {
    ferrite_core::doorbell::until(what, || {
        core.pump();
        done(core)
    });
}

/// The same history with no window over it: from a look at the first row drawn
/// until those above it are here, all the way up; then from the live end to its
/// first line at once; then a search of all of it.
fn over_the_link(core: &mut Cockpit, thread: ThreadKey, sample: &mut Sample) {
    core.draws_transcripts([thread]);
    until(core, "its last rows never came", |core| first(core, thread).is_some());
    let (mut above, mut most) = (Vec::new(), 0);
    while let Some((row, false)) = first(core, thread) {
        let asked = Instant::now();
        if !core.look(thread, &Subject::Main, Look::Rows(row..=row)) {
            until(core, "no rows above came", |core| first(core, thread).is_some_and(|(is, _)| is != row));
        }
        above.push(ms(asked.elapsed()));
        let drawn = core.thread(thread).and_then(|open| Some(open.drawn(&Subject::Main)?.rows().count()));
        most = most.max(drawn.unwrap_or(0));
    }
    sample.set("above_ms", median(&above));
    sample.set("above_worst_ms", percentile(&above, 1.));
    sample.set("above_looks", above.len() as f64);
    sample.set("most_rows_drawn", most as f64);

    core.look(thread, &Subject::Main, Look::End);
    until(core, "the end never came", |core| {
        core.thread(thread).and_then(|open| open.drawn(&Subject::Main)).is_some_and(|drawn| drawn.ends)
    });
    let asked = Instant::now();
    core.look(thread, &Subject::Main, Look::To(BlockId::first(Place::at(0))));
    until(core, "its first line never came", |core| first(core, thread).is_some_and(|(_, starts)| starts));
    sample.set("to_start_ms", ms(asked.elapsed()));

    let needle = Needle { text: "step 0 of".into(), match_case: false };
    let asked = Instant::now();
    let request = Request::Within { thread: thread.thread(), subject: Subject::Main, needle };
    let mut ask = core.search(thread.machine(), request);
    let mut found = None;
    until(core, "the search was never answered", |_| {
        found = ask.answer();
        found.is_some()
    });
    sample.set("find_ms", ms(asked.elapsed()));
    let Some(Ok(Reply::Within(found))) = found else {
        panic!("the search failed");
    };
    if found.rows.len() != 1 {
        eprintln!("bench: the first prompt was found {} times", found.rows.len());
        sample.errors += 1;
    }
}

pub fn scroll_back(kept: PathBuf) -> Sample {
    let Beside { mut window, server: _server, long, marker, log_bytes, store, .. } = beside(&kept, Before::Revived);
    let mut sample = Sample::default();
    let shown = window.click(&format!("nav-thread-{long}")) && wait_for(&mut window, &marker, Duration::from_secs(60));
    if !shown {
        eprintln!("bench: the long Thread was never drawn");
        sample.errors += 1;
        return sample;
    }
    window.run_for(Duration::from_millis(500));
    sample.set("private_open_mb", private_mb());
    let pane = format!("pane-body-{long}");
    let up = Way::go(&mut window, &pane, NOTCH);
    window.shot("scroll-back-start");
    if prompt(&mut window).is_none() || !window.text("transcript-prompt").iter().any(|words| words.contains("step 0 of")) {
        eprintln!("bench: the wheel never came to the first prompt");
        sample.errors += 1;
    }
    sample.set("private_start_mb", private_mb());
    let down = Way::go(&mut window, &pane, -NOTCH);
    window.shot("scroll-back-end");
    if !window.answer_shows(&marker) {
        eprintln!("bench: the wheel never came back to the last answer");
        sample.errors += 1;
    }
    sample.set("private_back_mb", private_mb());
    up.report("up", &mut sample);
    down.report("down", &mut sample);
    if up.held == 0 || down.held == 0 {
        eprintln!("bench: no prompt was followed from one frame to the next");
        sample.errors += 1;
    }

    let mut core = window::attach(&store);
    let thread = ThreadKey::new(core.first_machine(), long);
    over_the_link(&mut core, thread, &mut sample);
    sample.work = format!(
        "log {log_bytes} bytes, {} frames up and {} down, a prompt followed over {} and {}",
        up.frames.len(),
        down.frames.len(),
        up.held,
        down.held
    );
    sample
}
