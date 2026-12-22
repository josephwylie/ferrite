//! A row of tabs that scrolls sideways when it overflows: the Panel's head
//! row and the Files tool's file tabs share it. The wheel's vertical turn
//! scrolls the row, a chevron at each end with more to show eases it by
//! `tab_scroll_step` (it jumps under reduced motion), and `reveal` brings a
//! tab into view. The row reveals the shown tab itself whenever that, the
//! number of tabs or the row's own width changes. Each rests with a whole
//! tab at the row's start; the tail `settle` answers gives the row's end
//! room to. Once the row overflows both chevron slots stay in the layout,
//! the end with nothing more dimmed and inert, so the viewport never changes
//! width as a chevron comes and goes.

use std::cell::Cell;
use std::ops::Deref;

use ferrite_core::ThreadKey;
use gpui::component::button::Button;
use gpui::prelude::*;
use gpui::{px, ScrollHandle, ScrollWheelEvent, Window};

use crate::components::{icon_button_as, IconSize, IconState};
use crate::icons;
use crate::motion::{self, Tween};
use crate::theme::*;

/// The chevrons' size: each slot takes its square from the row.
const CHEVRON: IconSize = IconSize::Compact;

/// How far a chevron scrolls a row showing `visible` of its tabs.
pub fn tab_scroll_step(visible: f32) -> f32 {
    (visible * SURFACE_TAB_SCROLL_SHARE).max(SURFACE_TAB_SCROLL_MIN)
}

/// Which end of the row a chevron stands at.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    fn toward(self) -> f32 {
        match self {
            Self::Left => -1.,
            Self::Right => 1.,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            Self::Left => icons::BACK,
            Self::Right => icons::CHEVRON_RIGHT,
        }
    }
}

/// Which tab a row shows: tab `at` of the `tabs` that `thread` has in it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Shown {
    pub thread: ThreadKey,
    pub at: usize,
    pub tabs: usize,
}

#[derive(Default)]
pub struct TabScroll {
    handle: ScrollHandle,
    /// The ease to where a chevron sent the row, until the frame that lands
    /// it lets it go.
    tween: Cell<Option<Tween>>,
    /// Whether the chevron slots are in the layout, settled once a frame.
    slotted: Cell<bool>,
    /// How wide the row's tail is drawn, settled once a frame.
    tail: Cell<f32>,
    /// The tab `reveal` asked for, until a frame draws the row where it
    /// was aimed. An aim lands in the next frame's layout, but a row can
    /// move or narrow after it (the chevron slots come in a frame later,
    /// the Panel rides to another width), so it is aimed again from each
    /// frame that moved it.
    revealing: Cell<Option<Reveal>>,
    /// The shown tab and the row's room when it was last revealed for them.
    kept: Cell<Option<(Shown, i32)>>,
}

#[derive(Clone, Copy)]
struct Reveal {
    ix: usize,
    /// The row as drawn when the latest aim was made.
    aimed: gpui::Bounds<gpui::Pixels>,
    stage: Stage,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// No frame has drawn the row since the aim.
    Asked,
    /// A frame drew it; the next checks it landed.
    Drawn,
    /// That next frame is asked for. A row hidden before it comes stays
    /// here, asking for nothing, until it is drawn again.
    Due,
}

impl Deref for TabScroll {
    type Target = ScrollHandle;

    fn deref(&self) -> &ScrollHandle {
        &self.handle
    }
}

impl TabScroll {
    fn at(&self) -> f32 {
        -f32::from(self.handle.offset().x)
    }

    fn most(&self) -> f32 {
        f32::from(self.handle.max_offset().x).max(0.)
    }

    fn set(&self, at: f32) {
        self.handle
            .set_offset(gpui::point(px(-at), self.handle.offset().y));
    }

    /// Draw the ease's frame and decide whether the chevron slots stand:
    /// called once as the row is built. The row overflows when its tabs are
    /// wider than the row would be without the slots, which the viewport,
    /// the most it scrolls and the slots' own width recover whichever state
    /// the last frame drew.
    ///
    /// Reveals `shown` when it, or the room the last frame gave the row, is
    /// not what it was last revealed for.
    ///
    /// Answers the row's tail, the room after its last tab that lets it rest
    /// on a whole tab at its end too. It must be the row's last child: the
    /// next frame takes its width off what the row scrolls, so a row without
    /// it never settles, and it asks for that frame when this one gives the
    /// row other room.
    #[must_use = "the tail is the row's last child"]
    pub fn settle(&self, shown: Option<Shown>, cx: &gpui::App) -> impl IntoElement {
        let slots = if self.slotted.get() { 2. * CHEVRON.side() } else { 0. };
        let room = room(&self.handle, slots);
        let kept = shown.map(|shown| (shown, room));
        if kept != self.kept.replace(kept) {
            if let Some(shown) = shown {
                self.reveal(shown.at);
            }
        }
        let most = self.most() - self.tail.get();
        let slotted = most > slots + 0.5;
        let tail = if slotted { self.start_from(most).map_or(0., |start| start - most) } else { 0. };
        let moved = (self.tail.replace(tail) - tail).abs() > 0.5;
        let resized = self.slotted.replace(slotted) != slotted || moved;
        match self.revealing.take() {
            Some(reveal) if reveal.stage == Stage::Asked => {
                self.revealing.set(Some(Reveal { stage: Stage::Drawn, ..reveal }));
            }
            // The last frame drew the row other than the aim read it, or this
            // one narrows or widens it by the slots.
            Some(reveal) if resized || self.handle.bounds() != reveal.aimed => {
                self.aim(reveal.ix, Stage::Drawn);
            }
            Some(_) => {
                if let Some(start) = self.start_from(self.at()) {
                    self.set(start);
                }
            }
            None => {}
        }
        if let Some(tween) = self.tween.get() {
            let now = cx.background_executor().now();
            let reduced = motion::reduced_motion(cx);
            self.set(tween.value(now, reduced));
            if !tween.running(now, reduced) {
                self.tween.set(None);
            }
        }
        let handle = self.handle.clone();
        let slots = if slotted { 2. * CHEVRON.side() } else { 0. };
        gpui::canvas(
            move |_, window, _| {
                if self::room(&handle, slots) != room {
                    window.request_animation_frame();
                }
            },
            |_, _, _, _| {},
        )
        .flex_shrink_0()
        // The row's gap stands before it.
        .ml(px(-S1))
        .w(px(tail))
    }

    /// Where the tabs start, as the last frame laid them out.
    fn starts(&self) -> impl Iterator<Item = f32> + '_ {
        let row = self.handle.bounds();
        let end = f32::from(row.size.width) + self.most() - self.tail.get();
        (0..self.handle.children_count())
            .filter_map(|ix| self.handle.bounds_for_item(ix))
            .map(move |tab| f32::from(tab.left() - row.left()))
            .filter(move |start| *start < end - 0.5)
    }

    /// The first tab's start at or past `at`.
    fn start_from(&self, at: f32) -> Option<f32> {
        self.starts().find(|start| *start >= at - 0.5)
    }

    /// Whether the row is mid-ease or owes a reveal the frame that checks
    /// its aim: the frame must be drawn again. Read once a frame, it asks
    /// for each such frame once.
    pub fn running(&self, cx: &gpui::App) -> bool {
        let due = match self.revealing.get() {
            Some(reveal) if reveal.stage == Stage::Drawn => {
                self.revealing.set(Some(Reveal { stage: Stage::Due, ..reveal }));
                true
            }
            _ => false,
        };
        due || self.tween.get().is_some_and(|tween| {
            tween.running(cx.background_executor().now(), motion::reduced_motion(cx))
        })
    }

    /// A chevron's press: the row eases `side`ward by `tab_scroll_step` of
    /// what shows.
    pub fn ease(&self, side: Side, cx: &gpui::App) {
        let visible = f32::from(self.handle.bounds().size.width);
        let at = self.at();
        let to = at + side.toward() * tab_scroll_step(visible);
        // Short of the step, so that no tab is passed over; a tab wider
        // than it is passed whole.
        let rest = match side {
            Side::Left => self.start_from(to).filter(|start| *start < at - 0.5),
            Side::Right => self
                .starts()
                .take_while(|start| *start <= to + 0.5)
                .filter(|start| *start > at + 0.5)
                .last()
                .or_else(|| self.start_from(to)),
        };
        self.ease_to(rest.unwrap_or(to), cx);
    }

    /// The keyboard came to `stop`, drawn in the row: the row eases until
    /// it shows whole, as a chevron's press would have brought it.
    pub fn ease_into_view(&self, stop: gpui::Bounds<gpui::Pixels>, cx: &gpui::App) {
        let view = self.handle.bounds();
        let at = self.at();
        let to = if stop.left() < view.left() {
            at - f32::from(view.left() - stop.left())
        } else if stop.right() > view.right() {
            at + f32::from(stop.right() - view.right())
        } else {
            return;
        };
        // A chevron hides at its end, so what it covered is room too: a
        // stop that near the end brings the end into view.
        let chevron = CHEVRON.side() + S2;
        let most = self.most();
        let to = if to <= chevron {
            0.
        } else if to >= most - chevron {
            most
        } else {
            self.start_from(to).unwrap_or(to)
        };
        self.ease_to(to, cx);
    }

    fn ease_to(&self, to: f32, cx: &gpui::App) {
        self.revealing.set(None);
        self.tween.set(Some(Tween::retarget(
            self.tween.take(),
            self.at(),
            to.clamp(0., self.most()),
            motion::TAB_SCROLL,
            cx.background_executor().now(),
            motion::reduced_motion(cx),
        )));
    }

    /// The wheel's vertical turn scrolls the row sideways, and stops a
    /// chevron's ease. Whether it did.
    pub fn wheel(&self, event: &ScrollWheelEvent, window: &Window) -> bool {
        let delta = event.delta.pixel_delta(window.line_height());
        if delta.y.abs() <= delta.x.abs() {
            return false;
        }
        self.tween.set(None);
        self.revealing.set(None);
        self.set((self.at() - f32::from(delta.y)).clamp(0., self.most()));
        true
    }

    /// Bring child `ix` of the row into view when it is next drawn.
    pub fn reveal(&self, ix: usize) {
        self.tween.set(None);
        self.aim(ix, Stage::Asked);
    }

    /// Scroll child `ix` into view as the next frame lays the row out.
    fn aim(&self, ix: usize, stage: Stage) {
        self.revealing.set(Some(Reveal {
            ix,
            aimed: self.handle.bounds(),
            stage,
        }));
        self.handle.scroll_to_item(ix);
    }

    /// Whether the chevron slots stand at the row's ends.
    pub fn overflowing(&self) -> bool {
        self.slotted.get()
    }

    /// Whether there is more to show past `side`.
    pub fn more(&self, side: Side) -> bool {
        match side {
            Side::Left => self.at() > 0.5,
            Side::Right => self.at() < self.most() - 0.5,
        }
    }
}

/// The row's width in whole pixels, as if it had no chevron slots.
fn room(row: &ScrollHandle, slots: f32) -> i32 {
    (f32::from(row.bounds().size.width) + slots).round() as i32
}

/// The chevron at `side`'s end, named `<prefix>-left` or `<prefix>-right`
/// and calling `press` while the row has more that way, disabled and named
/// `…-spent` while it has not. Either way a press on it never reaches the
/// title bar beneath. `None` while the row does not overflow.
pub fn chevron(
    prefix: &str,
    side: Side,
    scroll: &TabScroll,
    press: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    cx: &gpui::App,
) -> Option<Button> {
    if !scroll.overflowing() {
        return None;
    }
    let (id, state) = if scroll.more(side) {
        (format!("{prefix}-{}", side.name()), IconState::Plain)
    } else {
        (format!("{prefix}-{}-spent", side.name()), IconState::Disabled(None))
    };
    let label = format!("Scroll tabs {}", side.name());
    let chevron = icon_button_as(id, side.glyph(), CHEVRON, label, state, cx)
        // The keyboard reaches a hidden tab by moving to it, which reveals it.
        .tab_stop(false)
        .occlude()
        .on_click(press);
    Some(chevron)
}
