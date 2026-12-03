//! The art's clock. The prototype repaints an animated canvas on the first
//! display frame at least `ART.paint_ms` after its last paint; so does the
//! view showing one here. As it paints it asks for the display's next frame
//! ([`ArtClock::arm`]), and on that frame it is drawn again only if the
//! cadence has passed (every fifth frame at 60Hz), so the art costs one
//! view's redraw 12 times a second and nothing between.
//!
//! The clock stops when its window is not frontmost ([`ArtClock::new`]'s
//! observer starts it again when it is) and when the window is hidden,
//! where the display link stops and the frame never comes. Time runs from
//! one epoch for the whole app, so the magnet does not jump between the
//! launch screen and New thread. A capture holds it at its shot's moment
//! (`motion::held_loops`, or `FERRITE_ART_TIME` in a debug build), and under
//! reduced motion it stands still.

use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{App, Context, EntityId, Subscription, Window};

use super::field::STILL_TIME;
use crate::{motion, theme};

/// One view's clock: when it last painted a new moment, and which.
pub(crate) struct ArtClock {
    tick: Rc<Cell<Tick>>,
    _resume: Subscription,
}

#[derive(Clone, Copy, Default)]
struct Tick {
    painted: Option<Instant>,
    time: f64,
    /// A frame is asked for and not yet come.
    waiting: bool,
}

impl ArtClock {
    /// The clock of the view `cx` builds, drawn again as its window comes
    /// to the front.
    pub fn new<V: 'static>(window: &mut Window, cx: &mut Context<V>) -> Self {
        let tick = Rc::default();
        #[cfg(any(test, feature = "test-support"))]
        testing::CLOCKS.with(|clocks| {
            clocks
                .borrow_mut()
                .push((window.window_handle().window_id(), Rc::downgrade(&tick)))
        });
        Self {
            tick,
            _resume: cx.observe_window_activation(window, |_, window, cx| {
                if window.is_window_active() {
                    cx.notify();
                }
            }),
        }
    }

    /// The clock as a paint reads it, for the element the view renders.
    pub fn handle(&self) -> ArtTime {
        ArtTime(self.tick.clone())
    }
}

/// What a paint reads of its view's clock.
#[derive(Clone)]
pub(crate) struct ArtTime(Rc<Cell<Tick>>);

impl ArtTime {
    /// The field's time for this paint, in seconds: the moment painted
    /// last, or now once the cadence has passed since.
    pub fn now(&self, cx: &App) -> f64 {
        if let Some(held) = held(cx) {
            return held;
        }
        let now = cx.background_executor().now();
        let mut tick = self.0.get();
        if tick
            .painted
            .is_none_or(|at| now.saturating_duration_since(at) >= cadence())
        {
            tick.painted = Some(now);
            tick.time = since_epoch(now);
            self.0.set(tick);
        }
        tick.time
    }

    /// At paint, from the view showing the art: draw it again on the first
    /// display frame the cadence has passed by, unless the clock is held or
    /// the window is in the background.
    pub fn arm(&self, window: &Window, cx: &App) {
        let tick = self.0.get();
        if tick.waiting || held(cx).is_some() || !window.is_window_active() {
            return;
        }
        self.0.set(Tick {
            waiting: true,
            ..tick
        });
        wait(self.0.clone(), window.current_view(), window);
    }
}

fn wait(tick: Rc<Cell<Tick>>, view: EntityId, window: &Window) {
    window.on_next_frame(move |window, cx| {
        let mut now_tick = tick.get();
        now_tick.waiting = false;
        tick.set(now_tick);
        if !window.is_window_active() {
            return;
        }
        let now = cx.background_executor().now();
        let due = now_tick
            .painted
            .is_none_or(|at| now.saturating_duration_since(at) >= cadence());
        if due {
            cx.notify(view);
        } else {
            tick.set(Tick {
                waiting: true,
                ..now_tick
            });
            wait(tick, view, window);
        }
    });
}

fn cadence() -> Duration {
    Duration::from_millis(theme::ART.paint_ms)
}

/// Seconds since the app's art first read the clock.
fn since_epoch(now: Instant) -> f64 {
    thread_local! {
        static EPOCH: Cell<Option<Instant>> = const { Cell::new(None) };
    }
    let epoch = EPOCH.with(|epoch| {
        let at = epoch.get().unwrap_or(now);
        epoch.set(Some(at));
        at
    });
    now.saturating_duration_since(epoch).as_secs_f64()
}

/// The moment the art is held at, if it is: a capture's, or reduced
/// motion's still one.
pub(crate) fn held(cx: &App) -> Option<f64> {
    if let Some(held) = motion::held_loops() {
        return Some(held.script.as_secs_f64());
    }
    #[cfg(debug_assertions)]
    if let Some(at) = env_time() {
        return Some(at);
    }
    motion::reduced_motion(cx).then_some(STILL_TIME)
}

#[cfg(any(test, feature = "test-support"))]
pub mod testing {
    use std::{
        cell::{Cell, RefCell},
        rc::Weak,
    };

    use gpui::{Window, WindowId};

    use super::Tick;

    thread_local! {
        pub(super) static CLOCKS: RefCell<Vec<(WindowId, Weak<Cell<Tick>>)>> = RefCell::default();
    }

    /// How many of `window`'s art clocks have the display's next frame
    /// asked for: the frames the running art waits on, among those the
    /// window waits on.
    pub fn frames_asked(window: &Window) -> usize {
        let id = window.window_handle().window_id();
        CLOCKS.with(|clocks| {
            clocks
                .borrow()
                .iter()
                .filter(|(window, _)| *window == id)
                .filter_map(|(_, tick)| tick.upgrade())
                .filter(|tick| tick.get().waiting)
                .count()
        })
    }
}

/// `FERRITE_ART_TIME`: a capture's moment, in seconds.
#[cfg(debug_assertions)]
fn env_time() -> Option<f64> {
    static AT: std::sync::OnceLock<Option<f64>> = std::sync::OnceLock::new();
    *AT.get_or_init(|| {
        std::env::var("FERRITE_ART_TIME")
            .ok()
            .and_then(|value| value.trim().parse().ok())
    })
}
