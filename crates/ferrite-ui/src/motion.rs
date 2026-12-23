//! The motion kit: one-shot elements on the executor's clock ([`Played`]),
//! plus the clocks gpui does not give us — a throttled, shared pulse for
//! loops, a hover blend for colour, and interruptible tweens. Every clock
//! asks for its frames through the view that redraws it most cheaply
//! ([`frames_through`]). The machinery was ported from Zeron (MIT, (c) 2026
//! Wing). The timings are `theme.rs`'s: the README's rows in its base
//! block, Ferrite's own in its motion section; this module turns each into
//! a [`MotionSpec`].
//!
//! The rules every animated surface follows: what arrives on its own
//! animates in, never on first paint or scroll-back; a state the operator
//! can flip back retargets from where it is; every animation has a static
//! end state that says the same thing; a window with nothing animating
//! schedules no frame; and a frame redraws only what moves.
//!
//! # Catalog
//!
//! Each animation, its spec, and the Ferrite surface it applies to.
//!
//! | Motion | Spec | Ferrite surface |
//! | --- | --- | --- |
//! | button hover | [`HOVER_FADE`] 150ms `ease` | a button's ground (`components::faded_button`, the pointer roles' controls, a board seam's line, the transcript's links and jump button): it blends in and out ([`hover_listener`]) |
//! | button press | [`PRESS`] 120ms `ease` to 0.97, both ways | a kit button (`components::faded_button`) squishes while held and comes back ([`pressable_lifting`]) |
//! | row hover | [`HOVER_ROW`] 120ms `ease` | a nav row, the sidebar's own buttons and headings, a menu row, a float or palette row ([`hover_row`]) |
//! | selection move | none | the nav's one selection ground (`SEL`) moves at once: selection is keyboard-rate |
//! | toasts | [`TOAST`] 200ms ease-out, its own height in / to 0.85 out | the Needs-you toast (FL-18), standing in the top right corner of the board, drops in from the edge above it ([`toast_in`]); one that goes on its own fades away shrinking, drawn as a face that answers no pointer ([`toast_out`], [`Exits`]). The kit's toasts (the Server and update toasts) move the same way on the same two tokens (`DefaultToastMotion`; the card through Ferrite's patch to the vendored gpui-component) |
//! | loops | pulse clock / display | the Composer's caret blink and the spinners ride [`loop_phase`] (one timer on a ~30fps grid, woken only when a loop's picture changes, parks) instead of a per-frame repeat; the working marks (the working line, nav, Pane heads, plan steps), whose orbs move at every instant, and the working line's shimmer, whose crest does, ride [`frame_loop`]: the display's rate, one request a frame for the window, only while one can be seen; no dot breathes |
//! | menus | [`MENU_IN`] 100ms / [`MENU_OUT`] 80ms `ease`, 0.98 → 1 about the edge it hangs on, `MOTION_MENU_SHIFT` off its opener | the context menu and an answer's or an output's menu come in ([`float_in`]); the context menu goes as a face no pointer finds ([`float_gone`]); an answer's and an output's snap shut. Keys select at once |
//! | Composer menus | [`COMPOSER_MENU`] 180ms ease-out, `MOTION_RISE_DROP` | the `/`, `@` and `$` menu rises into place over the Composer's card as it opens ([`rise_in`]); it goes at once, and re-filtering it moves nothing |
//! | popovers | [`POPOVER_IN`] 120ms / [`POPOVER_OUT`] 100ms `ease`, as a menu | the model picker, the permission menu and the plan, checks and session cards come in ([`float_in`]); all but the model picker (its search and focus are its own) go as a face no pointer finds ([`float_gone`]); opening one again draws the open one alone. Under reduced motion all snap |
//! | dialog | [`DIALOG`] 200ms `ease`, 0.98 ↔ 1 | the Settings and Project sheets, in ([`dialog_in`]) and out ([`dialog_out`]), over their veil fading both ways with them ([`veil_in`], [`veil_out`]) |
//! | sheet resize | [`DIALOG`] 200ms, width and height | the setup sheet's card (`cockpit/placement_view/card_size.rs`) between its faces (where a copy goes, how far it is, what it did) and as its folder browser opens: an interruptible [`Tween`] each way to the height its content was laid out at, clipped on the way; the new face's content swaps in ([`swap_in`]); reduced motion lands it |
//! | palette | [`DIALOG`] in from its top, [`PALETTE_OUT`] 120ms out | the palette and the shortcuts sheet ([`dialog_in_casting`], [`float_out`]), their veil fading over [`PALETTE_VEIL`] 50ms both ways |
//! | tooltip | [`TOOLTIP_IN`] 120ms ease-snap, 0.98 → 1 | every tooltip (`menu::tooltip`, [`tooltip_in_over`]) after gpui's 300ms delay; the next one within 200ms shows at once, with no entrance. No exit: gpui drops a tooltip on its frame |
//! | nav tooltip | [`NAV_TOOLTIP_IN`] 150ms standard, 0.98 → 1 | the nav's tooltips (`menu::nav_tooltip`, `nav::NavTooltip`), T3's: 12px, after 150ms, the next within 400ms at once; scrolling the list dismisses one. No exit, as above |
//! | nav list | [`NAV_LIST`] 150ms CSS `ease-out`, ±40px | the nav's rows (`nav::flip::ListMotion`, T3's `Sidebar.motion.ts`): a row that moves slides from its old top, one that enters fades in from 40px above (or rides the moved row above it), one that leaves is drawn as a ghost fading 40px down; a move cut short carries on from where it is. Never on first paint, a shelf toggle, a drag, reduced motion, or an update fading more than 40 rows |
//! | shelf fold | [`FOLD`] 150ms CSS `ease-out`, height and opacity | a nav shelf's body (Working, Snoozed, Parked) opens and shuts clipped (`fold_body`, a [`Reveal`] per shelf), the headings below following it every frame while the list's own motion stands still; a reversal turns round from the frame on screen; the shown Thread's row never moves; reduced motion snaps; its chevron turns with it over [`CHEVRON`] |
//! | slim row action | [`HOVER_REVEAL`] 150ms standard | under the pointer a slim row's time fades out and its Revive or Wake fades in; its badge comes up from 40% greyscale |
//! | undo notice | [`UNDO_NOTICE`] 200ms Tailwind `ease-out` | the foot's `Parked, Undo ⌘Z` fades in, and out before it goes |
//! | thread-state line | [`LINE_IN`] 150ms Tailwind `ease-out`, opacity only | the background-work line at the transcript's foot fades in when work begins; it goes at once |
//! | sidebar (cmd-B), Review, right panel | [`SLIDE`] 200ms CSS `ease-out` | the nav column, the Review's and the Panel's slide open and shut (`cockpit::columns`), each column's face laid out at its width at rest and clipped so it never re-wraps: the board follows the drawn width every frame, a reversal turns around from the width on screen, and what is sliding out takes no input. A drag, a maximize and a width floor change still land at once; reduced motion lands every one |
//! | nav card recede | [`HOVER_REVEAL`] 150ms standard, opacity only | a receded working Thread card (70%) comes up to full under the pointer or the nav's keyboard cursor and goes back as it leaves; its fill and its hover strip snap; reduced motion snaps it too |
//! | zoom | [`IMAGE_ZOOM`] 240ms | the image viewer's zoom (`image_viewer.rs`): a click between fit and actual size and ⌘= ⌘- ⌘0 ease the picture's scale with an interruptible [`Tween`] on its logarithm, the point under the pointer held still; a pinch and a pan follow the hand with no ease |
//! | image in | [`FADE_QUICK`] 150ms | an image that lands in the viewer after its preview is up fades in; one replacing another crossfades with it (opacity only) |
//! | chevron rotate | [`CHEVRON`] 200ms standard | every disclosure chevron (the transcript's step rows, a subagent card's, the nav's shelves, the Panel's folds) turns its quarter as its fold flips ([`settled`]); the folds themselves snap, as Claude's tool steps do. A turn's `Worked for` chevron never turns, as the prototype's does not |
//! | stream fade | [`STREAM_FADE`] 500ms ease-out; a row opacity only, a streamed word also sharpening from a 4px blur and rising 2px (`arrival`) | every other transcript row appended at the tail while the operator watches, and each run of words streaming into an answer (`TextView::fresh`); a row's clock starts on the frame that first draws it, and a row that arrives whole plays its whole fade; at turn end a streamed run with more than [`STREAM_LAND`] left lands within it; never first paint, a history window growing at its head, or scroll-back |
//! | bubble pop | [`BUBBLE_IN`] 450ms overshoot | the operator's prompt bubble appended at the tail, a new Thread's first included: opacity, scale 0.92 → 1 from its right edge, a 6px rise ([`bubble_face`]) |
//! | step rise | [`RISE_IN`] 350ms ease-out | a step row (a call, a group, a thought, a note) appended to a running turn fades in rising 5px ([`rise_face`]), the prototype's `.srow` |
//! | turn end | [`RISE_FIN`] 450ms ease-out, [`FOLD_AWAY`] 380ms standard | the turn's `Worked for` and its next steps rise in as its steps fold away under it: each step row on screen shuts with [`fold_body`], its gap with it, and only then do the rows go (the prototype's `.fin` and `.work.folding`) |
//! | request card | [`RISE_IN`] 350ms ease-out | a request card (an approval, a question, a form, a link) arriving at the transcript's foot rises in as a step row does ([`rise_in`]); answered, it goes at once |
//! | label roll | [`MORPH`] 180ms | the working line's words when they change ([`morph`]) |
//! | message actions | [`HOVER_REVEAL`] 150ms standard, in and out | a message's actions under the pointer ([`hover_listener_with`]), the prototype's `.hact` |
//! | send scroll | `MOTION_SCROLL_MAX_MS` 200ms at most, [`EASE_STANDARD`] | a send's prompt eases up to the top of the transcript (`S6` below it) for Chromium's smooth-scroll length, `min(√Δpx, 12) / 60` s, re-measured each frame so rows growing under it are absorbed; any scroll by the operator stops it where it stands; the bubble's pop starts when it lands (`transcript/scroll.rs`) |
//! | scroll to end | shows `SCROLL_END_SHOW_DELAY_MS` 150ms after it is wanted, hides at once; its click rides the send scroll's ease to the tail | the transcript's Scroll to end pill: no fade either way, its ring blending over [`HOVER_FADE`] |
//! | chip in | [`CHIP_IN`] 300ms `cubic-bezier(.2,.9,.3,1)`, 0.95 → 1 about its centre | an attachment added to a draft's tray ([`chip_in`]); never what the tray held when it was first drawn, nor a sent prompt's |
//! | chip out | [`CHIP_OUT`] 160ms `ease`, its width to 0 as it fades, the row closing over it | an attachment or a citation taken off a draft's tray ([`slip_out`]): a ghost with no controls, under a cover that takes every press; none under reduced motion |
//! | find bar | [`FADE_QUICK`] 150ms, opacity only | the transcript's find bar fades in ([`fade_in`]); it goes at once |
//! | notices | [`FADE_QUICK`] 150ms, opacity only | a notice over or in the Composer (a draft's failed start) fades in ([`fade_in`]); it goes at once. A request card rises ([`rise_in`]), the queue strip has none |
//! | usage ring | [`USAGE_ARC`] 300ms / [`USAGE_INK`] 200ms, ease-out | the footer's plan-usage ring moving to a new reading ([`settle`]); first paint lands |
//! | row-in | [`ROW_IN`] 180ms, opacity only | a preview opening in the Panel, or another document replacing it ([`swap_in`]), and every other Panel tab's body when the operator picks the tab ([`swap_since`]), from 0.3; the outgoing body goes at once and hears nothing |
//! | scrollbar | `MOTION_SCROLLBAR_LINGER_MS` 1.4s + [`SCROLLBAR_FADE`] 100ms | a thumb appears on the first scroll frame, holds 1.4s, then fades, and widens 4 → 6px under the pointer (`scrollbar::step_widen`); idle, nothing is drawn |
//! | glyph art | `ART.paint_ms` 70ms cadence | the magnet behind New thread, the empty board and the launch screen repaints on the first display frame 70ms after its last paint, from a view of its own (`art`): never while the window is in the background or hidden; reduced motion holds a still frame |
//! | launch | [`LAUNCH_ENTER_IN`] 600ms `ease` after 1.2s; on Enter [`LAUNCH_PULL`] 750ms, [`LAUNCH_WORD_OUT`] 500ms, [`LAUNCH_ENTER_OUT`] 150ms, then [`ARRIVE`] 500ms ease-out after 720ms | the launch screen (`launch`): Enter fades in; pressed, the art zooms to 3.4 and out, the wordmark grows to 1.12 and out as its tracking opens, Enter fades, and the app arrives from 1.015 and 0. Reduced motion: Enter is there at once and the app at once |
//!
//! Kit-drawn surfaces (gpui-kit's `PopupMenu`, its dialogs) keep the kit's
//! own behaviour. A tool group's disclosure in the transcript opens without
//! a height tween, as Claude's tool steps do: its rows are one item of a
//! virtualized list inside a kit `Collapsible`, and an item mid-reveal
//! would clip rows the pointer can already reach.
//!
//! **What stays still** (T3 Code leaves these unanimated; do not add
//! motion to them): the Composer's height after a send clears it; the
//! scroll on a send's release to the tail, on Composer or footer growth
//! while following, on idle tail growth, on the anchor holding its place
//! as its own row resizes, and on restoring a thread's position; Scroll to
//! end's show and hide; a tool group's body (only its chevron turns);
//! streamed text's place (it fades, it never slides or scales); and the
//! sidebar's, the Panel's and the terminal drawer's widths.
//!
//! **What a frame costs.** gpui asks for an animation's next frame by
//! notifying the view drawing it, and redraws that view's ancestors with
//! it. A one-shot, a settled flip and a hover blend in the Cockpit's own
//! tree (its floats, the frame's controls) notify its `FrameTick` instead
//! ([`draw_frames_through`]), so they rebuild no cached part; one inside a
//! part (a Pane's Composer menu, a nav fold) rebuilds that part alone. A
//! loop draws in the loops overlay (ADR 0011). The Panel's ride and a
//! Review's slide redraw the frame around the parts instead, so only the
//! parts whose cells move are built again.
//!
//! # What gpui here cannot do, and what stands in
//!
//! Zeron runs a gpui fork; Ferrite runs gpui-kit 0.6 on gpui-pre. Dropped or
//! approximated:
//!
//! - **Scale is painted only.** `Styled::scale` (Ferrite's gpui patch,
//!   `Window::with_element_scale`) scales what an element paints about its
//!   centre, or about `Styled::scale_origin` (a CSS `transform-origin`).
//!   Its layout and hit area stay at rest, and a `deferred` draw or a loop
//!   hosted in the loops overlay inside it is not scaled.
//! - **Blur.** No filter on elements, so the icon swap's `blur(4px)` is
//!   dropped; opacity and scale carry it.
//! - **Frost.** A fork-only paint effect; not ported. An edge fade is a
//!   `linear_gradient` overlay in the surface's own fill (the transcript's
//!   top fade, `EDGE_FADE`).
//!
//! # Reduced motion
//!
//! gpui's `App::reduce_motion` flag snaps every `with_animation` element (a
//! one-shot to its end state, a loop to its start) and every kit spring. The
//! clocks here follow the same rule, as Claude's `prefers-reduced-motion`
//! does: a [`Played`] one-shot lands on its first frame (an exit is not
//! drawn at all), [`loop_phase`] returns 0 and declares nothing, a [`Tween`]
//! reads its target, a hover snaps, a press does not squish and a label
//! swaps its words at once. [`init`] sets the flag from the system setting
//! at launch, and [`adopt_renderer`] holds it on when the window draws on
//! the CPU.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use ferrite_core::cadence;
use gpui::{
    div, prelude::FluentBuilder, px, AnyElement, App, ElementId, EntityId, Global, GpuSpecs, Hsla,
    InteractiveElement, IntoElement, ParentElement, Rgba, SharedString, Styled, Window,
};

use crate::theme;

// ---------------------------------------------------------------------------
// Cubic bezier
// ---------------------------------------------------------------------------

/// A CSS `cubic-bezier(x1, y1, x2, y2)` timing function, endpoints fixed at
/// (0,0) and (1,1). Solves x(t) = input by Newton iteration with a bisection
/// fallback.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CubicBezier {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
}

impl CubicBezier {
    pub const fn new(x1: f32, y1: f32, x2: f32, y2: f32) -> Self {
        Self { x1, y1, x2, y2 }
    }

    /// A curve from its `theme.rs` token, `[x1, y1, x2, y2]`.
    pub const fn from_points(points: [f32; 4]) -> Self {
        Self::new(points[0], points[1], points[2], points[3])
    }

    fn coefficients(a: f32, b: f32) -> (f32, f32, f32) {
        let c = 3.0 * a;
        let bb = 3.0 * (b - a) - c;
        let aa = 1.0 - c - bb;
        (aa, bb, c)
    }

    fn sample_x(&self, t: f32) -> f32 {
        let (a, b, c) = Self::coefficients(self.x1, self.x2);
        ((a * t + b) * t + c) * t
    }

    fn sample_y(&self, t: f32) -> f32 {
        let (a, b, c) = Self::coefficients(self.y1, self.y2);
        ((a * t + b) * t + c) * t
    }

    fn sample_x_derivative(&self, t: f32) -> f32 {
        let (a, b, c) = Self::coefficients(self.x1, self.x2);
        (3.0 * a * t + 2.0 * b) * t + c
    }

    fn solve_t_for_x(&self, x: f32) -> f32 {
        let mut t = x;
        for _ in 0..8 {
            let err = self.sample_x(t) - x;
            if err.abs() < 1e-6 {
                return t;
            }
            let d = self.sample_x_derivative(t);
            if d.abs() < 1e-6 {
                break;
            }
            t -= err / d;
        }
        // x(t) is monotonic for every valid CSS bezier.
        let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
        for _ in 0..32 {
            let mid = (lo + hi) / 2.0;
            if self.sample_x(mid) < x {
                lo = mid
            } else {
                hi = mid
            }
        }
        (lo + hi) / 2.0
    }

    /// Eased output for input progress `x`, `0` and `1` at the ends. Between
    /// them it is clamped to the curve's own reach: `[0, 1]` for a curve
    /// that stays inside it (f32 rounding can land a hair past 1.0 near the
    /// tail), past 1 for one that overshoots (`EASE_OVERSHOOT`, whose y
    /// rises over 1 before it settles). No caller hands an overshooting
    /// curve to gpui's `with_animation`, which asserts on a delta outside
    /// the unit interval.
    pub fn eval(&self, x: f32) -> f32 {
        if x <= 0.0 {
            return 0.0;
        }
        if x >= 1.0 {
            return 1.0;
        }
        let low = self.y1.min(self.y2).min(0.0);
        let high = self.y1.max(self.y2).max(1.0);
        self.sample_y(self.solve_t_for_x(x)).clamp(low, high)
    }
}

pub const EASE: CubicBezier = CubicBezier::from_points(theme::EASE);
pub const EASE_OUT: CubicBezier = CubicBezier::from_points(theme::EASE_OUT);
pub const EASE_OUT_CSS: CubicBezier = CubicBezier::from_points(theme::EASE_OUT_CSS);
pub const EASE_OUT_TW: CubicBezier = CubicBezier::from_points(theme::EASE_OUT_TW);
pub const EASE_STANDARD: CubicBezier = CubicBezier::from_points(theme::EASE_STANDARD);
pub const EASE_EXPO: CubicBezier = CubicBezier::from_points(theme::EASE_EXPO);
pub const EASE_SNAP: CubicBezier = CubicBezier::from_points(theme::EASE_SNAP);
pub const EASE_OVERSHOOT: CubicBezier = CubicBezier::from_points(theme::EASE_OVERSHOOT);

// ---------------------------------------------------------------------------
// The catalog
// ---------------------------------------------------------------------------

/// One catalog entry: a duration and its curve, after an optional delay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MotionSpec {
    pub duration_ms: u64,
    pub curve: CubicBezier,
    /// How long it holds at its start before it moves (a message's actions
    /// wait under the pointer before they show).
    pub delay_ms: u64,
}

impl MotionSpec {
    pub const fn new(duration_ms: u64, curve: CubicBezier) -> Self {
        Self {
            duration_ms,
            curve,
            delay_ms: 0,
        }
    }

    /// The same, held at its start for `delay_ms` first.
    pub const fn after(self, delay_ms: u64) -> Self {
        Self { delay_ms, ..self }
    }

    /// How long it takes to land, its delay included.
    pub fn duration(&self) -> Duration {
        Duration::from_millis(self.delay_ms + self.duration_ms).mul_f32(time_scale())
    }

    /// How long it holds at its start.
    pub fn delay(&self) -> Duration {
        Duration::from_millis(self.delay_ms).mul_f32(time_scale())
    }

    /// Eased progress for a raw timeline fraction (of the move, after the
    /// delay). Pure.
    pub fn progress(&self, raw: f32) -> f32 {
        if self.duration_ms == 0 {
            return 1.0;
        }
        self.curve.eval(raw)
    }

    /// Eased progress `elapsed` into the timeline, its delay first.
    pub fn progress_at(&self, elapsed: Duration) -> f32 {
        if self.duration_ms == 0 {
            return if elapsed >= self.duration() { 1.0 } else { 0.0 };
        }
        let moving = elapsed.saturating_sub(self.delay());
        self.progress(moving.as_secs_f32() / (self.duration_ms as f32 / 1000.0 * time_scale()))
    }
}

/// How much longer every spec takes: `FERRITE_MOTION_SCALE=20` slows a 200ms
/// slide to 4s, so a headless capture (whose clock jumps in 60ms steps) can
/// land on its intermediate frames. Debug builds only; 1 otherwise.
fn time_scale() -> f32 {
    #[cfg(debug_assertions)]
    {
        static SCALE: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
        return *SCALE.get_or_init(|| {
            std::env::var("FERRITE_MOTION_SCALE")
                .ok()
                .and_then(|value| value.trim().parse::<f32>().ok())
                .filter(|scale| *scale >= 1.0)
                .unwrap_or(1.0)
        });
    }
    #[cfg(not(debug_assertions))]
    1.0
}

const fn spec(duration_ms: u64, curve: CubicBezier) -> MotionSpec {
    MotionSpec::new(duration_ms, curve)
}

/// A theme `Timing` as a spec.
const fn timed(timing: theme::Timing) -> MotionSpec {
    spec(timing.ms, CubicBezier::from_points(timing.ease))
}

pub const ROW_IN: MotionSpec = timed(theme::MOTION_ROW_IN);
/// Streamed text, by the run.
pub const STREAM_FADE: MotionSpec = timed(theme::MOTION_STREAM);
/// How soon a run still fading lands once its turn ends.
pub const STREAM_LAND: Duration = Duration::from_millis(theme::MOTION_STREAM_LAND_MS);
/// The sent bubble's pop (`bubble_face`).
pub const BUBBLE_IN: MotionSpec = timed(theme::MOTION_BUBBLE);
/// A step row arriving in a running turn (`rise_face`).
pub const RISE_IN: MotionSpec = timed(theme::MOTION_RISE);
/// A turn's `Worked for` and its next steps arriving at its end (`rise_face`).
pub const RISE_FIN: MotionSpec = timed(theme::MOTION_RISE_FIN);
/// A turn's work folding away at its end (`fold_body`, shutting).
pub const FOLD_AWAY: MotionSpec = timed(theme::MOTION_FOLD_AWAY);
pub const FADE_QUICK: MotionSpec = timed(theme::MOTION_FADE_QUICK);
pub const MENU_IN: MotionSpec = timed(theme::MOTION_MENU_IN);
pub const MENU_OUT: MotionSpec = timed(theme::MOTION_MENU_OUT);
/// The Composer's `/`, `@` and `$` menu rising in (`rise_in`).
pub const COMPOSER_MENU: MotionSpec = timed(theme::MOTION_COMPOSER_MENU);
pub const POPOVER_IN: MotionSpec = timed(theme::MOTION_POPOVER_IN);
pub const POPOVER_OUT: MotionSpec = timed(theme::MOTION_POPOVER_OUT);
/// A sheet in and out, and its veil darkening in and lifting out with it.
pub const DIALOG: MotionSpec = timed(theme::MOTION_DIALOG);
/// The palette's exit, quicker than its entrance, and its veil both ways.
pub const PALETTE_OUT: MotionSpec = timed(theme::MOTION_PALETTE_OUT);
pub const PALETTE_VEIL: MotionSpec = timed(theme::MOTION_PALETTE_VEIL);
pub const TOOLTIP_IN: MotionSpec = timed(theme::MOTION_TOOLTIP_IN);
pub const NAV_TOOLTIP_IN: MotionSpec = timed(theme::MOTION_NAV_TOOLTIP_IN);
/// The nav list's FLIP: moves, entrances and ghost exits.
pub const NAV_LIST: MotionSpec = timed(theme::MOTION_NAV_LIST);
/// What a row shows under the pointer: a turn fold's words brightening, a
/// receded nav card coming up, a slim row's time giving way to its action.
pub const HOVER_REVEAL: MotionSpec = timed(theme::MOTION_HOVER_REVEAL);
/// The foot's undo notice, in and out.
pub const UNDO_NOTICE: MotionSpec = timed(theme::MOTION_UNDO_NOTICE);
/// The background-work line arriving at the transcript's foot.
pub const LINE_IN: MotionSpec = timed(theme::MOTION_LINE_IN);
/// The working line's label roll (`morph`).
pub const MORPH: MotionSpec = timed(theme::MOTION_MORPH);
/// The image viewer's zoom, tweened on the scale's logarithm so every
/// step of it reads as the same zoom.
pub const IMAGE_ZOOM: MotionSpec = timed(theme::MOTION_IMAGE_ZOOM);
/// A button's hover blend (`hover_listener`).
pub const HOVER_FADE: MotionSpec = timed(theme::MOTION_BUTTON_HOVER);
/// A row's, an icon button's or a tab's hover (`hover_row`).
pub const HOVER_ROW: MotionSpec = timed(theme::MOTION_CONTROL_HOVER);
/// A control's press and release (`pressable`).
pub const PRESS: MotionSpec = timed(theme::MOTION_PRESS);
/// Every disclosure chevron's quarter turn.
pub const CHEVRON: MotionSpec = timed(theme::MOTION_CHEVRON);
/// A nav fold opening and shutting (`fold_body`).
pub const FOLD: MotionSpec = timed(theme::MOTION_FOLD);
pub const TAB_SCROLL: MotionSpec = timed(theme::MOTION_TAB_SCROLL);
/// An attachment added to a draft growing in (`chip_in`).
pub const CHIP_IN: MotionSpec = timed(theme::MOTION_CHIP_IN);
/// An attachment taken off a draft closing its place (`slip_out`).
pub const CHIP_OUT: MotionSpec = timed(theme::MOTION_CHIP_OUT);
/// The usage ring's arc and ink moving to a new reading.
pub const USAGE_ARC: MotionSpec = timed(theme::MOTION_USAGE_ARC);
pub const USAGE_INK: MotionSpec = timed(theme::MOTION_USAGE_INK);
/// The nav column, the Review's and the right panel's opening and
/// shutting.
pub const SLIDE: MotionSpec = timed(theme::MOTION_SLIDE);
/// A scrollbar thumb fading out and widening.
pub const SCROLLBAR_FADE: MotionSpec = timed(theme::MOTION_SCROLLBAR_FADE);

/// The lightbox's picture growing in from where it was opened.
pub const LIGHTBOX_GROW: MotionSpec = timed(theme::MOTION_LIGHTBOX);

/// The Composer's box easing to a new row count.
pub const COMPOSER_GROW: MotionSpec = timed(theme::MOTION_COMPOSER_GROW);

/// A toast coming in under the window's head, and going when it goes on
/// its own.
pub const TOAST: MotionSpec = timed(theme::MOTION_TOAST);

/// Enter on the launch screen, once the art has had its moment.
pub const LAUNCH_ENTER_IN: MotionSpec =
    timed(theme::LAUNCH.enter_in).after(theme::LAUNCH.enter_in_after_ms);
/// The launch screen leaving, each from the press of Enter: the art pulls
/// away, the wordmark grows out, Enter fades, and the app arrives.
pub const LAUNCH_PULL: MotionSpec = timed(theme::LAUNCH.pull);
pub const LAUNCH_WORD_OUT: MotionSpec = timed(theme::LAUNCH.word_out);
pub const LAUNCH_ENTER_OUT: MotionSpec = timed(theme::LAUNCH.enter_out);
pub const ARRIVE: MotionSpec = timed(theme::LAUNCH.arrive).after(theme::LAUNCH.arrive_after_ms);

/// Linear interpolation.
pub fn lerp(from: f32, to: f32, t: f32) -> f32 {
    from + (to - from) * t
}

/// Where a scale is about, as fractions of the element's box (gpui's
/// `scale_origin`, Ferrite's patch).
pub type ScaleFrom = (f32, f32);
pub const FROM_CENTRE: ScaleFrom = (0.5, 0.5);
pub const FROM_TOP: ScaleFrom = (0.5, 0.0);
pub const FROM_TOP_LEFT: ScaleFrom = (0.0, 0.0);
pub const FROM_RIGHT: ScaleFrom = (1.0, 0.5);
pub const FROM_BOTTOM: ScaleFrom = (0.5, 1.0);

/// `el` painted at `scale` about `from`; nothing at 1.
fn scaled<E: Styled>(el: E, scale: f32, from: ScaleFrom) -> E {
    if scale == 1.0 {
        return el;
    }
    el.scale(scale).scale_origin(from.0, from.1)
}

// ---------------------------------------------------------------------------
// Element helpers
// ---------------------------------------------------------------------------
//
// A rise or drop is a relative `top` inset: taffy applies relative insets
// after layout, so, like a CSS transform, siblings never move. A scale is
// painted only (Ferrite's gpui patch). The entrances play once when their
// element id first mounts, so a caller mounts one only for a change the
// operator watched. A menu or a popover the Cockpit holds the state of goes
// as a face too ([`float_gone`]); the rest are gone at once. A sheet, the
// palette and a toast leave as a face that
// answers no pointer ([`float_out`], [`dialog_out`], [`toast_out`]), drawn
// from the instant they went until their exit has run; the caller stops
// drawing it then ([`Exits`]).
//
// Each plays on the executor's clock ([`Played`]), not gpui's wall-clock
// `with_animation`, so a test steps it like every other clock here, and it
// asks for its frames through [`frames_through`]: a menu the Cockpit draws
// redraws the frame around the cached parts, never every Pane.
//
// gpui paints a surface's shadow under it and has no group compositing, so
// a surface still fading in would show its own shadow through it as a dark
// slab. The float faces ramp the shadow's ink by the square of the fade,
// which the element's own opacity takes to the cube (the kit's toasts do
// the same).

/// Which way a floating surface opens from its opener: it starts
/// `MOTION_MENU_SHIFT` back toward the opener and settles away from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opens {
    /// Below its opener (the nav's menus, the context menu, the bell).
    Down,
    /// Above its opener (the Composer's menus, the footer cards).
    Up,
    /// Where it stands, without settling: a float that measures its own
    /// box to place itself (the Composer's choice menus) would chase the
    /// shift and re-place itself every frame.
    InPlace,
}

impl Opens {
    fn shift(self, t: f32) -> f32 {
        let toward = match self {
            Opens::Down => -1.0,
            Opens::Up => 1.0,
            Opens::InPlace => 0.0,
        };
        toward * theme::MOTION_MENU_SHIFT * (1.0 - t)
    }

    /// The edge it grows from: the one it hangs on.
    fn origin(self) -> ScaleFrom {
        match self {
            Opens::Down => FROM_TOP,
            Opens::Up => FROM_BOTTOM,
            Opens::InPlace => FROM_CENTRE,
        }
    }
}

/// How a floating surface comes and goes: a menu or a popover.
#[derive(Debug, Clone, Copy)]
pub struct FloatMotion {
    pub into: MotionSpec,
    pub out: MotionSpec,
}

pub const MENU: FloatMotion = FloatMotion {
    into: MENU_IN,
    out: MENU_OUT,
};
pub const POPOVER: FloatMotion = FloatMotion {
    into: POPOVER_IN,
    out: POPOVER_OUT,
};

/// A floating surface at `opacity`, its lift ramped under it.
fn float_face<E: Styled>(el: E, opacity: f32) -> E {
    faded(el, opacity, crate::components::lift())
}

/// A surface at `opacity` casting `shadow`, the shadow's ink ramped by the
/// square of the fade.
fn faded<E: Styled>(el: E, opacity: f32, shadow: Vec<gpui::BoxShadow>) -> E {
    let opacity = opacity.clamp(0.0, 1.0);
    el.opacity(opacity)
        .shadow(crate::components::shadow_faded(shadow, opacity * opacity))
}

/// A floating surface `t` of the way through growing to its size from
/// `MOTION_FLOAT_FROM_SCALE`, about `from`. The scale is painted only,
/// so a float that places itself by its own box (`Opens::InPlace`) holds
/// still, and it answers the pointer where it rests.
fn grown<E: Styled>(el: E, t: f32, from: ScaleFrom) -> E {
    scaled(el, lerp(theme::MOTION_FLOAT_FROM_SCALE, 1.0, t), from)
}

/// `menu-in` for a floating surface in flow (inside `anchored` or a
/// wrapper): fades up from `MOTION_MENU_FROM_OPACITY` and grows from
/// `MOTION_FLOAT_FROM_SCALE` about the edge it hangs on while settling
/// `MOTION_MENU_SHIFT` away from its opener.
pub fn float_in<E>(
    motion: FloatMotion,
    id: impl Into<ElementId>,
    element: E,
    opens: Opens,
) -> AnyElement
where
    E: Styled + IntoElement + 'static,
{
    entrance(id, motion.into, element, move |el, t| {
        grown(
            float_face(el, lerp(theme::MOTION_MENU_FROM_OPACITY, 1.0, t)),
            t,
            opens.origin(),
        )
        .relative()
        .top(px(opens.shift(t)))
    })
    .into_any_element()
}

/// A menu or popover as it stands: coming in, or, when it `left` at an
/// instant, going ([`float_gone`]).
pub fn float_at<E>(
    motion: FloatMotion,
    left: Option<Instant>,
    id: impl Into<ElementId>,
    element: E,
    opens: Opens,
) -> AnyElement
where
    E: Styled + IntoElement + 'static,
{
    match left {
        None => float_in(motion, id, element, opens),
        Some(left) => float_gone(motion, left, element, opens).into_any_element(),
    }
}

/// A menu or popover that went at `left`: it fades and shrinks back toward
/// its opener over `motion.out`, under a cover that takes every press — a
/// face no pointer finds. The caller draws it without its own handlers and
/// stops once `motion.out` has passed.
pub fn float_gone<E>(
    motion: FloatMotion,
    left: Instant,
    element: E,
    opens: Opens,
) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    unreachable_face(Played {
        origin: Origin::At(left),
        spec: motion.out,
        element,
        face: move |el: E, t: f32| grown(float_face(el, 1.0 - t), 1.0 - t, opens.origin()),
    })
}

/// `dialog-in` for a sheet: opacity 0 → 1, growing from
/// `MOTION_FLOAT_FROM_SCALE` about its centre, over `DIALOG`.
pub fn dialog_in<E>(id: impl Into<ElementId>, element: E) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    entrance(id, DIALOG, element, |el, t| {
        grown(float_face(el, t), t, FROM_CENTRE)
    })
}

/// `dialog_in` for a sheet that casts its own `shadow` rather than the
/// float's and grows from `from` (the palette's dialog, from its top,
/// `components::lift`).
pub fn dialog_in_casting<E>(
    id: impl Into<ElementId>,
    element: E,
    shadow: fn() -> Vec<gpui::BoxShadow>,
    from: ScaleFrom,
) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    entrance(id, DIALOG, element, move |el, t| {
        grown(faded(el, t, shadow()), t, from)
    })
}

/// `dialog-out` for a sheet that went at `left`: it fades to 0 and shrinks
/// to `MOTION_FLOAT_FROM_SCALE` about its centre over `DIALOG`, its
/// float shadow ramped with it, under a cover that takes every press — a
/// face no pointer finds. The caller stops drawing it once `DIALOG`
/// has passed ([`Exits`]).
pub fn dialog_out<E>(left: Instant, element: E) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    unreachable_face(Played {
        origin: Origin::At(left),
        spec: DIALOG,
        element,
        face: |el: E, t: f32| grown(float_face(el, 1.0 - t), 1.0 - t, FROM_CENTRE),
    })
}

/// A whole floating view that went at `left` (the palette, the shortcuts
/// sheet): it fades to 0 and shrinks to `MOTION_FLOAT_FROM_SCALE` about
/// `from` over `spec`, under a cover that takes every press. Its own
/// shadow fades with it.
pub fn float_out(
    left: Instant,
    spec: MotionSpec,
    element: impl IntoElement,
    from: ScaleFrom,
) -> impl IntoElement {
    unreachable_face(Played {
        origin: Origin::At(left),
        spec,
        element: div().child(element),
        face: move |el: gpui::Div, t: f32| grown(el.opacity(1.0 - t), 1.0 - t, from),
    })
}

/// `face` under a cover laid over it last, so the topmost hitbox there is
/// the cover's: a press on a leaving face lands nowhere.
fn unreachable_face(face: impl IntoElement) -> impl IntoElement {
    div()
        .relative()
        .child(face)
        .child(div().absolute().inset_0().occlude())
}

/// `row-in` for content arriving in a place already open (a preview in the
/// Panel, another document replacing it): opacity alone, up from
/// `MOTION_MENU_FROM_OPACITY` so its first frame is already legible; the
/// place itself holds still.
pub fn swap_in<E>(id: impl Into<ElementId>, element: E) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    entrance(id, ROW_IN, element, |el, t| {
        el.opacity(lerp(theme::MOTION_MENU_FROM_OPACITY, 1.0, t))
    })
}

/// [`swap_in`] for a body whose tab was picked at `picked`, drawn in the
/// same place whether or not it plays: `None` is a body that arrived with
/// no pick (first paint, a Thread's change, the Panel opening).
pub fn swap_since<E>(picked: Option<Instant>, element: E) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    Played {
        origin: picked.map_or(Origin::Settled, Origin::At),
        spec: ROW_IN,
        element,
        face: |el: E, t: f32| el.opacity(lerp(theme::MOTION_MENU_FROM_OPACITY, 1.0, t)),
    }
}

/// `toast-in` for a toast standing in the board's top right corner: it
/// fades up from 0 while sliding its own height down from the edge above
/// it, over `TOAST` (Claude's toasts rise their own height from the foot;
/// Ferrite's stand at the top, so they drop). While it moves it is
/// clipped to its resting box, so it never draws over what is above.
pub fn toast_in<E>(id: impl Into<ElementId>, element: E) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    ToastIn {
        id: id.into(),
        element,
    }
}

struct ToastIn<E> {
    id: ElementId,
    element: E,
}

impl<E: Styled + IntoElement + 'static> IntoElement for ToastIn<E> {
    type Element = gpui::ViewElement<Self>;

    #[track_caller]
    fn into_element(self) -> Self::Element {
        gpui::ViewElement::new(self)
    }
}

impl<E: Styled + IntoElement + 'static> gpui::RenderOnce for ToastIn<E> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = play(Origin::Mount(self.id), TOAST, window, cx);
        // A relative inset resolves against the wrapper, which is the
        // toast's own height: -100% is one toast up.
        let toast = float_face(self.element, t)
            .relative()
            .top(gpui::relative(-(1.0 - t)));
        div()
            .when(t < 1.0, |clip| clip.overflow_hidden())
            .child(toast)
    }
}

/// `toast-out` for a toast that went on its own at `left`: it fades away
/// shrinking to `MOTION_TOAST_OUT_SCALE` over `TOAST`. The caller draws
/// it as a face that answers no pointer, and stops once [`TOAST`] has
/// passed.
pub fn toast_out<E>(left: Instant, element: E) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    Played {
        origin: Origin::At(left),
        spec: TOAST,
        element,
        face: |el: E, t: f32| {
            scaled(
                float_face(el, 1.0 - t),
                lerp(1.0, theme::MOTION_TOAST_OUT_SCALE, t),
                FROM_CENTRE,
            )
        },
    }
}

/// `fade-in` over `spec`: opacity 0 → `to`, nothing moves — a mark or a
/// chip arriving in a line that is already drawn.
pub fn fade_in<E>(
    id: impl Into<ElementId>,
    element: E,
    spec: MotionSpec,
    to: f32,
) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    entrance(id, spec, element, move |el, t| el.opacity(lerp(0.0, to, t)))
}

/// An attachment added to a draft (T3's tray, `@starting-style`): opacity
/// up and scale from `MOTION_CHIP_FROM` about its centre over
/// [`CHIP_IN`].
pub fn chip_in<E>(id: impl Into<ElementId>, element: E) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    entrance(id, CHIP_IN, element, |el, t| {
        scaled(
            el.opacity(t),
            lerp(theme::MOTION_CHIP_FROM, 1.0, t),
            FROM_CENTRE,
        )
    })
}

/// The prototype's `rise-in` for something that mounts on its own (a
/// request card at the transcript's foot): [`rise_face`] over [`RISE_IN`].
pub fn rise_in<E>(id: impl Into<ElementId>, element: E) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    entrance(id, RISE_IN, element, rise_face)
}

/// `rise-in` over `spec`: opacity 0 → 1 while it rises `MOTION_RISE_DROP` into
/// its place, casting `shadow` ramped with the fade (the Composer's menus,
/// `COMPOSER_MENU`, their glass's ring and lift).
pub fn rise_in_casting<E>(
    id: impl Into<ElementId>,
    spec: MotionSpec,
    element: E,
    shadow: fn() -> Vec<gpui::BoxShadow>,
) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    entrance(id, spec, element, move |el, t| risen(faded(el, t, shadow()), t))
}

/// `code-user-bubble-enter`: the sent bubble `t` along `BUBBLE_IN` (an
/// overshoot, so `t` passes 1 before it settles) — opacity up to 1,
/// scale from `MOTION_BUBBLE_FROM` about its right edge, rising
/// `MOTION_BUBBLE_RISE`. The caller holds the clock (the transcript's
/// arrivals) and draws its frames.
pub fn bubble_face<E: Styled>(el: E, t: f32) -> E {
    scaled(
        el.opacity(t.clamp(0.0, 1.0)),
        lerp(theme::MOTION_BUBBLE_FROM, 1.0, t),
        FROM_RIGHT,
    )
    .relative()
    .top(px(theme::MOTION_BUBBLE_RISE * (1.0 - t)))
}

/// The prototype's `rise-in`: `t` along its spec ([`RISE_IN`],
/// [`RISE_FIN`]), opacity up to 1 as it rises `MOTION_RISE_DROP` into
/// place. The caller holds the clock and draws its frames.
pub fn rise_face<E: Styled>(el: E, t: f32) -> E {
    risen(el.opacity(t.clamp(0.0, 1.0)), t)
}

/// `t` of the way up the `MOTION_RISE_DROP` a `rise-in` climbs.
fn risen<E: Styled>(el: E, t: f32) -> E {
    el.relative().top(px(theme::MOTION_RISE_DROP * (1.0 - t)))
}

/// A tooltip fading and growing in from `MOTION_FLOAT_FROM_SCALE` about
/// its top left (where the pointer stands) over `spec` (`TOOLTIP_IN`, the
/// nav's `NAV_TOOLTIP_IN`).
pub fn tooltip_in_over<E>(id: impl Into<ElementId>, spec: MotionSpec, element: E) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    entrance(id, spec, element, |el, t| grown(el.opacity(t), t, FROM_TOP_LEFT))
}

/// A sheet's veil darkening in over `spec`: only its ground fades, so the
/// sheet on it keeps its own entrance.
pub fn veil_in<E>(id: impl Into<ElementId>, spec: MotionSpec, element: E) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    entrance(id, spec, element, |el, t| el.bg(veil_at(t)))
}

/// A lightbox's picture flying out of the thumbnail it was opened from,
/// the prototype's `.lb-img`: its box, absolute in its parent, goes from
/// `from` to `to` over `LIGHTBOX_GROW`.
pub fn fly_in<E>(
    id: impl Into<ElementId>,
    element: E,
    from: gpui::Bounds<gpui::Pixels>,
    to: gpui::Bounds<gpui::Pixels>,
) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    entrance(id, LIGHTBOX_GROW, element, move |el, t| boxed(el, from, to, t))
}

/// A lightbox closed at `left` flying back into its thumbnail: its box
/// goes from `to` back to `from` over `LIGHTBOX_GROW`. The caller stops
/// drawing it once that has passed ([`Exits`]).
pub fn fly_back<E>(
    left: Instant,
    element: E,
    from: gpui::Bounds<gpui::Pixels>,
    to: gpui::Bounds<gpui::Pixels>,
) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    Played {
        origin: Origin::At(left),
        spec: LIGHTBOX_GROW,
        element,
        face: move |el: E, t: f32| boxed(el, from, to, 1.0 - t),
    }
}

/// `el` laid absolute at `t` of the way from `from` to `to`.
fn boxed<E: Styled>(
    el: E,
    from: gpui::Bounds<gpui::Pixels>,
    to: gpui::Bounds<gpui::Pixels>,
    t: f32,
) -> E {
    let at = |a: gpui::Pixels, b: gpui::Pixels| gpui::px(lerp(f32::from(a), f32::from(b), t));
    el.absolute()
        .left(at(from.origin.x, to.origin.x))
        .top(at(from.origin.y, to.origin.y))
        .w(at(from.size.width, to.size.width))
        .h(at(from.size.height, to.size.height))
}

/// `veil_in` to a dim of the caller's (`theme::VEIL_LIGHTBOX`), over `DIALOG`.
pub fn dim_in<E>(id: impl Into<ElementId>, element: E, dim: theme::Paint) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    entrance(id, DIALOG, element, move |el, t| {
        el.bg(mix(gpui::transparent_black(), dim.into(), t))
    })
}

/// `dim_in` played back from `left`: the dim lifts over `DIALOG`.
pub fn dim_out<E>(left: Instant, element: E, dim: theme::Paint) -> impl IntoElement
where
    E: Styled + IntoElement + 'static,
{
    Played {
        origin: Origin::At(left),
        spec: DIALOG,
        element,
        face: move |el: E, t: f32| el.bg(mix(gpui::transparent_black(), dim.into(), 1.0 - t)),
    }
}

/// The veil of a sheet that went at `left`, lifting over `spec`: a ground
/// alone, answering no pointer, laid where the veil stood.
pub fn veil_out(left: Instant, spec: MotionSpec, element: gpui::Div) -> impl IntoElement {
    Played {
        origin: Origin::At(left),
        spec,
        element,
        face: |el: gpui::Div, t: f32| el.bg(veil_at(1.0 - t)),
    }
}

fn veil_at(t: f32) -> Hsla {
    mix(gpui::transparent_black(), theme::VEIL.into(), t)
}

fn entrance<E, F>(id: impl Into<ElementId>, spec: MotionSpec, element: E, face: F) -> Played<E, F>
where
    E: IntoElement + 'static,
    F: FnOnce(E, f32) -> E + 'static,
{
    Played {
        origin: Origin::Mount(id.into()),
        spec,
        element,
        face,
    }
}

/// Where a [`Played`] one-shot starts.
enum Origin {
    /// When the element under this id first mounts (an entrance): kept in
    /// its element state, so it plays once and a remount plays it again.
    Mount(ElementId),
    /// At an instant the caller holds (an exit: when its subject went).
    At(Instant),
    /// Already played out.
    Settled,
}

/// A one-shot drawn at its spec's eased progress on the executor's clock:
/// `face` draws `element` at 0..1, asking for the next frame while it
/// plays and none once it lands. Reduced motion lands it at once.
pub struct Played<E, F> {
    origin: Origin,
    spec: MotionSpec,
    element: E,
    face: F,
}

impl<E, F> gpui::RenderOnce for Played<E, F>
where
    E: IntoElement + 'static,
    F: FnOnce(E, f32) -> E + 'static,
{
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = play(self.origin, self.spec, window, cx);
        (self.face)(self.element, t)
    }
}

impl<E, F> IntoElement for Played<E, F>
where
    E: IntoElement + 'static,
    F: FnOnce(E, f32) -> E + 'static,
{
    type Element = gpui::ViewElement<Self>;

    #[track_caller]
    fn into_element(self) -> Self::Element {
        gpui::ViewElement::new(self)
    }
}

/// How far a one-shot that started `at` has played along `spec` now,
/// asking for the next frame while it plays. Reduced motion lands it.
pub fn played_since(at: Instant, spec: MotionSpec, window: &mut Window, cx: &mut App) -> f32 {
    play(Origin::At(at), spec, window, cx)
}

/// How far a one-shot from `origin` has played along `spec` now.
fn play(origin: Origin, spec: MotionSpec, window: &mut Window, cx: &mut App) -> f32 {
    if reduced_motion(cx) {
        return 1.0;
    }
    let now = cx.background_executor().now();
    let started = match origin {
        Origin::Settled => return 1.0,
        Origin::At(at) => at,
        Origin::Mount(id) => window.with_global_id(id, |id, window| {
            window.with_element_state(id, |started: Option<Instant>, _| {
                let started = started.unwrap_or(now);
                (started, started)
            })
        }),
    };
    let elapsed = now.saturating_duration_since(started);
    if elapsed >= spec.duration() {
        return 1.0;
    }
    request_frame(window);
    spec.progress_at(elapsed)
}

// ---------------------------------------------------------------------------
// Frames: who an animation's next frame redraws
// ---------------------------------------------------------------------------
//
// gpui's `request_animation_frame` notifies the view drawing the animation.
// For the Cockpit that is the costliest notify in the window: its cached
// parts (the nav, every Pane) all read it, so a menu fading in over 140ms
// rebuilt every Pane on each of its frames. A view names a cheaper one that
// redraws the same elements ([`draw_frames_through`]); every clock here —
// the one-shots, the settled flips, the hover blends — asks for its frames
// through it.

thread_local! {
    static FRAMES_THROUGH: RefCell<HashMap<EntityId, EntityId>> = RefCell::default();
}

/// `view`'s animations draw their frames by notifying `through` instead of
/// `view` itself; `None` forgets it. The Cockpit names the frame around its
/// cached parts (ADR 0012's `FrameTick`): its floats and frame controls
/// redraw without rebuilding a part.
pub fn draw_frames_through(view: EntityId, through: Option<EntityId>) {
    FRAMES_THROUGH.with(|map| match through {
        Some(through) => map.borrow_mut().insert(view, through),
        None => map.borrow_mut().remove(&view),
    });
}

/// The view to notify for a frame of an animation `view` draws.
pub fn frames_through(view: EntityId) -> EntityId {
    FRAMES_THROUGH.with(|map| map.borrow().get(&view).copied().unwrap_or(view))
}

/// Ask for the next frame for an animation the current view is drawing,
/// through the view that redraws it most cheaply.
pub fn request_frame(window: &Window) {
    let view = frames_through(window.current_view());
    window.on_next_frame(move |_, cx| cx.notify(view));
}

// ---------------------------------------------------------------------------
// Tweens: interruptible value transitions
// ---------------------------------------------------------------------------

/// A value moving `from → to` along a spec, sampled at render time. Unlike a
/// `with_animation` keyed on the state, it is interruptible: a flip mid-flight
/// starts a new tween from the value on screen ([`Tween::retarget`]). The
/// owner reads [`Tween::running`] after rendering to keep frames coming.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tween {
    pub from: f32,
    pub to: f32,
    pub spec: MotionSpec,
    started: Instant,
}

impl Tween {
    pub fn new(from: f32, to: f32, spec: MotionSpec, now: Instant) -> Self {
        Self {
            from,
            to,
            spec,
            started: now,
        }
    }

    /// A tween toward `to` from wherever `previous` has the value now, or
    /// from `at_rest` when nothing was moving.
    pub fn retarget(
        previous: Option<Tween>,
        at_rest: f32,
        to: f32,
        spec: MotionSpec,
        now: Instant,
        reduced: bool,
    ) -> Self {
        let from = previous.map_or(at_rest, |tween| tween.value(now, reduced));
        Self::new(from, to, spec, now)
    }

    /// The value at `now`; exactly `to` once finished or under reduced motion.
    pub fn value(&self, now: Instant, reduced: bool) -> f32 {
        if !self.running(now, reduced) {
            return self.to;
        }
        let elapsed = now.saturating_duration_since(self.started);
        lerp(self.from, self.to, self.spec.progress_at(elapsed))
    }

    /// Mid-flight: the owner must ask for another frame.
    pub fn running(&self, now: Instant, reduced: bool) -> bool {
        !reduced
            && self.from != self.to
            && now.saturating_duration_since(self.started) < self.spec.duration()
    }
}

// ---------------------------------------------------------------------------
// Reveal: a slot that slides open and shut
// ---------------------------------------------------------------------------

/// How far a slot that opens and closes is in — 0 shut, 1 open at rest —
/// riding a [`Tween`] that eases in over `enter` and out over the shorter
/// `exit`, and turns around from where it is when flipped mid-flight. The
/// owner lays the slot out at [`Reveal::value`] (a share of a split, a
/// column's width), asks for frames while it is [`Reveal::running`], and
/// keeps the slot until it is [`Reveal::shut`]: a slot outlives its close
/// by its exit. Each column of the window rides one (`SLIDE`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reveal {
    open: bool,
    tween: Tween,
    enter: MotionSpec,
    exit: MotionSpec,
}

impl Reveal {
    /// A slot opening now, from shut.
    pub fn opening(enter: MotionSpec, exit: MotionSpec, now: Instant) -> Self {
        Self {
            open: true,
            tween: Tween::new(0.0, 1.0, enter, now),
            enter,
            exit,
        }
    }

    /// A slot already open, at rest: what first paint finds arrives in
    /// place, with no entrance.
    pub fn open(enter: MotionSpec, exit: MotionSpec, now: Instant) -> Self {
        Self {
            open: true,
            tween: Tween::new(1.0, 1.0, enter, now),
            enter,
            exit,
        }
    }

    /// A slot shut, at rest.
    pub fn closed(enter: MotionSpec, exit: MotionSpec, now: Instant) -> Self {
        Self {
            open: false,
            tween: Tween::new(0.0, 0.0, exit, now),
            enter,
            exit,
        }
    }

    /// Open or close it, from wherever it is on screen; no change is a
    /// no-op.
    pub fn set(&mut self, open: bool, now: Instant, reduced: bool) {
        if self.open == open {
            return;
        }
        self.open = open;
        let (to, spec) = if open {
            (1.0, self.enter)
        } else {
            (0.0, self.exit)
        };
        self.tween = Tween::retarget(Some(self.tween), 1.0 - to, to, spec, now, reduced);
    }

    /// Land it where it is going (a seam grabbed mid-slide).
    pub fn land(&mut self, now: Instant) {
        let to = self.tween.to;
        self.tween = Tween::new(to, to, self.tween.spec, now);
    }

    /// Whether it is open, or opening.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// How far in it is at `now`.
    pub fn value(&self, now: Instant, reduced: bool) -> f32 {
        self.tween.value(now, reduced)
    }

    /// Mid-slide: the owner must ask for another frame.
    pub fn running(&self, now: Instant, reduced: bool) -> bool {
        self.tween.running(now, reduced)
    }

    /// Closed and done sliding: the owner lets the slot go.
    pub fn shut(&self, now: Instant, reduced: bool) -> bool {
        !self.open && !self.running(now, reduced)
    }
}

// ---------------------------------------------------------------------------
// Settled: a state change that eases, held in element state
// ---------------------------------------------------------------------------
//
// A two-state control (a disclosure's turn, send ⇄ stop, a fold) animates
// between its states only when the state *changes under it*: the element
// remembers the target it last drew, and on its first mount — first paint,
// a row scrolled back into view — it lands on the state it is given, with
// no entrance. A flip mid-flight turns around from where it is.

#[derive(Debug, Clone, Copy)]
struct SettleState {
    target: f32,
    tween: Option<Tween>,
}

/// The value `id` draws this frame on its way to `target` along `spec`: a
/// change of `target` eases from wherever it is on screen, and the first
/// draw lands on `target` (a reading first shown arrives in place). It
/// asks for frames while it moves. The usage ring's arc and ink ride it.
pub fn settle(
    id: impl Into<ElementId>,
    target: f32,
    spec: MotionSpec,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    settle_with(id, target, spec, false, window, cx)
}

/// `settle`, where `reveal_only` snaps any move toward 0 (a fold that
/// closes goes at once) and eases only the opening.
fn settle_with(
    id: impl Into<ElementId>,
    target: f32,
    spec: MotionSpec,
    reveal_only: bool,
    window: &mut Window,
    cx: &mut App,
) -> f32 {
    let now = cx.background_executor().now();
    let reduced = reduced_motion(cx);
    let (value, running) = window.with_global_id(id.into(), |id, window| {
        window.with_element_state(id, |state: Option<SettleState>, _| {
            let mut state = state.unwrap_or(SettleState {
                target,
                tween: None,
            });
            if state.target != target {
                let snap = reveal_only && target < state.target;
                state.tween = (!snap).then(|| {
                    Tween::retarget(state.tween, state.target, target, spec, now, reduced)
                });
                state.target = target;
            }
            let value = state
                .tween
                .map_or(target, |tween| tween.value(now, reduced));
            let running = state.tween.is_some_and(|tween| tween.running(now, reduced));
            ((value, running), state)
        })
    });
    if running {
        request_frame(window);
    }
    value
}

/// An element drawn at [`settle`]'s value: `build` receives it (0..1 between
/// the two states) and returns what to paint.
pub struct Settled<F> {
    id: ElementId,
    target: f32,
    spec: MotionSpec,
    reveal_only: bool,
    build: F,
}

impl<F> Settled<F> {
    /// Only the opening eases; a close lands at once.
    pub fn reveal_only(mut self) -> Self {
        self.reveal_only = true;
        self
    }
}

/// Ease `build`'s element between two states (`on` is the target).
pub fn settled<F, E>(id: impl Into<ElementId>, on: bool, spec: MotionSpec, build: F) -> Settled<F>
where
    F: FnOnce(f32) -> E + 'static,
    E: IntoElement,
{
    Settled {
        id: id.into(),
        target: if on { 1.0 } else { 0.0 },
        spec,
        reveal_only: false,
        build,
    }
}

impl<F, E> gpui::RenderOnce for Settled<F>
where
    F: FnOnce(f32) -> E + 'static,
    E: IntoElement,
{
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let value = settle_with(
            self.id,
            self.target,
            self.spec,
            self.reveal_only,
            window,
            cx,
        );
        (self.build)(value)
    }
}

impl<F, E> IntoElement for Settled<F>
where
    F: FnOnce(f32) -> E + 'static,
    E: IntoElement,
{
    type Element = gpui::ViewElement<Self>;

    #[track_caller]
    fn into_element(self) -> Self::Element {
        gpui::ViewElement::new(self)
    }
}

// ---------------------------------------------------------------------------
// Folds, label rolls and exits
// ---------------------------------------------------------------------------

/// A fold's body `shown` of the way open (0 shut, 1 open at rest): its
/// height clipped to that share of what it measures, at that opacity — a
/// CSS `grid-template-rows: 0fr → 1fr` with its fade. The body keeps its
/// own height inside the clip, so nothing in it re-wraps; it is measured
/// on every draw, so a fold that starts to shut knows how far it has to
/// go. The owner holds the clock (a [`Reveal`] per fold) and draws the body
/// until it is shut.
pub fn fold_body(id: impl Into<ElementId>, shown: f32, body: impl IntoElement) -> impl IntoElement {
    FoldBody {
        id: id.into(),
        shown,
        axis: Axis::Vertical,
        body: body.into_any_element(),
    }
}

#[derive(Clone, Copy)]
enum Axis {
    Vertical,
    /// Along a row, taking `gap` back from the row's own as it closes, so
    /// the siblings sit as they will once the body is gone.
    Horizontal { gap: f32 },
}

#[derive(IntoElement)]
struct FoldBody {
    id: ElementId,
    shown: f32,
    axis: Axis,
    body: AnyElement,
}

impl gpui::RenderOnce for FoldBody {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let natural = window.with_global_id(self.id, |id, window| {
            window.with_element_state(id, |cell: Option<Rc<Cell<Option<gpui::Size<gpui::Pixels>>>>>, _| {
                let cell = cell.unwrap_or_default();
                (cell.clone(), cell)
            })
        });
        let measured = natural.clone();
        let shown = self.shown.clamp(0.0, 1.0);
        // A body not yet measured stands at its natural size for the frame
        // that measures it: clipping to a size of 0 would snap its
        // neighbours to where it started.
        let size = natural.get().filter(|_| shown < 1.0);
        let clip = div().flex().flex_shrink_0();
        let clip = match (self.axis, size) {
            (Axis::Vertical, Some(natural)) => clip
                .flex_col()
                .h(natural.height * shown)
                .overflow_hidden()
                .opacity(shown),
            (Axis::Vertical, None) => clip.flex_col(),
            (Axis::Horizontal { gap }, Some(natural)) => clip
                .w(natural.width * shown)
                .mr(px(-gap * (1.0 - shown)))
                .overflow_hidden()
                .opacity(shown),
            (Axis::Horizontal { .. }, None) => clip,
        };
        clip.on_children_prepainted(move |bounds, _, _| {
            if let Some(body) = bounds.first() {
                measured.set(Some(body.size));
            }
        })
        .child(div().flex().flex_col().flex_shrink_0().child(self.body))
    }
}

/// A chip that went at `left` (an attachment taken off a draft's tray): it
/// closes along its row over `spec` as it fades, its neighbours following
/// it in, under a cover that takes every press — a face no pointer finds.
/// The caller draws it as a ghost with no controls of its own, and stops
/// once `spec` has passed.
pub fn slip_out(
    id: impl Into<ElementId>,
    left: Instant,
    spec: MotionSpec,
    gap: f32,
    element: impl IntoElement,
) -> impl IntoElement {
    Slip {
        id: id.into(),
        left,
        spec,
        axis: Axis::Horizontal { gap },
        element: element.into_any_element(),
    }
}

/// [`slip_out`] for a block that went at `left`, closing its height: a tray
/// whose last chip has gone.
pub fn slip_shut(
    id: impl Into<ElementId>,
    left: Instant,
    spec: MotionSpec,
    element: impl IntoElement,
) -> impl IntoElement {
    Slip {
        id: id.into(),
        left,
        spec,
        axis: Axis::Vertical,
        element: element.into_any_element(),
    }
}

#[derive(IntoElement)]
struct Slip {
    id: ElementId,
    left: Instant,
    spec: MotionSpec,
    axis: Axis,
    element: AnyElement,
}

impl gpui::RenderOnce for Slip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = play(Origin::At(self.left), self.spec, window, cx);
        FoldBody {
            id: self.id,
            shown: 1.0 - t,
            axis: self.axis,
            body: unreachable_face(div().child(self.element)).into_any_element(),
        }
    }
}

/// A label that rolls when its words change (Claude's `cds-morph`): the
/// old face leaves to opacity 0 and `MOTION_MORPH_SHIFT` up while the new
/// one comes in from as far below, each over `MORPH`. `build` draws a face
/// for its words. Its first draw lands in place; reduced motion swaps the
/// words at once. Frames are asked for only while a roll plays.
pub fn morph(
    id: impl Into<ElementId>,
    face: SharedString,
    build: impl Fn(SharedString) -> AnyElement + 'static,
) -> impl IntoElement {
    Morph {
        id: id.into(),
        face,
        build: Box::new(build),
    }
}

#[derive(IntoElement)]
struct Morph {
    id: ElementId,
    face: SharedString,
    build: Box<dyn Fn(SharedString) -> AnyElement>,
}

/// What a [`Morph`] drew last, and the face leaving since when.
#[derive(Clone)]
struct MorphState {
    face: SharedString,
    leaving: Option<(SharedString, Instant)>,
}

impl gpui::RenderOnce for Morph {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let now = cx.background_executor().now();
        let reduced = reduced_motion(cx);
        let face = self.face.clone();
        let leaving = window.with_global_id(self.id, |id, window| {
            window.with_element_state(id, |state: Option<MorphState>, _| {
                let mut state = state.unwrap_or(MorphState {
                    face: face.clone(),
                    leaving: None,
                });
                if state.face != face {
                    let old = std::mem::replace(&mut state.face, face.clone());
                    state.leaving = (!reduced).then_some((old, now));
                }
                state.leaving = state
                    .leaving
                    .take()
                    .filter(|(_, at)| now.saturating_duration_since(*at) < MORPH.duration());
                (state.leaving.clone(), state)
            })
        });
        let Some((old, at)) = leaving else {
            return div().flex().min_w_0().child((self.build)(self.face));
        };
        request_frame(window);
        let t = MORPH.progress_at(now.saturating_duration_since(at));
        let shift = theme::MOTION_MORPH_SHIFT;
        div()
            .relative()
            .flex()
            .min_w_0()
            .child(
                div()
                    .relative()
                    .flex()
                    .min_w_0()
                    .opacity(t)
                    .top(px(shift * (1.0 - t)))
                    .child((self.build)(self.face)),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(-shift * t))
                    .flex()
                    .min_w_0()
                    .opacity(1.0 - t)
                    .child((self.build)(old)),
            )
    }
}

/// What a surface that leaves with an exit (a toast, a sheet, the palette)
/// showed, and the one leaving since when: each frame the owner says what
/// stands now, and gets back what is still on its way out.
pub struct Exits<T> {
    shown: Option<T>,
    leaving: Option<(T, Instant)>,
}

impl<T> Default for Exits<T> {
    fn default() -> Self {
        Self {
            shown: None,
            leaving: None,
        }
    }
}

impl<T: Clone> Exits<T> {
    /// This frame's `shown`, at `now`: one that went since the last frame
    /// (gone, or replaced by one not `same`) leaves now, and is returned
    /// with when it went while its `exit` runs. Under reduced motion
    /// nothing leaves.
    pub fn stage(
        &mut self,
        shown: Option<&T>,
        same: impl Fn(&T, &T) -> bool,
        exit: MotionSpec,
        now: Instant,
        reduced: bool,
    ) -> Option<(T, Instant)> {
        let went = match (self.shown.take(), shown) {
            (Some(was), Some(next)) if same(&was, next) => None,
            (was, _) => was,
        };
        if let Some(went) = went.filter(|_| !reduced) {
            self.leaving = Some((went, now));
        }
        self.shown = shown.cloned();
        let leaving =
            |left: Instant| !reduced && now.saturating_duration_since(left) < exit.duration();
        if !self
            .leaving
            .as_ref()
            .is_some_and(|(_, left)| leaving(*left))
        {
            self.leaving = None;
        }
        self.leaving.clone()
    }

    /// What stood goes at once, with no exit (the operator answered it).
    pub fn dismiss(&mut self) {
        self.shown = None;
        self.leaving = None;
    }
}

// ---------------------------------------------------------------------------
// Pulse clock: one throttled drive for every loop
// ---------------------------------------------------------------------------
//
// A `with_animation(...repeat())` loop asks for a frame on every display
// frame for as long as it is mounted: one working Thread held the whole
// cockpit at the display's refresh rate. The clock replaces that with one
// timer on a ~30fps grid. A loop reads its phase from [`loop_phase`] (or
// [`css_phase`]), which also declares
// when the loop's picture next changes (`ferrite_core::cadence`): the
// caret's fades and not its plateaus, a spinner's steps and not the
// instants between them. The timer wakes at the earliest declared change,
// snapped to the grid from the clock's epoch, and notifies only the views
// due then. A view that stops painting a loop declares nothing more and
// lapses after its last wake; with nothing declared the clock parks: no
// timer, no frame. All loops share one epoch, so two marks on screen stay
// phase-locked, and every frame drawn is the one the fixed rate drew at
// that instant.

fn pulse_tick() -> Duration {
    Duration::from_millis(theme::MOTION_PULSE_TICK_MS)
}

#[derive(Default)]
struct PulseClock {
    epoch: Option<Instant>,
    schedule: cadence::Schedule<EntityId>,
    /// The armed wake and its timer; `None` when parked.
    timer: Option<(Instant, gpui::Task<()>)>,
}

impl Global for PulseClock {}

impl PulseClock {
    fn grid(&mut self, now: Instant) -> cadence::Grid {
        cadence::Grid {
            epoch: *self.epoch.get_or_insert(now),
            tick: pulse_tick(),
        }
    }
}

/// How a loop's picture moves through its turn (`cadence::Motion`).
pub use ferrite_core::cadence::Motion;

/// The phase `[0, 1)` of a loop with this `period` and `motion`, on the
/// shared epoch, declaring `view`'s next draw for the instant its picture
/// next changes. Call it only while painting the loop. Reduced motion
/// returns the loop's start (0) and declares nothing.
pub fn loop_phase(period: Duration, motion: Motion, view: EntityId, cx: &mut App) -> f32 {
    run_loop(None, period, motion, view, cx)
}

/// [`loop_phase`] from the loop's own `origin` rather than the shared
/// epoch: the caret's blink restarts solid on every focus and edit.
pub fn loop_phase_from(
    origin: Instant,
    period: Duration,
    motion: Motion,
    view: EntityId,
    cx: &mut App,
) -> f32 {
    run_loop(Some(origin), period, motion, view, cx)
}

fn run_loop(
    origin: Option<Instant>,
    period: Duration,
    motion: Motion,
    view: EntityId,
    cx: &mut App,
) -> f32 {
    if reduced_motion(cx) {
        hold_still(view, cx);
        return 0.0;
    }
    if period.is_zero() {
        return 0.0;
    }
    let now = cx.background_executor().now();
    let clock = cx.default_global::<PulseClock>();
    let grid = clock.grid(now);
    let looped = cadence::Loop {
        origin: origin.unwrap_or(grid.epoch),
        period,
        motion,
    };
    if let Some(change) = looped.next_change(now).filter(|_| !quiet()) {
        clock.schedule.declare(view, grid.wake(change, now), now);
        arm(now, cx);
    }
    looped.phase(now)
}

/// `view` draws its loops still (reduced motion): its lease from before
/// goes now, and with nothing else waiting the clock parks, rather than
/// serving one more wake of a loop that no longer moves.
pub fn hold_still(view: EntityId, cx: &mut App) {
    let clock = cx.default_global::<PulseClock>();
    clock.schedule.withdraw(view);
    if clock.schedule.next_wake().is_none() {
        clock.timer = None;
    }
}

thread_local! {
    static QUIET: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Lay `f`'s loops out at their phase now without declaring them on the
/// clock: their view is not drawn again for them, because something else
/// draws them (the loops overlay, `loops_overlay::hosted`).
pub fn quietly<R>(f: impl FnOnce() -> R) -> R {
    QUIET.with(|quiet| quiet.set(quiet.get() + 1));
    let result = f();
    QUIET.with(|quiet| quiet.set(quiet.get() - 1));
    result
}

pub(crate) fn quiet() -> bool {
    QUIET.with(|quiet| quiet.get() > 0)
}

/// Text in `view` that changes with time but is no loop (a working clock's
/// `12s`, a nav row's `2m`) next changes at `at`: while a loop keeps the
/// clock running, `view` is drawn on the grid then, as the fixed rate drew
/// it; otherwise it waits for whatever next draws `view`. Nothing rides
/// under reduced motion or a held capture.
pub fn ride(view: EntityId, at: Instant, cx: &mut App) {
    if reduced_motion(cx) || held_loops().is_some() {
        return;
    }
    let now = cx.background_executor().now();
    let clock = cx.default_global::<PulseClock>();
    let wake = clock.grid(now).wake(at, now);
    clock.schedule.ride(view, wake, now);
    arm(now, cx);
}

/// Text in `view` that must move on its own at `at` whatever else runs
/// (a live tool call's `3s` → `4s`): `view` is drawn on the grid then,
/// under reduced motion too — a clock is no motion. Under reduced motion a
/// loop drawn in the same view withdraws its wakes (`run_loop`), so call
/// this after the view's loops.
pub fn wake_at(view: EntityId, at: Instant, cx: &mut App) {
    let now = cx.background_executor().now();
    let clock = cx.default_global::<PulseClock>();
    let wake = clock.grid(now).wake(at, now);
    clock.schedule.declare(view, wake, now);
    arm(now, cx);
}

/// Arm the one timer for the schedule's earliest wake, unless it is armed
/// for that or sooner. Nothing declared: it stays parked.
fn arm(now: Instant, cx: &mut App) {
    let clock = cx.default_global::<PulseClock>();
    let Some(wake) = clock.schedule.next_wake() else {
        return;
    };
    if clock
        .timer
        .as_ref()
        .is_some_and(|(armed, _)| *armed <= wake)
    {
        return;
    }
    let delay = wake.saturating_duration_since(now);
    let timer = cx.spawn(async move |cx| {
        cx.background_executor().timer(delay).await;
        cx.update(fire);
    });
    cx.default_global::<PulseClock>().timer = Some((wake, timer));
}

/// The timer's wake: notify each view due, then arm for the next.
fn fire(cx: &mut App) {
    let now = cx.background_executor().now();
    let clock = cx.default_global::<PulseClock>();
    clock.timer = None;
    let due = clock.schedule.take_due(now);
    if !due.is_empty() {
        #[cfg(any(test, feature = "test-support"))]
        testing::PULSE_TICKS.with(|ticks| ticks.set(ticks.get() + 1));
        for view in due {
            cx.notify(view);
        }
    }
    arm(now, cx);
}

/// The two clocks a browser runs its loops on, held at a fixed time: a
/// capture reproducing one instant of the prototype holds every loop where
/// the prototype's shot caught it. Its CSS animations (the caret's blink,
/// the working caption's shimmer) and its scripted ones (the spinners'
/// frames, stepped by timers) start a few milliseconds apart, so each runs
/// on its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HeldLoops {
    /// Elapsed on the CSS loops' clock: the caret's blink, the shimmer.
    pub css: Duration,
    /// Elapsed on the scripted loops' clock: the spinners.
    pub script: Duration,
}

thread_local! {
    static HELD_LOOPS: std::cell::Cell<Option<HeldLoops>> = const { std::cell::Cell::new(None) };
}

/// Hold every loop at `held` (a capture), or let them run (`None`).
pub fn hold_loops(held: Option<HeldLoops>) {
    HELD_LOOPS.with(|cell| cell.set(held));
}

/// The loops' held time, if a capture holds them.
pub fn held_loops() -> Option<HeldLoops> {
    HELD_LOOPS.with(std::cell::Cell::get)
}

fn phase_at(elapsed: Duration, period: Duration) -> f32 {
    cadence::phase_after(elapsed, period)
}

/// A CSS loop's phase (the caret's blink, the shimmer): the held capture
/// time's, else the pulse clock's (`loop_phase`).
pub fn css_phase(period: Duration, motion: Motion, view: EntityId, cx: &mut App) -> f32 {
    match held_loops() {
        Some(held) if !reduced_motion(cx) => phase_at(held.css, period),
        _ => loop_phase(period, motion, view, cx),
    }
}

// ---------------------------------------------------------------------------
// Frame loops: a loop drawn at the display's rate
// ---------------------------------------------------------------------------
//
// The working mark's orbs and the working caption's shimmer move at every
// instant, and a 30fps tick shows as steps. They read their phase on the pulse clock's epoch, so they stay in
// step with every other loop, and ask the display for the next frame. Every
// frame loop in a window shares one request: the first lease in a frame
// asks, later ones join it, and the frame notifies each view that leased.
// A loop that is not drawn, or is clipped out of sight, does not lease
// again, so the window falls quiet a frame later. macOS stops the frames
// of a window that cannot be seen.

/// One draw of a frame loop: its phase `[0, 1)`, and whether the draw
/// should lease the next frame ([`lease_frame`]). It does not when a
/// capture holds the loops, or when it is laid out quietly for the loops
/// overlay, which draws it itself.
#[derive(Clone, Copy, Debug)]
pub struct FrameLoop {
    pub phase: f32,
    pub leases: bool,
}

/// Which of a browser's two loop clocks a frame loop reproduces when a
/// capture holds the loops (`HeldLoops`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopClock {
    /// A CSS animation's: the shimmer.
    Css,
    /// A scripted animation's: the working mark.
    Script,
}

/// A frame loop with this `period`, now, on the shared epoch; `None` under
/// reduced motion, where the loop draws its still state.
pub fn frame_loop(period: Duration, clock: LoopClock, cx: &mut App) -> Option<FrameLoop> {
    if reduced_motion(cx) {
        return None;
    }
    if let Some(held) = held_loops() {
        let elapsed = match clock {
            LoopClock::Css => held.css,
            LoopClock::Script => held.script,
        };
        return Some(FrameLoop {
            phase: phase_at(elapsed, period),
            leases: false,
        });
    }
    let now = cx.background_executor().now();
    let epoch = cx.default_global::<PulseClock>().grid(now).epoch;
    Some(FrameLoop {
        phase: phase_at(now.saturating_duration_since(epoch), period),
        leases: !quiet(),
    })
}

/// The views each window's frame loops redraw on its next frame; a window
/// is listed while its one request is out.
#[derive(Default)]
struct FrameLeases(HashMap<gpui::WindowId, Vec<EntityId>>);

impl Global for FrameLeases {}

/// Draw the current view's frame loop again on the display's next frame,
/// through the view that redraws it most cheaply. Call at prepaint, when
/// the loop can be seen. All of a window's leases share one request.
pub fn lease_frame(window: &mut Window, cx: &mut App) {
    let view = frames_through(window.current_view());
    let id = window.window_handle().window_id();
    let leases = cx.default_global::<FrameLeases>().0.entry(id).or_default();
    let ask = leases.is_empty();
    if !leases.contains(&view) {
        leases.push(view);
    }
    if ask {
        window.on_next_frame(move |_, cx| {
            let due = cx
                .default_global::<FrameLeases>()
                .0
                .remove(&id)
                .unwrap_or_default();
            for view in due {
                cx.notify(view);
            }
        });
    }
}

/// The clock is parked: nothing is declared and no timer is armed.
#[cfg(any(test, feature = "test-support"))]
pub fn pulse_parked(cx: &App) -> bool {
    cx.try_global::<PulseClock>()
        .is_none_or(|clock| clock.timer.is_none())
}

// ---------------------------------------------------------------------------
// Hover blend: `transition-colors` for gpui's snapping hover
// ---------------------------------------------------------------------------
//
// gpui's `.hover()` style applies the frame the pointer enters. The blend
// fades it over its spec instead (a button's `HOVER_FADE`, a row's
// `HOVER_ROW`), notifying only the view that painted it: a per-key progress, advanced from wall
// time wherever it is read, flipped by an `on_hover` listener, re-anchored at
// its current value when the pointer reverses mid-flight. The pressed face
// stays a gpui `.active()` refinement, which overrides the blended ground
// at once: a press never waits on the fade.
//
// The store is a main-thread `thread_local`, so row builders without a `cx`
// can blend; the root view stamps each frame's time on it first
// ([`hover_frame_start`]). The pointer's flip notifies only the view that
// painted the listener (`Window::hover_listener_view`), so a hover in the
// nav leaves every cached transcript as it is; while a blend is mid-flight
// that view is drawn again each frame ([`hover_fades_active`]).
//
// A blend read by a cached view goes unread for as long as that view is
// reused, so an entry's own reads say nothing about whether its element is
// still mounted; the element's listener does, which gpui keeps for as long
// as the element is in the window, its view reused or not. An entry ends
// with its element, which never hears a leave as it goes: one that comes
// back starts at rest, and gpui tells it at once if the pointer is on it.
// Otherwise an entry is forgotten once it has faded back to rest.

/// How long a blend no listener holds (a press's, a key's cursor before its
/// row is drawn) is kept unread.
const HOVER_FORGET: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
struct FadeEntry {
    origin: f32,
    target: f32,
    started: Instant,
    /// When a draw last read it, or the pointer set it.
    read: Instant,
    /// The blend's timing: `HOVER_FADE`, unless the surface names its own
    /// ([`hover_listener_with`]).
    spec: MotionSpec,
    /// The view whose listener set it: drawn again while it fades.
    view: Option<EntityId>,
    /// Held by its element's listener, once one has it.
    mounted: Option<Weak<()>>,
}

impl FadeEntry {
    fn value(&self, now: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.started);
        if elapsed >= self.spec.duration() {
            return self.target;
        }
        lerp(self.origin, self.target, self.spec.progress_at(elapsed))
    }

    fn settled(&self, now: Instant) -> bool {
        self.origin == self.target
            || now.saturating_duration_since(self.started) >= self.spec.duration()
    }

    /// Its element has left the window.
    fn gone(&self) -> bool {
        self.mounted.as_ref().is_some_and(|mounted| mounted.strong_count() == 0)
    }
}

/// Per-key hover progress. Pure over an explicit `now`.
#[derive(Default)]
pub struct HoverFades {
    entries: HashMap<SharedString, FadeEntry>,
    /// The views painting a blend still mid-flight, as of the last tick.
    fading: Vec<EntityId>,
}

impl HoverFades {
    /// `set_with` on a button's blend, from no view.
    #[cfg(test)]
    pub fn set_at(&mut self, key: &SharedString, hovered: bool, reduced: bool, now: Instant) {
        self.set_with(key, hovered, reduced, now, HOVER_FADE, None);
    }

    /// The pointer entered (`hovered`) or left the element behind `key`,
    /// painted by `view`, blending on `spec` (`HOVER_FADE`, or a surface's
    /// own timing). Reduced motion snaps to the endpoint.
    pub fn set_with(
        &mut self,
        key: &SharedString,
        hovered: bool,
        reduced: bool,
        now: Instant,
        spec: MotionSpec,
        view: Option<EntityId>,
    ) {
        let target = if hovered { 1.0 } else { 0.0 };
        let Some(current) = self.entry(key).map(|entry| entry.value(now)) else {
            if hovered {
                let origin = if reduced { target } else { 0.0 };
                self.insert(key, origin, target, now, spec, view);
            }
            // A leave for a key never entered: nothing to fade.
            return;
        };
        let origin = if reduced { target } else { current };
        self.insert(key, origin, target, now, spec, view);
    }

    fn insert(
        &mut self,
        key: &SharedString,
        origin: f32,
        target: f32,
        now: Instant,
        spec: MotionSpec,
        view: Option<EntityId>,
    ) {
        let entry = FadeEntry {
            origin,
            target,
            started: now,
            read: now,
            spec,
            view,
            mounted: self.entries.get(key).and_then(|entry| entry.mounted.clone()),
        };
        self.entries.insert(key.clone(), entry);
    }

    /// `key`'s entry, forgotten here if its element is gone.
    fn entry(&mut self, key: &str) -> Option<&mut FadeEntry> {
        if self.entries.get(key).is_some_and(FadeEntry::gone) {
            self.entries.remove(key);
        }
        self.entries.get_mut(key)
    }

    /// What a listener for `key` holds while it is mounted: what the frame
    /// before it held, if its blend is not at rest.
    fn mounted(&mut self, key: &str) -> Rc<()> {
        let held = self.entry(key).and_then(|entry| entry.mounted.as_ref()?.upgrade()).unwrap_or_default();
        self.hold(key, &held);
        held
    }

    /// `key`'s blend ends with `mounted`.
    fn hold(&mut self, key: &str, mounted: &Rc<()>) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.mounted = Some(Rc::downgrade(mounted));
        }
    }

    /// Hover progress (0..1) for `key` at `now`; stamps it as drawn.
    pub fn value_at(&mut self, key: &str, now: Instant) -> f32 {
        self.entry(key).map_or(0.0, |entry| {
            entry.read = now;
            entry.value(now)
        })
    }

    /// Once per frame: drop entries back at rest, whose element is gone, or
    /// that no listener holds and nobody read for `HOVER_FORGET`; note the
    /// views whose blend is mid-flight, and say whether any is.
    pub fn tick_at(&mut self, now: Instant) -> bool {
        let mut active = false;
        let fading = &mut self.fading;
        fading.clear();
        self.entries.retain(|_, entry| {
            let unread = now.saturating_duration_since(entry.read);
            if entry.gone() || entry.mounted.is_none() && unread > HOVER_FORGET {
                return false;
            }
            let settled = entry.settled(now);
            if !settled {
                active = true;
                fading.extend(entry.view);
            }
            !(settled && entry.target == 0.0)
        });
        fading.sort_unstable();
        fading.dedup();
        active
    }
}

thread_local! {
    static HOVER_FADES: RefCell<HoverFades> = RefCell::new(HoverFades::default());
    /// The frame's clock, stamped by [`hover_frame_start`]: every blend in a
    /// frame reads one time, the executor's, so tests can step it.
    static HOVER_NOW: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

fn hover_now() -> Instant {
    HOVER_NOW.with(|now| now.get()).unwrap_or_else(Instant::now)
}

/// The frame hook's first half: call once per window frame, at the top of
/// the root view's render, before any blend is read.
pub fn hover_frame_start(cx: &App) {
    let now = cx.background_executor().now();
    HOVER_NOW.with(|cell| cell.set(Some(now)));
}

/// Forget every hover blend and the frame's clock: the blends live on the
/// thread, not the window, so a new window on the same thread (each
/// visual-reference scene's) starts with nothing under the pointer.
pub fn hover_reset() {
    HOVER_FADES.with(|fades| *fades.borrow_mut() = HoverFades::default());
    HOVER_NOW.with(|now| now.set(None));
}

/// Hover progress (0..1) for `key` this frame.
pub fn hover_t(key: &str) -> f32 {
    let now = hover_now();
    HOVER_FADES.with(|fades| fades.borrow_mut().value_at(key, now))
}

/// An `on_hover` listener driving the blend for `key`: pair it with a
/// [`hover_blend`] read of the same key on the same element. A button's
/// blend: `HOVER_FADE`, both ways.
pub fn hover_listener(key: SharedString) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    hover_listener_with(key, HOVER_FADE, HOVER_FADE)
}

/// [`hover_listener`] for a row (a nav row, a menu row, the sidebar's own
/// buttons), blending over `HOVER_ROW`.
pub fn hover_row(key: SharedString) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    hover_listener_with(key, HOVER_ROW, HOVER_ROW)
}

/// [`hover_listener`] blending in over `enter` and out over `leave`: what
/// a row reveals under the pointer, slower than a control's own hover.
pub fn hover_listener_with(
    key: SharedString,
    enter: MotionSpec,
    leave: MotionSpec,
) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
    let mounted = HOVER_FADES.with(|fades| fades.borrow_mut().mounted(&key));
    move |hovered, window, cx| {
        let view = window.hover_listener_view();
        turn(&key, *hovered, if *hovered { enter } else { leave }, view, window, cx);
        HOVER_FADES.with(|fades| fades.borrow_mut().hold(&key, &mounted));
    }
}

/// Turns the row behind `key` as [`hover_row`] does, with no pointer: a key
/// moving a cursor. It redraws `painter`, the view that paints the row, or
/// the window.
pub fn turn_row(key: &SharedString, hovered: bool, painter: Option<EntityId>, window: &mut Window, cx: &mut App) {
    turn(key, hovered, HOVER_ROW, painter, window, cx);
}

fn turn(
    key: &SharedString,
    hovered: bool,
    spec: MotionSpec,
    view: Option<EntityId>,
    window: &mut Window,
    cx: &mut App,
) {
    let reduced = reduced_motion(cx);
    let now = cx.background_executor().now();
    HOVER_FADES.with(|fades| fades.borrow_mut().set_with(key, hovered, reduced, now, spec, view));
    // Only the view that painted the blend draws it: notifying that view
    // (through the one that redraws it most cheaply) redraws it and its
    // ancestors, and reuses every other cached view (the transcripts, the
    // Cockpit's parts). With no view, refresh, as a gpui `.hover()` style
    // does on the same event.
    match view {
        Some(view) => cx.notify(frames_through(view)),
        None => window.refresh(),
    }
}

/// The press blend of the element whose hover blend is `key`.
fn press_key(key: &str) -> SharedString {
    format!("press:{key}").into()
}

/// A control's press: `element`, whose hover blend is `key`, squishes to
/// `pressed` (`MOTION_BUTTON_PRESS` a text button's, `MOTION_CONTROL_PRESS`
/// an icon button's and Send's) about its centre over `PRESS` while the
/// primary button is down on it, and comes back over the same when it comes
/// up, wherever. The scale is painted only, so the press lands where it
/// rests. Its frames ride the hover blends' (the view that painted the hover
/// draws them). Reduced motion: no squish.
///
/// The release is heard in the capture phase, over the element or off it:
/// the element's own click runs first in the bubble phase, and a click that
/// stops the event there would leave the press squashed.
pub fn pressable<E: InteractiveElement + Styled>(element: E, key: SharedString, pressed: f32) -> E {
    let t = hover_t(&press_key(&key));
    let mut element = scaled(element, lerp(1.0, pressed, t), FROM_CENTRE);
    let (down, up, away) = (key.clone(), key.clone(), key);
    let listeners = element.interactivity();
    listeners.on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
        press(&down, true, window, cx)
    });
    listeners.capture_any_mouse_up(move |event, window, cx| {
        if event.button == gpui::MouseButton::Left {
            press(&up, false, window, cx)
        }
    });
    listeners.on_mouse_up_out(gpui::MouseButton::Left, move |_, window, cx| {
        press(&away, false, window, cx)
    });
    element
}

/// The button behind `key` went down or came up: its press blend turns,
/// drawn by the view that painted its hover. A release of a button never
/// pressed (every button hears a release anywhere) does nothing.
fn press(key: &SharedString, down: bool, window: &mut Window, cx: &mut App) {
    if reduced_motion(cx) {
        return;
    }
    let now = cx.background_executor().now();
    let turned = HOVER_FADES.with(|fades| {
        let mut fades = fades.borrow_mut();
        let pressed = press_key(key);
        let was = fades
            .entries
            .get(&pressed)
            .is_some_and(|entry| entry.target == 1.0);
        if was == down {
            return None;
        }
        let view = fades.entries.get(key).and_then(|entry| entry.view);
        fades.set_with(&pressed, down, false, now, PRESS, view);
        Some(view)
    });
    match turned {
        Some(Some(view)) => cx.notify(frames_through(view)),
        Some(None) => window.refresh(),
        None => {}
    }
}

/// The frame hook's second half: call once per window frame, at the root
/// view's render tail. True while a blend is mid-flight and frames must keep
/// coming; the views painting one are [`hover_fading_views`].
pub fn hover_fades_active() -> bool {
    let now = hover_now();
    HOVER_FADES.with(|fades| fades.borrow_mut().tick_at(now))
}

/// The views to draw again for the blends still mid-flight, as of the last
/// [`hover_fades_active`] (each painting view through [`frames_through`]):
/// the root notifies them with its next frame (a cached view would
/// otherwise be reused, its blend frozen).
pub fn hover_fading_views() -> Vec<EntityId> {
    let mut views: Vec<EntityId> = HOVER_FADES.with(|fades| {
        fades
            .borrow()
            .fading
            .iter()
            .map(|view| frames_through(*view))
            .collect()
    });
    views.sort_unstable();
    views.dedup();
    views
}

/// Blend two colours the way a browser transitions them: sRGB components
/// with premultiplied alpha, so a wash fading in from transparent brightens
/// without passing through grey.
pub fn mix(from: Hsla, to: Hsla, t: f32) -> Hsla {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 {
        return from;
    }
    if t >= 1.0 {
        return to;
    }
    let (f, g) = (Rgba::from(from), Rgba::from(to));
    let a = lerp(f.a, g.a, t);
    if a <= f32::EPSILON {
        return Hsla::from(Rgba { a: 0.0, ..g });
    }
    Hsla::from(Rgba {
        r: lerp(f.r * f.a, g.r * g.a, t) / a,
        g: lerp(f.g * f.a, g.g * g.a, t) / a,
        b: lerp(f.b * f.a, g.b * g.a, t) / a,
        a,
    })
}

/// The rest → hover colour at `key`'s current progress.
pub fn hover_blend(key: &str, rest: Hsla, hover: Hsla) -> Hsla {
    mix(rest, hover, hover_t(key))
}

// ---------------------------------------------------------------------------
// Reduced motion
// ---------------------------------------------------------------------------

/// The one reduced-motion switch: gpui's flag, which every `with_animation`
/// and kit spring already honours — and, in unit tests, the kit itself
/// unless a test drives it ([`live`]).
pub fn reduced_motion(cx: &App) -> bool {
    cx.reduce_motion() || !live()
}

/// Whether the kit animates at all. Always, except in unit tests, where it
/// rests unless a test asks for it (`testing::drive`). The suite asserts
/// layout and hit targets straight after a state change, on a clock it
/// steps by hand: live entrances would put those readings mid-flight, and
/// the kit's own springs and cards (gpui's `with_animation`) run on the
/// wall clock besides. A pulse tick nobody asked for would also blank the
/// transcripts' test
/// selectors (gpui's test window keeps no `debug_bounds` for a cached view
/// it reuses). Resting, the kit behaves as it does under reduced motion.
pub(crate) fn live() -> bool {
    #[cfg(any(test, feature = "test-support"))]
    return testing::DRIVE.with(std::cell::Cell::get);
    #[cfg(not(any(test, feature = "test-support")))]
    true
}

#[cfg(any(test, feature = "test-support"))]
pub mod testing {
    thread_local! {
        pub(super) static DRIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        pub(super) static PULSE_TICKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// How many times the pulse clock has ticked views on this thread: the
    /// budget a window of loops is measured against.
    pub fn pulse_ticks() -> usize {
        PULSE_TICKS.with(std::cell::Cell::get)
    }

    /// This test (its thread) runs the motion kit live.
    pub fn drive() {
        DRIVE.with(|drive| drive.set(true));
    }

    /// Every hover blend held now, and its value this frame (read without
    /// stamping it as drawn).
    pub fn hover_values() -> Vec<(gpui::SharedString, f32)> {
        let now = super::hover_now();
        super::HOVER_FADES.with(|fades| {
            fades
                .borrow()
                .entries
                .iter()
                .map(|(key, entry)| (key.clone(), entry.value(now)))
                .collect()
        })
    }

    /// Whether `window`'s frame loops have their one request out
    /// ([`super::lease_frame`]): the frame they ask for, among those the
    /// window waits on.
    pub fn frame_leased(window: &gpui::Window, cx: &gpui::App) -> bool {
        cx.try_global::<super::FrameLeases>().is_some_and(|leases| {
            leases
                .0
                .get(&window.window_handle().window_id())
                .is_some_and(|views| !views.is_empty())
        })
    }

    /// The pulse clock's grid: its epoch and tick, once anything declared.
    pub fn grid(cx: &gpui::App) -> Option<(std::time::Instant, std::time::Duration)> {
        let epoch = cx.try_global::<super::PulseClock>()?.epoch?;
        Some((epoch, super::pulse_tick()))
    }
}

/// What decides the reduced-motion flag, besides the system setting.
#[derive(Clone, Copy, Default)]
struct MotionSources {
    /// `FERRITE_REDUCE_MOTION=1` (or `0`): wins over everything else.
    forced: Option<bool>,
    /// The window's adapter draws on the CPU ([`adopt_renderer`]).
    software_renderer: bool,
}

impl Global for MotionSources {}

/// Sets gpui's flag from every source: the one place it is decided.
fn apply_motion_sources(cx: &mut App) {
    let sources = cx.try_global::<MotionSources>().copied().unwrap_or_default();
    let reduce = sources
        .forced
        .unwrap_or(cx.system_reduce_motion() || sources.software_renderer);
    cx.set_reduce_motion(reduce);
}

/// Launch: adopt the system's Reduce Motion setting, and follow it while
/// the app runs. gpui reads no platform setting itself, so without this
/// the flag is never set. `FERRITE_REDUCE_MOTION=1` (or `0`) overrides it.
pub fn init(cx: &mut App) {
    let forced = std::env::var("FERRITE_REDUCE_MOTION")
        .ok()
        .map(|value| value.trim() == "1");
    cx.set_global(MotionSources {
        forced,
        ..Default::default()
    });
    apply_motion_sources(cx);
    cx.on_system_reduce_motion_change(apply_motion_sources).detach();
}

/// The window opened on `specs`' adapter. One that draws on the CPU (a
/// machine with no GPU: a VM, a CI runner) repaints the whole window on the
/// processor for every frame a loop asks for, so motion holds still there as
/// it does under the system's Reduce Motion. `FERRITE_REDUCE_MOTION=0` still
/// turns it back on. macOS and the headless window report no adapter.
pub fn adopt_renderer(specs: Option<GpuSpecs>, cx: &mut App) {
    // Windows' render-only adapter on a machine without a GPU is WARP, but
    // DXGI flags only the explicit WARP adapter as software.
    let software = specs.is_some_and(|specs| {
        specs.is_software_emulated || specs.device_name == "Microsoft Basic Render Driver"
    });
    let sources = cx.default_global::<MotionSources>();
    sources.software_renderer = software;
    apply_motion_sources(cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{div, prelude::*, Context, TestAppContext};

    fn close(actual: f32, expected: f32, tol: f32, what: &str) {
        assert!(
            (actual - expected).abs() <= tol,
            "{what}: got {actual}, expected {expected} ±{tol}"
        );
    }

    const CURVES: [CubicBezier; 4] = [
        EASE_EXPO,
        CubicBezier::new(0.0, 0.0, 0.58, 1.0),
        EASE,
        EASE_STANDARD,
    ];

    #[test]
    fn a_linear_bezier_is_the_identity() {
        let linear = CubicBezier::new(0.0, 0.0, 1.0, 1.0);
        for x in [0.0, 0.1, 0.25, 0.5, 0.75, 0.9, 1.0] {
            close(linear.eval(x), x, 1e-4, "linear");
        }
    }

    /// Reference values computed independently with 80-step bisection
    /// (Zeron's table).
    #[test]
    fn the_catalog_curves_hit_their_css_values() {
        let cases: [(&str, CubicBezier, [f32; 5]); 3] = [
            (
                "expo",
                EASE_EXPO,
                [0.494391, 0.825622, 0.971779, 0.997677, 0.999878],
            ),
            (
                // CSS `ease-out`: no catalog entry rides it any more, but the
                // solver still answers its reference values.
                "ease-out",
                CubicBezier::new(0.0, 0.0, 0.58, 1.0),
                [0.160572, 0.378138, 0.684643, 0.906535, 0.982973],
            ),
            (
                "ease",
                EASE,
                [0.094796, 0.408511, 0.802403, 0.960459, 0.994316],
            ),
        ];
        for (name, curve, expected) in cases {
            for (x, want) in [0.1, 0.25, 0.5, 0.75, 0.9].into_iter().zip(expected) {
                close(curve.eval(x), want, 1e-3, name);
            }
        }
    }

    #[test]
    fn every_curve_is_monotonic_and_never_leaves_the_unit_interval() {
        for curve in CURVES {
            assert_eq!(curve.eval(0.0), 0.0);
            assert_eq!(curve.eval(1.0), 1.0);
            assert_eq!(curve.eval(-0.5), 0.0);
            assert_eq!(curve.eval(1.5), 1.0);
            let mut last = 0.0;
            for i in 0..=20_000u32 {
                let y = curve.eval(i as f32 / 20_000.0);
                assert!((0.0..=1.0).contains(&y), "{curve:?} escaped at {i}: {y}");
                assert!(y >= last - 1e-4, "{curve:?} not monotonic at {i}");
                last = y;
            }
            for x in [0.999_999f32, 0.999_999_9, 1.0 - f32::EPSILON] {
                assert!((0.0..=1.0).contains(&curve.eval(x)));
            }
        }
    }

    /// The overshoot curves pass their end and come back (a spring's
    /// settle): `eval` lets them, and still lands on 1.
    #[test]
    fn an_overshoot_passes_its_end_and_settles() {
        let peak = (0..=100)
            .map(|i| EASE_OVERSHOOT.eval(i as f32 / 100.0))
            .fold(0.0f32, f32::max);
        assert!(peak > 1.0 && peak < 1.2, "peak {peak}");
        assert_eq!(EASE_OVERSHOOT.eval(1.0), 1.0);
        assert_eq!(EASE_OVERSHOOT.eval(0.0), 0.0);
    }

    /// A delayed spec holds at its start, then moves over its own time;
    /// a 0ms spec lands the instant it starts.
    #[test]
    fn a_delay_holds_then_moves() {
        let ms = Duration::from_millis;
        let delayed = spec(120, EASE_SNAP).after(100);
        assert_eq!(delayed.duration(), ms(220));
        assert_eq!(delayed.progress_at(ms(0)), 0.0);
        assert_eq!(delayed.progress_at(ms(100)), 0.0, "still waiting");
        let mid = delayed.progress_at(ms(160));
        assert!(mid > 0.0 && mid < 1.0, "moving {mid}");
        assert_eq!(delayed.progress_at(ms(220)), 1.0);
    }

    /// What stood leaves as it goes, for its exit and no longer; the same
    /// one standing on never leaves; a dismissal and reduced motion leave
    /// nothing behind.
    #[test]
    fn an_exit_plays_for_its_spec_and_no_longer() {
        let t0 = Instant::now();
        let ms = |m: u64| t0 + Duration::from_millis(m);
        let same = |a: &u32, b: &u32| a == b;
        let mut exits = Exits::default();
        assert!(exits
            .stage(Some(&1), same, PALETTE_OUT, t0, false)
            .is_none());
        assert!(exits
            .stage(Some(&1), same, PALETTE_OUT, ms(50), false)
            .is_none());
        assert_eq!(
            exits.stage(None, same, PALETTE_OUT, ms(100), false),
            Some((1, ms(100)))
        );
        assert!(exits
            .stage(None, same, PALETTE_OUT, ms(219), false)
            .is_some());
        assert!(
            exits
                .stage(None, same, PALETTE_OUT, ms(220), false)
                .is_none(),
            "done"
        );
        // Replaced: the old one leaves under the new.
        exits.stage(Some(&2), same, PALETTE_OUT, ms(300), false);
        assert_eq!(
            exits.stage(Some(&3), same, PALETTE_OUT, ms(310), false),
            Some((2, ms(310)))
        );
        exits.dismiss();
        assert!(exits
            .stage(None, same, PALETTE_OUT, ms(320), false)
            .is_none());
        let mut reduced = Exits::default();
        reduced.stage(Some(&1), same, PALETTE_OUT, t0, true);
        assert!(reduced
            .stage(None, same, PALETTE_OUT, ms(1), true)
            .is_none());
    }

    #[test]
    fn a_tween_eases_to_its_target_and_retargets_from_where_it_is() {
        let t0 = Instant::now();
        let ms = |m: u64| t0 + Duration::from_millis(m);
        let open = Tween::new(52.0, 286.0, DIALOG, t0);
        assert_eq!(open.value(t0, false), 52.0);
        assert!(open.running(ms(100), false));
        let mid = open.value(ms(100), false);
        assert!(mid > 52.0 && mid < 286.0, "mid-flight {mid}");
        assert_eq!(open.value(ms(200), false), 286.0);
        assert!(!open.running(ms(200), false), "done at the spec's end");

        // Flipped back mid-flight: the new tween starts on screen, not at
        // the far end.
        let back = Tween::retarget(Some(open), 286.0, 52.0, DIALOG, ms(100), false);
        close(back.from, mid, 1e-3, "continuity");
        assert_eq!(back.value(ms(300), false), 52.0);

        // Nothing moving: from the resting value.
        let rest = Tween::retarget(None, 286.0, 52.0, DIALOG, t0, false);
        assert_eq!(rest.from, 286.0);
    }

    #[test]
    fn reduced_motion_snaps_a_tween_to_its_end_state() {
        let t0 = Instant::now();
        let tween = Tween::new(52.0, 286.0, DIALOG, t0);
        assert_eq!(tween.value(t0, true), 286.0);
        assert!(!tween.running(t0, true), "no frame is asked for");
    }

    /// A slot slides in over `SLIDE` and out over it, turns around
    /// mid-flight from where it is, and is shut only once its exit has run.
    #[test]
    fn a_reveal_slides_open_and_shut_and_turns_around() {
        let t0 = Instant::now();
        let ms = |m: u64| t0 + Duration::from_millis(m);
        let mut slot = Reveal::opening(SLIDE, SLIDE, t0);
        assert_eq!(slot.value(t0, false), 0.0, "it starts shut");
        let mid = slot.value(ms(60), false);
        assert!(mid > 0.0 && mid < 1.0 && slot.running(ms(60), false));
        assert!(mid > 0.3, "an ease-out is ahead of linear: {mid}");

        slot.set(false, ms(60), false);
        close(
            slot.value(ms(60), false),
            mid,
            1e-4,
            "turns around on screen",
        );
        assert!(
            !slot.shut(ms(60), false),
            "a closing slot outlives its close"
        );
        assert!(slot.shut(ms(60 + theme::MOTION_SLIDE.ms), false));
        assert_eq!(slot.value(ms(60 + theme::MOTION_SLIDE.ms), false), 0.0);

        slot.set(true, ms(400), false);
        slot.land(ms(410));
        assert_eq!(slot.value(ms(410), false), 1.0, "landed where it was going");
        assert!(!slot.running(ms(410), false));

        // At rest from the start: no entrance.
        let rest = Reveal::open(SLIDE, SLIDE, t0);
        assert_eq!(rest.value(t0, false), 1.0);
        assert!(!rest.running(t0, false));
    }

    #[test]
    fn reduced_motion_snaps_a_reveal() {
        let t0 = Instant::now();
        let mut slot = Reveal::opening(SLIDE, SLIDE, t0);
        assert_eq!(slot.value(t0, true), 1.0);
        assert!(!slot.running(t0, true));
        slot.set(false, t0, true);
        assert!(slot.shut(t0, true), "closed at once: the slot can go");
    }

    #[test]
    fn the_hover_blend_ramps_and_reverses_without_a_jump() {
        let mut fades = HoverFades::default();
        let key = SharedString::from("row");
        let t0 = Instant::now();
        let ms = |m: u64| t0 + Duration::from_millis(m);

        fades.set_at(&key, true, false, t0);
        assert_eq!(fades.value_at("row", t0), 0.0);
        let rising = fades.value_at("row", ms(20));
        assert!(rising > 0.0 && rising < 1.0, "mid-flight {rising}");
        assert_eq!(fades.value_at("row", ms(HOVER_FADE.duration_ms)), 1.0);

        fades.set_at(&key, true, false, t0);
        let at_flip = fades.value_at("row", ms(20));
        fades.set_at(&key, false, false, ms(20));
        close(fades.value_at("row", ms(20)), at_flip, 1e-4, "continuity");
        assert!(fades.value_at("row", ms(40)) < at_flip, "falls back");
        assert_eq!(
            fades.value_at("row", ms(20 + HOVER_FADE.duration_ms)),
            0.0,
            "lands at rest"
        );
    }

    /// A row's hover blends over its own spec, quicker than a button's.
    #[test]
    fn a_row_hover_blends_over_its_spec() {
        let mut fades = HoverFades::default();
        let key = SharedString::from("row");
        let t0 = Instant::now();
        let ms = |m: u64| t0 + Duration::from_millis(m);
        fades.set_with(&key, true, false, t0, HOVER_ROW, None);
        assert_eq!(fades.value_at("row", t0), 0.0);
        assert!(fades.tick_at(t0), "it asks for frames");
        assert_eq!(fades.value_at("row", ms(HOVER_ROW.duration_ms)), 1.0);
        assert!(HOVER_ROW.duration_ms < HOVER_FADE.duration_ms);
    }

    #[test]
    fn reduced_motion_snaps_the_hover_blend() {
        let mut fades = HoverFades::default();
        let key = SharedString::from("row");
        let t0 = Instant::now();
        fades.set_at(&key, true, true, t0);
        assert_eq!(fades.value_at("row", t0), 1.0, "enter snaps");
        assert!(!fades.tick_at(t0), "and asks for no frame");
        fades.set_at(&key, false, true, t0);
        assert_eq!(fades.value_at("row", t0), 0.0, "leave snaps");
    }

    #[test]
    fn the_hover_tick_reports_flight_and_prunes_what_is_gone() {
        let mut fades = HoverFades::default();
        let key = SharedString::from("a");
        let t0 = Instant::now();
        let ms = |m: u64| t0 + Duration::from_millis(m);

        fades.set_at(&SharedString::from("ghost"), false, false, t0);
        assert!(
            fades.entries.is_empty(),
            "a leave without an enter is inert"
        );

        fades.set_at(&key, true, false, t0);
        fades.value_at("a", ms(50));
        assert!(fades.tick_at(ms(50)), "mid-flight keeps frames coming");
        fades.value_at("a", ms(200));
        assert!(!fades.tick_at(ms(200)), "settled hovered: no frame");
        assert_eq!(fades.entries.len(), 1, "a hovered entry is kept");

        fades.set_at(&key, false, false, ms(250));
        fades.value_at("a", ms(450));
        assert!(!fades.tick_at(ms(450)));
        assert!(fades.entries.is_empty(), "rest entries are pruned");

        // Held by no listener: unread past `HOVER_FORGET`, it is forgotten.
        fades.set_at(&key, true, false, ms(500));
        fades.tick_at(ms(516));
        assert_eq!(fades.entries.len(), 1, "a frame unread is no unmount");
        fades.tick_at(ms(500) + HOVER_FORGET + Duration::from_millis(16));
        assert!(fades.entries.is_empty(), "unread entry evicted");
    }

    /// A hovered link in a cached transcript goes unread while the rest of
    /// the window draws: frames pass without it, and when the transcript
    /// draws again (the next streamed line) it still reads hovered.
    #[test]
    fn a_hovered_blend_survives_frames_its_cached_view_skips() {
        let mut fades = HoverFades::default();
        let key = SharedString::from("link");
        let t0 = Instant::now();
        let ms = |m: u64| t0 + Duration::from_millis(m);
        fades.set_with(&key, true, false, t0, HOVER_FADE, None);
        assert_eq!(fades.value_at("link", ms(150)), 1.0);
        for frame in 1..=30 {
            fades.tick_at(ms(150 + frame * 33));
        }
        assert_eq!(
            fades.value_at("link", ms(1_200)),
            1.0,
            "still under the pointer, still underlined"
        );

        let mounted = fades.mounted("link");
        fades.tick_at(ms(60_000));
        assert_eq!(fades.value_at("link", ms(60_000)), 1.0, "a minute on");
        drop(mounted);
        assert_eq!(fades.value_at("link", ms(60_016)), 0.0, "gone with its link");
    }

    /// A row the press on it took off screen comes back as the pointer
    /// finds it: at rest with the pointer elsewhere, lit with it there.
    #[gpui::test]
    fn an_element_that_comes_back_is_lit_only_under_the_pointer(cx: &mut TestAppContext) {
        struct Row(bool);
        impl Render for Row {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                hover_frame_start(cx);
                let row = div().id("row").size(px(40.)).on_hover(hover_listener("comes-back".into()));
                let view = div().size_full().children(self.0.then_some(row));
                hover_fades_active();
                view
            }
        }
        fn show(row: &gpui::Entity<Row>, shown: bool, cx: &mut gpui::VisualTestContext) {
            row.update(cx, |row, cx| {
                row.0 = shown;
                cx.notify();
            });
            cx.run_until_parked();
            cx.executor().advance_clock(HOVER_FADE.duration());
            row.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
        hover_reset();
        let at = |x: f32| gpui::point(px(x), px(20.));
        let (row, cx) = cx.add_window_view(|_, _| Row(true));
        cx.simulate_mouse_move(at(20.), None, gpui::Modifiers::none());
        show(&row, true, cx);
        assert_eq!(hover_t("comes-back"), 1.0, "under the pointer");

        show(&row, false, cx);
        show(&row, true, cx);
        assert_eq!(hover_t("comes-back"), 1.0, "back under the pointer");

        show(&row, false, cx);
        cx.simulate_mouse_move(at(200.), None, gpui::Modifiers::none());
        show(&row, true, cx);
        assert_eq!(hover_t("comes-back"), 0.0, "back with the pointer elsewhere");
        hover_reset();
    }

    /// A control in a cached view, writing down the hover each draw reads.
    struct Control {
        shown: bool,
        listens: bool,
        drawn: Rc<RefCell<Vec<f32>>>,
    }

    impl Render for Control {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.drawn.borrow_mut().push(hover_t("control"));
            let control = div().id("control").size_full();
            div().size_full().children(self.shown.then(|| {
                if self.listens {
                    control.on_hover(hover_row("control".into()))
                } else {
                    control
                }
            }))
        }
    }

    /// The window's root, ticking the blends as the Cockpit does.
    struct Root(gpui::Entity<Control>);

    impl Render for Root {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            hover_frame_start(cx);
            hover_fades_active();
            gpui::AnyView::from(self.0.clone())
                .cached(gpui::StyleRefinement::default().size_full())
        }
    }

    /// A hover lasts as long as the element under the pointer: past any
    /// spell its cached view is reused for, and no longer than the element
    /// is drawn and listening.
    #[gpui::test]
    fn a_hover_lives_as_long_as_its_element(cx: &mut TestAppContext) {
        let drawn = Rc::new(RefCell::new(Vec::new()));
        let log = drawn.clone();
        let mut control = None;
        let (root, cx) = cx.add_window_view(|_, cx| {
            let made = cx.new(|_| Control { shown: true, listens: true, drawn: log });
            control = Some(made.clone());
            Root(made)
        });
        let control = control.unwrap();
        let (on, off) = (gpui::point(px(20.), px(20.)), gpui::point(px(-20.), px(-20.)));
        // Change the control and draw it: the hover each draw read.
        let change = |cx: &mut gpui::VisualTestContext, change: fn(&mut Control)| {
            let before = drawn.borrow().len();
            control.update(cx, |control, cx| {
                change(control);
                cx.notify();
            });
            cx.run_until_parked();
            drawn.borrow()[before..].to_vec()
        };
        cx.run_until_parked();
        cx.simulate_mouse_move(on, None, gpui::Modifiers::none());
        assert_eq!(change(cx, |_| ()), [1.0], "under the pointer");

        let before = drawn.borrow().len();
        for _ in 0..50 {
            cx.executor().advance_clock(Duration::from_millis(100));
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
        }
        assert_eq!(drawn.borrow().len(), before, "the premise: 5s of frames reuse the view");
        assert_eq!(change(cx, |_| ()), [1.0], "still under the pointer");

        change(cx, |control| control.shown = false);
        cx.simulate_mouse_move(off, None, gpui::Modifiers::none());
        let back = change(cx, |control| control.shown = true);
        assert_eq!(back, [0.0], "unmounted under the pointer, it comes back at rest");

        cx.simulate_mouse_move(on, None, gpui::Modifiers::none());
        assert_eq!(change(cx, |_| ()), [1.0]);
        change(cx, |control| control.listens = false);
        cx.simulate_mouse_move(off, None, gpui::Modifiers::none());
        let back = change(cx, |control| control.listens = true);
        assert!(
            !back.is_empty() && back.iter().all(|hover| *hover == 0.0),
            "and so does one that stopped listening: {back:?}"
        );
    }

    /// The views that painted a blend still mid-flight are named, once each,
    /// so the root can draw them again with its next frame.
    #[test]
    fn the_hover_tick_names_the_views_mid_flight() {
        let mut fades = HoverFades::default();
        let t0 = Instant::now();
        let ms = |m: u64| t0 + Duration::from_millis(m);
        let (a, b) = (EntityId::from(1u64), EntityId::from(2u64));
        fades.set_with(&"one".into(), true, false, t0, HOVER_FADE, Some(a));
        fades.set_with(&"two".into(), true, false, t0, HOVER_FADE, Some(a));
        fades.set_with(&"three".into(), true, false, ms(100), HOVER_FADE, Some(b));
        assert!(fades.tick_at(ms(50)));
        assert_eq!(fades.fading, [a, b]);
        assert!(fades.tick_at(ms(150)), "b is still fading");
        assert_eq!(fades.fading, [b]);
        assert!(!fades.tick_at(ms(300)));
        assert!(fades.fading.is_empty());
    }

    #[test]
    fn mix_blends_in_premultiplied_srgb() {
        let rest: Hsla = gpui::rgb(theme::GROUND).into();
        let hover: Hsla = theme::SEL.into();
        assert_eq!(mix(rest, hover, 0.0), rest);
        assert_eq!(mix(rest, hover, 1.0), hover);
        let wash = gpui::transparent_black();
        let half = mix(wash, hover, 0.5);
        close(half.a, hover.a / 2.0, 1e-4, "alpha ramps");
        let (h, half) = (Rgba::from(hover), Rgba::from(half));
        close(half.r, h.r, 1e-3, "the wash keeps its colour");
    }

    struct Loop {
        painting: bool,
        renders: usize,
        phase: f32,
    }

    impl Render for Loop {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            self.renders += 1;
            if self.painting {
                self.phase = loop_phase(
                    Duration::from_millis(1_000),
                    Motion::Continuous,
                    cx.entity_id(),
                    cx,
                );
            }
            div().size_4()
        }
    }

    /// A mounted loop re-renders its view at the clock's ~30fps, not the
    /// display's rate; unmounted, its lease lapses, the clock parks, and
    /// the window is left with no timer and no frame.
    #[gpui::test]
    fn the_pulse_clock_ticks_while_leased_and_parks_when_unmounted(cx: &mut TestAppContext) {
        testing::drive();
        let (view, cx) = cx.add_window_view(|_, _| Loop {
            painting: true,
            renders: 0,
            phase: 0.0,
        });
        cx.run_until_parked();
        assert!(
            !cx.update(|_, cx| pulse_parked(cx)),
            "a lease starts the clock"
        );
        let before = view.read_with(cx, |view, _| view.renders);
        for _ in 0..10 {
            cx.executor().advance_clock(pulse_tick());
            cx.run_until_parked();
        }
        let after = view.read_with(cx, |view, _| view.renders);
        assert_eq!(after - before, 10, "one render per tick");
        let phase = view.read_with(cx, |view, _| view.phase);
        assert!(phase > 0.0 && phase < 1.0, "the phase advances: {phase}");
        assert_eq!(
            cx.update(|window, cx| window.simulate_next_frame(cx)),
            0,
            "the clock asks for no display frame of its own"
        );

        view.update(cx, |view, cx| {
            view.painting = false;
            cx.notify();
        });
        cx.run_until_parked();
        // Its last declared wake (the next tick) passes undeclared.
        cx.executor().advance_clock(pulse_tick() * 2);
        cx.run_until_parked();
        assert!(
            cx.update(|_, cx| pulse_parked(cx)),
            "the lapsed clock parks"
        );
        let parked = view.read_with(cx, |view, _| view.renders);
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert_eq!(
            view.read_with(cx, |view, _| view.renders),
            parked,
            "and stays quiet"
        );
    }

    struct Switch {
        on: bool,
        drawn: std::rc::Rc<std::cell::Cell<f32>>,
    }

    impl Render for Switch {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let drawn = self.drawn.clone();
            let fold = settled("switch", self.on, FADE_QUICK, move |value| {
                drawn.set(value);
                div().size_4()
            });
            div().child(fold)
        }
    }

    fn switch(
        cx: &mut TestAppContext,
        on: bool,
    ) -> (
        gpui::Entity<Switch>,
        std::rc::Rc<std::cell::Cell<f32>>,
        &mut gpui::VisualTestContext,
    ) {
        let drawn = std::rc::Rc::new(std::cell::Cell::new(-1.0));
        let seen = drawn.clone();
        let (view, cx) = cx.add_window_view(move |_, _| Switch { on, drawn: seen });
        cx.run_until_parked();
        (view, drawn, cx)
    }

    fn flip(view: &gpui::Entity<Switch>, on: bool, cx: &mut gpui::VisualTestContext) {
        view.update(cx, |view, cx| {
            view.on = on;
            cx.notify();
        });
        cx.run_until_parked();
    }

    fn next_frame(cx: &mut gpui::VisualTestContext) -> usize {
        let frames = cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
        frames
    }

    /// A settled element lands on the state it is first drawn in; a flip
    /// eases over its spec with frames only while it moves, and a flip back
    /// mid-flight turns around from where it is.
    #[gpui::test]
    fn a_settled_element_lands_on_first_paint_and_eases_a_flip(cx: &mut TestAppContext) {
        testing::drive();
        let (view, drawn, cx) = switch(cx, true);
        assert_eq!(drawn.get(), 1.0, "first paint lands open");
        assert_eq!(next_frame(cx), 0, "and asks for nothing");

        flip(&view, false, cx);
        cx.executor().advance_clock(Duration::from_millis(75));
        assert!(next_frame(cx) > 0, "mid-flight asks for frames");
        let mid = drawn.get();
        assert!(mid > 0.0 && mid < 1.0, "mid-flight {mid}");

        flip(&view, true, cx);
        close(drawn.get(), mid, 1e-3, "turns around from where it is");
        cx.executor()
            .advance_clock(Duration::from_millis(theme::MOTION_FADE_QUICK.ms));
        next_frame(cx);
        assert_eq!(drawn.get(), 1.0);
        assert_eq!(next_frame(cx), 0, "settled: no frames");
    }

    /// Reduced motion lands every flip.
    #[gpui::test]
    fn reduced_motion_lands_a_settled_flip(cx: &mut TestAppContext) {
        testing::drive();
        cx.update(|cx| cx.set_reduce_motion(true));
        let (view, drawn, cx) = switch(cx, false);
        flip(&view, true, cx);
        assert_eq!(drawn.get(), 1.0);
        assert_eq!(next_frame(cx), 0);
    }

    /// The system's Reduce Motion turning on lands a flip that is mid-flight.
    #[gpui::test]
    fn reduced_motion_following_the_system_lands_a_flip_mid_flight(cx: &mut TestAppContext) {
        testing::drive();
        cx.update(init);
        let (view, drawn, cx) = switch(cx, true);
        flip(&view, false, cx);
        cx.executor().advance_clock(Duration::from_millis(75));
        assert!(next_frame(cx) > 0);
        let mid = drawn.get();
        assert!(mid > 0.0 && mid < 1.0, "mid-flight {mid}");

        cx.simulate_system_reduce_motion(true);
        cx.run_until_parked();
        next_frame(cx);
        assert_eq!(drawn.get(), 0.0, "landed at once");
        assert_eq!(next_frame(cx), 0);
    }

    struct Entering {
        mounted: bool,
        left: Option<Instant>,
        drawn: std::rc::Rc<std::cell::Cell<f32>>,
    }

    impl Render for Entering {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let drawn = self.drawn.clone();
            let face = move |el: gpui::Div, t: f32| {
                drawn.set(t);
                el
            };
            div().when(self.mounted, |root| match self.left {
                None => root.child(entrance("entering", DIALOG, div().size_4(), face)),
                Some(left) => root.child(Played {
                    origin: Origin::At(left),
                    spec: TOAST,
                    element: div().size_4(),
                    face,
                }),
            })
        }
    }

    fn entering(
        cx: &mut TestAppContext,
        left: Option<Instant>,
    ) -> (
        gpui::Entity<Entering>,
        std::rc::Rc<std::cell::Cell<f32>>,
        &mut gpui::VisualTestContext,
    ) {
        let drawn = std::rc::Rc::new(std::cell::Cell::new(-1.0));
        let seen = drawn.clone();
        let (view, cx) = cx.add_window_view(move |_, _| Entering {
            mounted: true,
            left,
            drawn: seen,
        });
        cx.run_until_parked();
        (view, drawn, cx)
    }

    /// An entrance plays from its element's first mount on the executor's
    /// clock, asking for frames only while it plays; unmounted and mounted
    /// again, it plays again.
    #[gpui::test]
    fn an_entrance_plays_from_its_first_mount_and_then_asks_for_nothing(cx: &mut TestAppContext) {
        testing::drive();
        let (view, drawn, cx) = entering(cx, None);
        assert_eq!(drawn.get(), 0.0, "its first frame is its first");
        cx.executor().advance_clock(Duration::from_millis(70));
        assert!(next_frame(cx) > 0, "it asks for the next frame");
        let mid = drawn.get();
        assert!(mid > 0.0 && mid < 1.0, "mid-flight at 70ms: {mid}");
        cx.executor()
            .advance_clock(Duration::from_millis(theme::MOTION_DIALOG.ms));
        next_frame(cx);
        assert_eq!(drawn.get(), 1.0, "landed");
        assert_eq!(next_frame(cx), 0, "and asks for nothing");

        for mounted in [false, true] {
            view.update(cx, |view, cx| {
                view.mounted = mounted;
                cx.notify();
            });
            cx.run_until_parked();
        }
        assert_eq!(drawn.get(), 0.0, "mounted again, it plays again");
    }

    /// An exit plays from the instant its subject went, not from its mount.
    #[gpui::test]
    fn an_exit_plays_from_the_instant_its_subject_went(cx: &mut TestAppContext) {
        testing::drive();
        let left = cx.executor().now() - Duration::from_millis(50);
        let (_view, drawn, cx) = entering(cx, Some(left));
        let at = drawn.get();
        assert!(at > 0.0 && at < 1.0, "50ms into its 200ms: {at}");
        cx.executor()
            .advance_clock(Duration::from_millis(theme::MOTION_TOAST.ms));
        assert!(next_frame(cx) > 0);
        assert_eq!(drawn.get(), 1.0, "gone");
        assert_eq!(next_frame(cx), 0, "and asks for nothing");
    }

    /// Reduced motion lands an entrance on its first frame.
    #[gpui::test]
    fn reduced_motion_lands_an_entrance(cx: &mut TestAppContext) {
        testing::drive();
        cx.update(|cx| cx.set_reduce_motion(true));
        let (_view, drawn, cx) = entering(cx, None);
        assert_eq!(drawn.get(), 1.0);
        assert_eq!(next_frame(cx), 0);
    }

    /// A view that draws its frames through another notifies that one for
    /// its animation's next frame, not itself.
    #[gpui::test]
    fn an_animation_draws_its_frames_through_the_view_named(cx: &mut TestAppContext) {
        testing::drive();
        let (view, drawn, cx) = entering(cx, None);
        let through = cx.update(|_, cx| cx.new(|_| ()));
        let notified = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = notified.clone();
        cx.update(|_, cx| {
            cx.observe(&through, move |_, _| seen.set(seen.get() + 1))
                .detach()
        });
        draw_frames_through(view.entity_id(), Some(through.entity_id()));
        // The frame its first draw asked for redraws it, and that draw asks
        // through the view named.
        next_frame(cx);
        notified.set(0);
        let before = drawn.get();
        cx.executor().advance_clock(Duration::from_millis(30));
        assert!(next_frame(cx) > 0);
        assert_eq!(notified.get(), 1, "the frame went to the view named");
        assert_eq!(drawn.get(), before, "and did not redraw the drawing view");
        draw_frames_through(view.entity_id(), None);
        assert_eq!(frames_through(view.entity_id()), view.entity_id());
    }

    struct Rolling {
        face: SharedString,
        built: std::rc::Rc<std::cell::RefCell<Vec<SharedString>>>,
    }

    impl Render for Rolling {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let built = self.built.clone();
            built.borrow_mut().clear();
            div().child(morph("roll", self.face.clone(), move |face| {
                built.borrow_mut().push(face.clone());
                div().child(face).into_any_element()
            }))
        }
    }

    fn rolling(
        cx: &mut TestAppContext,
    ) -> (
        gpui::Entity<Rolling>,
        std::rc::Rc<std::cell::RefCell<Vec<SharedString>>>,
        &mut gpui::VisualTestContext,
    ) {
        let built = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let seen = built.clone();
        let (view, cx) = cx.add_window_view(move |_, _| Rolling {
            face: "Reading".into(),
            built: seen,
        });
        cx.run_until_parked();
        (view, built, cx)
    }

    fn reword(view: &gpui::Entity<Rolling>, face: &str, cx: &mut gpui::VisualTestContext) {
        let face = SharedString::from(face.to_owned());
        view.update(cx, |view, cx| {
            view.face = face;
            cx.notify();
        });
        cx.run_until_parked();
    }

    /// A label lands in place on its first draw; new words roll in over the
    /// old for `MORPH`, asking for frames only while they do.
    #[gpui::test]
    fn a_label_rolls_its_new_words_in_over_the_old(cx: &mut TestAppContext) {
        testing::drive();
        let (view, built, cx) = rolling(cx);
        assert_eq!(*built.borrow(), ["Reading"], "first draw: one face");
        assert_eq!(next_frame(cx), 0, "and no frame");
        reword(&view, "Writing", cx);
        assert_eq!(*built.borrow(), ["Writing", "Reading"], "both faces");
        cx.executor().advance_clock(Duration::from_millis(90));
        assert!(next_frame(cx) > 0, "mid-roll asks for frames");
        cx.executor()
            .advance_clock(Duration::from_millis(theme::MOTION_MORPH.ms));
        next_frame(cx);
        assert_eq!(*built.borrow(), ["Writing"], "the old face is gone");
        assert_eq!(next_frame(cx), 0, "at rest: no frame");
    }

    /// Reduced motion swaps the words at once.
    #[gpui::test]
    fn reduced_motion_swaps_a_label_at_once(cx: &mut TestAppContext) {
        testing::drive();
        cx.update(|cx| cx.set_reduce_motion(true));
        let (view, built, cx) = rolling(cx);
        reword(&view, "Writing", cx);
        assert_eq!(*built.borrow(), ["Writing"]);
        assert_eq!(next_frame(cx), 0);
    }

    struct Folding {
        shown: f32,
        height: std::rc::Rc<std::cell::Cell<f32>>,
    }

    impl Render for Folding {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let height = self.height.clone();
            div()
                .flex()
                .flex_col()
                .on_children_prepainted(move |bounds, _, _| {
                    height.set(f32::from(bounds[0].size.height));
                })
                .child(fold_body("fold", self.shown, div().w(px(10.)).h(px(40.))))
        }
    }

    /// A fold's body is clipped to its share of what it measures: whole at
    /// rest, half at half, nothing shut. It asks for no frame of its own
    /// (its owner holds the clock).
    #[gpui::test]
    fn a_fold_clips_its_body_to_how_far_open_it_is(cx: &mut TestAppContext) {
        testing::drive();
        let height = std::rc::Rc::new(std::cell::Cell::new(-1.0));
        let seen = height.clone();
        let (view, cx) = cx.add_window_view(move |_, _| Folding {
            shown: 1.0,
            height: seen,
        });
        cx.run_until_parked();
        assert_eq!(height.get(), 40.0, "open at rest");
        for (shown, want) in [(0.5, 20.0), (0.0, 0.0), (1.0, 40.0)] {
            view.update(cx, |view, cx| {
                view.shown = shown;
                cx.notify();
            });
            cx.run_until_parked();
            assert_eq!(height.get(), want, "at {shown}");
            assert_eq!(next_frame(cx), 0, "no frame of its own");
        }
    }

    /// A press squishes over `PRESS` and springs back over `PRESS`;
    /// a release of a button never pressed does nothing, and reduced motion
    /// never squishes.
    #[gpui::test]
    fn a_press_squishes_and_springs_back(cx: &mut TestAppContext) {
        testing::drive();
        let (_view, _drawn, cx) = switch(cx, true);
        let key = SharedString::from("press-test");
        let read = |cx: &mut gpui::VisualTestContext| {
            let now = cx.executor().now();
            HOVER_FADES.with(|fades| fades.borrow_mut().value_at(&press_key(&key), now))
        };
        cx.update(|window, cx| press(&key, true, window, cx));
        assert_eq!(read(cx), 0.0, "it starts at rest");
        cx.executor()
            .advance_clock(Duration::from_millis(theme::MOTION_PRESS.ms));
        assert_eq!(read(cx), 1.0, "squished");
        cx.update(|window, cx| press(&key, false, window, cx));
        cx.executor().advance_clock(Duration::from_millis(100));
        let back = read(cx);
        assert!(back < 1.0, "springing back: {back}");
        cx.executor()
            .advance_clock(Duration::from_millis(theme::MOTION_PRESS.ms));
        assert_eq!(read(cx), 0.0, "at rest");
        cx.update(|window, cx| press(&key, false, window, cx));
        assert_eq!(read(cx), 0.0, "a stray release turns nothing");

        cx.update(|_, cx| cx.set_reduce_motion(true));
        cx.update(|window, cx| press(&key, true, window, cx));
        assert_eq!(read(cx), 0.0, "reduced motion: no squish");
    }

    /// A pressed control springs back on its release though its click
    /// stops the release there, as most of Ferrite's clicks do.
    #[gpui::test]
    fn a_press_springs_back_when_its_click_stops_the_release(cx: &mut TestAppContext) {
        struct Pressed;
        impl Render for Pressed {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                let control = div()
                    .id("control")
                    .size(gpui::px(40.))
                    .on_click(|_, _, cx| cx.stop_propagation());
                pressable(control, "pressed".into(), theme::MOTION_CONTROL_PRESS)
            }
        }
        testing::drive();
        let (_view, cx) = cx.add_window_view(|_, _| Pressed);
        cx.run_until_parked();
        cx.simulate_click(gpui::point(gpui::px(20.), gpui::px(20.)), gpui::Modifiers::none());
        cx.executor()
            .advance_clock(Duration::from_millis(2 * theme::MOTION_PRESS.ms));
        let now = cx.executor().now();
        let t = HOVER_FADES.with(|fades| fades.borrow_mut().value_at(&press_key("pressed"), now));
        assert_eq!(t, 0.0, "back at rest");
    }

    /// Reduced motion holds a loop at its start and leases nothing.
    #[gpui::test]
    fn reduced_motion_holds_a_loop_at_its_start(cx: &mut TestAppContext) {
        testing::drive();
        cx.update(|cx| cx.set_reduce_motion(true));
        let (view, cx) = cx.add_window_view(|_, _| Loop {
            painting: true,
            renders: 0,
            phase: 0.5,
        });
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |view, _| view.phase), 0.0);
        assert!(cx.update(|_, cx| pulse_parked(cx)), "nothing is scheduled");
    }

    fn adapter(device_name: &str, is_software_emulated: bool) -> Option<GpuSpecs> {
        Some(GpuSpecs {
            is_software_emulated,
            device_name: device_name.into(),
            driver_name: String::new(),
            driver_info: String::new(),
        })
    }

    /// A window drawn on the CPU holds its loops still though the system
    /// asks for motion, and keeps them still when the system setting moves.
    #[gpui::test]
    fn a_software_renderer_holds_a_loop_at_its_start(cx: &mut TestAppContext) {
        testing::drive();
        cx.update(init);
        cx.update(|cx| adopt_renderer(adapter("llvmpipe (LLVM 19.1.1, 256 bits)", true), cx));
        assert!(cx.update(|cx| reduced_motion(cx)), "a software-emulated adapter");
        cx.update(|cx| adopt_renderer(adapter("Microsoft Basic Render Driver", false), cx));
        cx.simulate_system_reduce_motion(true);
        cx.simulate_system_reduce_motion(false);
        cx.run_until_parked();
        let (view, cx) = cx.add_window_view(|_, _| Loop {
            painting: true,
            renders: 0,
            phase: 0.5,
        });
        cx.run_until_parked();
        assert_eq!(view.read_with(cx, |view, _| view.phase), 0.0);
        assert!(cx.update(|_, cx| pulse_parked(cx)), "nothing is scheduled");
    }

    /// A GPU, or no adapter reported (macOS, headless), leaves motion to the
    /// system setting.
    #[gpui::test]
    fn a_gpu_leaves_motion_to_the_system(cx: &mut TestAppContext) {
        testing::drive();
        cx.update(init);
        for specs in [adapter("NVIDIA GeForce RTX 4070", false), None] {
            cx.update(|cx| adopt_renderer(specs, cx));
            assert!(!cx.update(|cx| reduced_motion(cx)));
        }
        cx.simulate_system_reduce_motion(true);
        cx.run_until_parked();
        assert!(cx.update(|cx| reduced_motion(cx)), "the system still decides");
    }
}
