//! The window's content: the Cockpit, cached, with the loops it shows
//! drawn by an overlay of their own above it (`ferrite_ui::loops_overlay`)
//! and the art behind New thread and the empty board by a layer of its own
//! under it (`ferrite_ui::art`).
//! In the app it opens on the launch screen (`ferrite_ui::launch`), the
//! Cockpit loading behind it, and the Cockpit arrives when it goes.

use std::time::Instant;

use gpui::{div, prelude::*, rgb, AnyView, Context, Entity, StyleRefinement, Window};

use crate::cockpit::CockpitView;
use ferrite_ui::art::ArtLayer;
use ferrite_ui::launch::{Launch, LaunchEvent};
use ferrite_ui::loops_overlay::{self, LoopsOverlay};
use ferrite_ui::motion;

/// Whether the overlay runs: on unless `FERRITE_LOOPS_OVERLAY=0`.
fn enabled() -> bool {
    #[cfg(test)]
    if let Some(forced) = testing::FORCED.with(std::cell::Cell::get) {
        return forced;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("FERRITE_LOOPS_OVERLAY").map_or(true, |value| value.trim() != "0")
    })
}

/// The kit Root's view: the Cockpit, cached, and the loops over it. It
/// also brings the window forward for a clicked system notification (ADR
/// 0017).
pub struct CockpitWindow {
    cockpit: Entity<CockpitView>,
    overlay: Option<Entity<LoopsOverlay>>,
    art: Entity<ArtLayer>,
    /// The launch screen, drawn alone until the app arrives.
    launch: Option<Entity<Launch>>,
    /// When Enter was pressed, while the Cockpit arrives
    /// (`motion::ARRIVE`).
    arriving: Option<Instant>,
}

impl CockpitWindow {
    /// The Cockpit at once, with no launch screen: the headless window, the
    /// visual reference, tests.
    pub fn new(cockpit: Entity<CockpitView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_overlay(cockpit, enabled(), window, cx)
    }

    /// The app's window: the launch screen first, on every start.
    pub fn launching(
        cockpit: Entity<CockpitView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let launch = cx.new(|cx| Launch::new(window, cx));
        cx.subscribe(&launch, |this, _, event, cx| {
            let LaunchEvent::Arrive { entered } = event;
            this.launch = None;
            this.arriving = Some(*entered);
            cx.notify();
        })
        .detach();
        Self {
            launch: Some(launch),
            ..Self::new(cockpit, window, cx)
        }
    }

    /// With the overlay, or without it (the Cockpit uncached, every loop
    /// drawn in it): what `FERRITE_LOOPS_OVERLAY` picks, and what a parity
    /// capture sets side by side.
    pub fn with_overlay(
        cockpit: Entity<CockpitView>,
        overlay: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        // Over a cached Cockpit, its nav and Panes are cached parts too.
        cockpit.update(cx, |view, cx| view.set_parts(overlay, cx));
        let handle = window.window_handle();
        let clicked = cx.entity().downgrade();
        crate::system_notifications::on_click(
            move |tag, cx| {
                // alerter leaves bringing the app forward to its caller.
                cx.activate(true);
                let _ = handle.update(cx, |_, window, _| window.activate_window());
                let _ = clicked.update(cx, |this, cx| {
                    this.cockpit
                        .update(cx, |view, cx| view.open_system_notification(tag, cx))
                });
            },
            cx,
        );
        let overlay = overlay.then(|| loops_overlay::overlay(window, cx));
        let art = cx.new(|cx| ArtLayer::new(window, cx));
        Self {
            cockpit,
            overlay,
            art,
            launch: None,
            arriving: None,
        }
    }

    /// The window's view: one for its whole run, holding every machine.
    pub fn cockpit(&self) -> &Entity<CockpitView> {
        &self.cockpit
    }
}

impl Render for CockpitWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(launch) = &self.launch {
            return launch.clone().into_any_element();
        }
        let arrived = self
            .arriving
            .map(|entered| motion::played_since(entered, motion::ARRIVE, window, cx));
        if arrived == Some(1.0) {
            self.arriving = None;
        }
        // Rebuilt only when it, a view in it, or anything it read was
        // notified; the overlay's own redraws replay it.
        let cockpit = match &self.overlay {
            Some(_) => AnyView::from(self.cockpit.clone())
                .cached(StyleRefinement::default().size_full())
                .tracking_reads()
                .into_any_element(),
            None => self.cockpit.clone().into_any_element(),
        };
        // The window's ground, the art, the Cockpit and its loops. Arriving,
        // the whole window grows in; the Cockpit fades, and so what the art
        // and the overlay draw for it.
        div()
            .relative()
            .size_full()
            .bg(rgb(ferrite_ui::theme::GROUND))
            .child(self.art.clone())
            .when_some(arrived, |shell, t| {
                shell.scale(motion::lerp(ferrite_ui::theme::LAUNCH.arrive_from, 1.0, t))
            })
            .child(
                div()
                    .size_full()
                    .when_some(arrived, |cockpit, t| cockpit.opacity(t))
                    .child(cockpit),
            )
            .children(self.overlay.clone())
            .into_any_element()
    }
}

#[cfg(test)]
pub mod testing {
    use std::cell::Cell;

    thread_local! {
        pub(super) static FORCED: Cell<Option<bool>> = const { Cell::new(None) };
    }

    /// This test's windows (its thread's) draw every loop in the Cockpit,
    /// uncached: the behaviour before the overlay.
    pub fn disable() {
        FORCED.with(|forced| forced.set(Some(false)));
    }

    /// The Cockpit under a kit Root's view (a test window's root).
    pub fn cockpit(
        view: &gpui::AnyView,
        cx: &gpui::App,
    ) -> gpui::Entity<crate::cockpit::CockpitView> {
        view.clone()
            .downcast::<super::CockpitWindow>()
            .expect("the window's content")
            .read(cx)
            .cockpit()
            .clone()
    }
}
