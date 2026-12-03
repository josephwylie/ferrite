//! The Thread details card: its own state, one per Pane, and its draw in
//! the Pane's cell (`card`), from the sections the window reads for it
//! (`content::Content`).

pub mod content;
pub mod lineage;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use ferrite_core::ThreadKey;
use ferrite_ui::motion::{self, Exits, MotionSpec};
use ferrite_ui::theme::*;
use gpui::prelude::*;
use gpui::{div, px, AnyElement, Bounds, Context, Entity, FocusHandle, MouseButton, MouseDownEvent, Pixels, ScrollHandle};

use crate::cell::{DetailsRead, PaneAsk, PaneAsks};
use crate::pane::PaneView;

/// How the card shows this frame.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Showing {
    Hidden,
    Open,
    /// Went at the instant: still drawn, answering no pointer, until its
    /// exit has run.
    Leaving(Instant),
}

pub struct DetailsCard {
    open: Cell<bool>,
    exit: RefCell<Exits<()>>,
    /// The card's keys (Escape closes it) while the keyboard is in it.
    pub focus: FocusHandle,
    pub scroll: ScrollHandle,
    /// Where the card was last drawn, `None` while it is not: the cards
    /// that hang from the Pane's head hang under it, and a toast stands
    /// clear of it.
    pub drawn: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Where the opening control was last laid out: a press on it is the
    /// toggle's, not a press outside the card.
    opener: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// How many `Show more` presses the open card's `Previous agents`
    /// has had: back to none when the card opens or its Subject changes.
    previous_pages: Cell<usize>,
}

impl DetailsCard {
    pub fn new<T: 'static>(cx: &mut Context<T>) -> Self {
        Self {
            open: Cell::new(false),
            exit: RefCell::default(),
            focus: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            drawn: Rc::default(),
            opener: Rc::default(),
            previous_pages: Cell::new(0),
        }
    }

    pub fn is_open(&self) -> bool {
        self.open.get()
    }

    /// Opening a shut card starts its `Previous agents` on the first page.
    pub fn set_open(&self, open: bool) {
        if open && !self.open.get() {
            self.reset_pages();
        }
        self.open.set(open);
    }

    pub fn previous_pages(&self) -> usize {
        self.previous_pages.get()
    }

    /// A `Show more` press on `Previous agents`.
    pub fn show_more(&self) {
        self.previous_pages.set(self.previous_pages.get() + 1);
    }

    pub fn reset_pages(&self) {
        self.previous_pages.set(0);
    }

    /// How the card shows this frame, `exit` after it was closed. Reduced
    /// motion leaves nothing to stand out.
    fn showing(&self, exit: MotionSpec, now: Instant, reduced: bool) -> Showing {
        let open = self.open.get();
        let leaving =
            self.exit
                .borrow_mut()
                .stage(open.then_some(&()), |_, _| true, exit, now, reduced);
        match (open, leaving) {
            (true, _) => Showing::Open,
            (false, Some(((), left))) => Showing::Leaving(left),
            (false, None) => Showing::Hidden,
        }
    }

    pub fn opener(&self) -> Rc<Cell<Option<Bounds<Pixels>>>> {
        self.opener.clone()
    }

    pub fn on_opener(&self, at: gpui::Point<Pixels>) -> bool {
        self.opener.get().is_some_and(|bounds| bounds.contains(&at))
    }
}

/// The corner the card hangs from, which it grows and shrinks about.
const DETAILS_ORIGIN: motion::ScaleFrom = (1.0, 0.0);

/// The thread's details card, the prototype's `.dcard`: laid over the
/// body's top right while open, `DETAILS_W` wide `S4` in from the edge, hung
/// from the head's foot (below the find bar while it is open) and never
/// past `S5` above the body's foot, its sections scrolling in it past that;
/// `choosing` while its menu is up.
pub(crate) fn card(
    thread: ThreadKey,
    pane: &Entity<PaneView>,
    choosing: bool,
    details: &DetailsRead,
    asks: &PaneAsks,
    cx: &mut gpui::App,
) -> Option<AnyElement> {
    let find_open = pane
        .read(cx).transcript()
        .is_some_and(|transcript| transcript.read(cx).find_open());
    let showing = pane.read(cx).details.showing(
        motion::DIALOG,
        cx.background_executor().now(),
        motion::reduced_motion(cx),
    );
    if showing == Showing::Hidden {
        pane.read(cx).details.drawn.set(None);
        return None;
    }
    let top = if find_open { crate::find::BAR_FOOT + S3 } else { 0. };
    let content = {
        let view = pane.read(cx);
        details(thread, &view.selected, view.details.previous_pages(), cx)?
    };
    let scroll = pane.read(cx).details.scroll.clone();
    let body = div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .child(
            div()
                .id(("details-body", thread.thread().get() as usize))
                .debug_selector(|| "details-body".into())
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .text_size(px(T_MD))
                .font_weight(W_LABEL)
                .child(content.render(asks, cx)),
        )
        .child(ferrite_ui::components::scrollbar_layer().child(
            ferrite_ui::components::scrollbar_bar("details-scrollbar", &scroll),
        ));
    let card = ferrite_ui::menu::float()
        .id(("details-card", thread.thread().get() as usize))
        .debug_selector(|| "details-card".into())
        .key_context("ThreadDetails")
        .track_focus(&pane.read(cx).details.focus)
        .flex()
        .flex_col()
        .w(px(DETAILS_W))
        // The menu's glass (`components::Glass::Menu`).
        .bg(FLOAT_MENU)
        .max_w_full()
        .max_h_full()
        .min_w_0()
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_: &MouseDownEvent, _, cx: &mut gpui::App| {
            cx.stop_propagation()
        })
        .on_mouse_down(
            MouseButton::Right,
            asks.on(|event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                Some(PaneAsk::DetailsMenu { at: event.position })
            }),
        )
        .on_mouse_down_out({
            // A press on the card's opener toggles it, and one in its menu
            // chooses what it shows: neither shuts it from here. Both are
            // read as the press lands, before its own listeners act.
            let opener = pane.downgrade();
            asks.on(move |event: &MouseDownEvent, _, cx| {
                let on_toggle = opener
                    .upgrade()
                    .is_some_and(|pane| pane.read(cx).details.on_opener(event.position));
                (!on_toggle && !choosing).then_some(PaneAsk::CloseDetails)
            })
        })
        .child(body);
    let drawn = pane.read(cx).details.drawn.clone();
    let card = ferrite_ui::components::on_bounds(card, move |bounds, _, _| drawn.set(Some(bounds)));
    let card = match showing {
        Showing::Leaving(left) => {
            motion::float_out(left, motion::DIALOG, card, DETAILS_ORIGIN).into_any_element()
        }
        _ => motion::dialog_in_casting(
            ("details-card-in", thread.thread().get() as usize),
            card,
            ferrite_ui::components::lift,
            DETAILS_ORIGIN,
        )
        .into_any_element(),
    };
    // The room the card may take: it stands at its top right and grows to
    // its foot at most.
    Some(
        div()
            .absolute()
            .top(px(top))
            .bottom(px(S5))
            .left(px(S4))
            .right(px(S4))
            .flex()
            .justify_end()
            .items_start()
            .child(card)
            .into_any_element(),
    )
}
