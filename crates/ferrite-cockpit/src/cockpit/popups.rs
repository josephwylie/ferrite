//! The one place a popup is up (ADR 0043). `Popups` holds the popup that
//! is up, or the one fading out after a close. `show_popup` is every open
//! and replaces whatever was up, at once; `close_popup` is every close.
//! While a popup is up it says where the keyboard is (`Keys`), Escape
//! closes it, and so does a press outside it.

use super::context_menu::ContextMenu;
use super::mode_menu::ModeMenu;
use super::model_picker::{ModelPicker, Target};
use super::*;
use ferrite_ui::motion::{self, FloatMotion, Opens};
use ferrite_ui::provider::Origin;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;
pub(super) use usage_card::UsageCard;

mod usage_card;

/// A popup the slot can hold. The set is closed: one variant per kind.
pub(super) enum Popup {
    /// Also the Factory's picks, the nav's menus and Snooze.
    ContextMenu(ContextMenu),
    /// The permission mode menu.
    Mode(ModeMenu),
    Checks(ThreadKey),
    Session { thread: ThreadKey, generation: u64 },
    /// The model picker, with the mode menu its footer opens inside it.
    ModelPicker(ModelPicker),
    /// A draft's Project or Workspace menu.
    Band(Popover<Band>),
    /// The Composer's `+` menu on one Pane, the keyboard on `focus`. The
    /// kit draws it beside its `+` and reads its own keys.
    Attach { pane: PaneIdentity, focus: FocusHandle },
    /// The plan-usage card over a Composer's ring.
    Usage(UsageCard),
}

/// Where the keyboard is while a popup is up.
pub(super) enum Keys {
    /// The root holds it, so no field under the popup hears a key and the
    /// Cockpit's own keys stand down.
    Root,
    /// A field of the popup's own holds it, and the Cockpit's own keys
    /// stand down.
    Field(FocusHandle),
    /// The popup's Pane's Composer keeps it, and the Cockpit's keys: a
    /// band menu rides the Composer's menu keys and the band's tab walk.
    Composer(PaneIdentity),
}

impl Popup {
    fn keys(&self, cx: &gpui::App) -> Keys {
        match self {
            Popup::ModelPicker(picker) => {
                Keys::Field(picker.view.read(cx).search.read(cx).focus_handle(cx))
            }
            Popup::Attach { focus, .. } => Keys::Field(focus.clone()),
            Popup::Band(menu) => Keys::Composer(menu.pane),
            _ => Keys::Root,
        }
    }

    fn motion(&self) -> FloatMotion {
        match self {
            Popup::ContextMenu(_) => motion::MENU,
            _ => motion::POPOVER,
        }
    }

    /// Whether a press at `at`, outside the popup's surface, is still its
    /// own: on the control that toggles it, which must shut it rather than
    /// see it closed and open it again, or on a surface drawn beside it (a
    /// context menu's submenu).
    fn owns(&self, at: Point<Pixels>, triggers: &Triggers) -> bool {
        let hit = |key: &str| triggers.hit(key, at);
        match self {
            Popup::Mode(menu) => hit(&ferrite_pane::cell::mode_chip_trigger(menu.pane())),
            Popup::ModelPicker(picker) => match &picker.target {
                Target::Pane(pane) => hit(&ferrite_pane::cell::model_chip_trigger(*pane)),
                Target::Coordinator { chip, .. } => chip.bounds().is_some_and(|chip| chip.contains(&at)),
            },
            Popup::Band(menu) => hit(&band_trigger(menu.kind.chip)),
            Popup::Usage(card) => hit(&ferrite_pane::cell::usage_ring_trigger(card.pane)),
            Popup::ContextMenu(menu) => {
                menu.sub.is_some() && hit(context_menu::SUBMENU)
                    || menu.from_door && hit(&menu_button::Door::key(menu.target))
            }
            Popup::Checks(_) | Popup::Session { .. } | Popup::Attach { .. } => false,
        }
    }
}

enum Shown {
    Up(Popup),
    /// Closed to nothing at this instant, drawn while its exit runs.
    Leaving(Popup, Instant),
}

/// Where the keyboard goes back to as what took it closes.
#[derive(Clone, PartialEq)]
pub(super) enum Back {
    /// The nav list held the keys, its cursor here.
    Nav(Option<ferrite_nav::NavCursor>),
    Focus(FocusHandle),
}

#[derive(Default)]
pub(super) struct Popups {
    shown: Option<Shown>,
    /// What held focus before the popups took it, and where they last put
    /// it: the keyboard goes back only while it is still there.
    back: Option<(Back, FocusHandle)>,
    triggers: Triggers,
    /// Frames each open card has waited for its trigger's or Pane's
    /// geometry, by trigger key (`card_corner`); none once it has some.
    card_waits: RefCell<HashMap<String, u8>>,
}

/// Where each control a popup hangs from stood as last laid out, by key,
/// recorded in prepaint. Every control's is kept, not only the open
/// popup's: a popup hangs from its control on its first frame, and a frame
/// that replays a cached view lays none of its controls out again.
#[derive(Clone, Default)]
pub(super) struct Triggers(Rc<RefCell<HashMap<SharedString, gpui::Bounds<Pixels>>>>);

/// One record is the same as itself: what it holds is laid out afresh
/// each frame.
impl PartialEq for Triggers {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Triggers {
    /// Records the laid-out bounds of a control a popup hangs from, under
    /// `key`.
    pub(super) fn record(
        &self,
        key: SharedString,
    ) -> impl FnOnce(gpui::Bounds<Pixels>, &mut Window, &mut gpui::App) + 'static {
        let sink = self.0.clone();
        move |bounds, _, _| {
            sink.borrow_mut().insert(key, bounds);
        }
    }

    fn get(&self, key: &str) -> Option<gpui::Bounds<Pixels>> {
        self.0.borrow().get(key).copied()
    }

    fn hit(&self, key: &str, at: Point<Pixels>) -> bool {
        self.get(key).is_some_and(|bounds| bounds.contains(&at))
    }
}

impl Popups {
    fn up(&self) -> Option<&Popup> {
        match &self.shown {
            Some(Shown::Up(popup)) => Some(popup),
            _ => None,
        }
    }

    fn up_mut(&mut self) -> Option<&mut Popup> {
        match &mut self.shown {
            Some(Shown::Up(popup)) => Some(popup),
            _ => None,
        }
    }

    pub(super) fn triggers(&self) -> Triggers {
        self.triggers.clone()
    }

    /// The card under `key` has its geometry: it waits no more.
    fn card_placed(&self, key: &str) {
        self.card_waits.borrow_mut().remove(key);
    }

    /// The card under `key` has no geometry this frame. Whether it waits
    /// another frame for it, `CARD_GEOMETRY_FRAMES` at most, rather than
    /// hang from the board's corner.
    fn card_waits(&self, key: String) -> bool {
        let mut waits = self.card_waits.borrow_mut();
        let waited = waits.entry(key).or_default();
        if *waited < CARD_GEOMETRY_FRAMES {
            *waited += 1;
            return true;
        }
        false
    }

    /// Drop the popup leaving once its exit has run at `now`.
    fn settle(&mut self, now: Instant) {
        if let Some(Shown::Leaving(popup, left)) = &self.shown {
            if now.saturating_duration_since(*left) >= popup.motion().out.duration() {
                self.shown = None;
            }
        }
    }

    /// What to draw: the popup up, or the one leaving with when it left.
    fn drawn(&self) -> Option<(&Popup, Option<Instant>)> {
        match &self.shown {
            Some(Shown::Up(popup)) => Some((popup, None)),
            Some(Shown::Leaving(popup, left)) => Some((popup, Some(*left))),
            None => None,
        }
    }
}

/// How a popup's face is drawn this frame: its kind's motion, and when it
/// left if it is leaving.
#[derive(Clone, Copy)]
pub(super) struct Face {
    motion: FloatMotion,
    left: Option<Instant>,
}

impl CockpitView {
    /// A popup is up.
    pub(super) fn popup_up(&self) -> bool {
        self.popup().is_some()
    }

    pub(super) fn popup(&self) -> Option<&Popup> {
        self.popups.up()
    }

    pub(super) fn context_menu(&self) -> Option<&ContextMenu> {
        match self.popups.up() {
            Some(Popup::ContextMenu(menu)) => Some(menu),
            _ => None,
        }
    }

    pub(super) fn context_menu_mut(&mut self) -> Option<&mut ContextMenu> {
        match self.popups.up_mut() {
            Some(Popup::ContextMenu(menu)) => Some(menu),
            _ => None,
        }
    }

    pub(super) fn mode_menu(&self) -> Option<&ModeMenu> {
        match self.popups.up() {
            Some(Popup::Mode(menu)) => Some(menu),
            _ => None,
        }
    }

    /// Where the `+` menu open on `pane` holds the keyboard.
    pub(super) fn attach_menu_focus(&self, pane: PaneIdentity) -> Option<FocusHandle> {
        match self.popups.up() {
            Some(Popup::Attach { pane: on, focus }) if *on == pane => Some(focus.clone()),
            _ => None,
        }
    }

    /// Put `popup` up in place of whatever was, with no exit for that one.
    /// A rename in progress ends and the Composer's `/`/`@` menu closes.
    pub(super) fn show_popup(&mut self, popup: Popup, cx: &mut Context<Self>) {
        self.close_composer_menu(cx);
        if self.rename.is_open() {
            self.finish_rename(false, cx);
        }
        self.popups.shown = Some(Shown::Up(popup));
        cx.notify();
    }

    /// Close the popup up, if one is; whether one was. Every close comes
    /// here. It fades out unless motion is reduced.
    pub(super) fn close_popup(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(Shown::Up(popup)) = self
            .popups
            .shown
            .take_if(|shown| matches!(shown, Shown::Up(_)))
        else {
            return false;
        };
        if !motion::reduced_motion(cx) {
            self.popups.shown = Some(Shown::Leaving(popup, cx.background_executor().now()));
        }
        cx.notify();
        true
    }

    /// Close every menu the board's Panes hold open themselves: a
    /// transcript row's, a Decision's allow menu, a reply's comment and the
    /// Composer's `/`/`@` menu. They draw over the toasts, so over a sheet
    /// too (`ferrite_ui::layer`): what comes up over the board (a sheet,
    /// the palette, the shortcuts) closes them, and none outlives the board
    /// it was opened on.
    pub(super) fn close_board_menus(&mut self, cx: &mut Context<Self>) {
        self.close_composer_menu(cx);
        self.decisions.update(cx, |decisions, cx| decisions.close_menus(cx));
        for pane in &self.panes {
            if let Some(transcript) = pane.read(cx).transcript() {
                transcript.update(cx, |transcript, cx| transcript.close_menus(cx));
            }
            pane.composer(cx).update(cx, |composer, cx| composer.close_comment(cx));
        }
    }

    /// A popup takes the keyboard whole: the root holds focus while it is
    /// up, or the popup's own field does, so no field under it (a
    /// Decision's, the Composer's) answers its keys. The focus it took
    /// comes back as it closes, unless what it did moved focus elsewhere.
    /// Tended once a frame.
    pub(super) fn tend_popup_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wants = self.popup().map(|popup| match popup.keys(cx) {
            Keys::Root => Some(self.focus.clone()),
            Keys::Field(focus) => Some(focus),
            Keys::Composer(pane) => self
                .index_of(pane)
                .map(|index| self.panes[index].read(cx).composer.focus_handle(cx)),
        });
        if let Some(wants) = wants.flatten() {
            let back = match self.popups.back.take() {
                Some((back, _)) => back,
                None => self.keyboard(window, cx),
            };
            // A press that opened another popup over this one may have
            // focused a field under it.
            if !wants.is_focused(window) {
                window.focus(&wants, cx);
            }
            self.popups.back = Some((back, wants));
        } else if let Some((back, given)) = self.popups.back.take() {
            if given.is_focused(window) || self.focus.is_focused(window) {
                self.give_back(back, window, cx);
            }
        }
    }

    /// Where the keyboard is, to give it back there.
    pub(super) fn keyboard(&self, window: &Window, cx: &gpui::App) -> Back {
        let nav = self.nav_view.read(cx);
        if nav.holds_keys(window) {
            Back::Nav(nav.cursor.clone())
        } else {
            Back::Focus(window.focused(cx).unwrap_or_else(|| self.focus.clone()))
        }
    }

    pub(super) fn give_back(&mut self, back: Back, window: &mut Window, cx: &mut Context<Self>) {
        match back {
            // Folded since, by a command: the focus rule has it.
            Back::Nav(_) if self.columns.nav_folded() => {}
            Back::Nav(cursor) => self.focus_nav_on(cursor, window, cx),
            Back::Focus(handle) => window.focus(&handle, cx),
        }
    }

    /// Whether the popup up takes the Cockpit's own keys: the root's key
    /// context then carries `Popup`, and they stand down.
    pub(super) fn popup_takes_keys(&self, cx: &gpui::App) -> bool {
        self.popup()
            .is_some_and(|popup| !matches!(popup.keys(cx), Keys::Composer(_)))
    }

    /// The model picker up.
    pub(super) fn model_picker(&self) -> Option<&ModelPicker> {
        match self.popups.up() {
            Some(Popup::ModelPicker(picker)) => Some(picker),
            _ => None,
        }
    }

    pub(super) fn band_menu(&self) -> Option<&Popover<Band>> {
        match self.popups.up() {
            Some(Popup::Band(menu)) => Some(menu),
            _ => None,
        }
    }

    pub(super) fn band_menu_mut(&mut self) -> Option<&mut Popover<Band>> {
        match self.popups.up_mut() {
            Some(Popup::Band(menu)) => Some(menu),
            _ => None,
        }
    }

    /// Whether `pane` is the focused Pane with no sheet over it: where a
    /// Composer's popup stands.
    fn pane_shown_alone(&self, pane: PaneIdentity, cx: &gpui::App) -> bool {
        self.panes.get(self.focused(cx)).is_some_and(|focused| focused.identity == pane)
            && !self.sheet_up(cx)
    }

    /// Whether a popup over `pane`'s Composer still stands: its Pane is
    /// the one shown and its Thread or draft lives.
    fn composer_popup_stands(&self, pane: PaneIdentity, cx: &gpui::App) -> bool {
        let lives = match pane {
            PaneIdentity::Thread(thread) => self.cockpit.read(cx).thread(thread).is_some(),
            PaneIdentity::Draft(_) => self
                .index_of(pane)
                .is_some_and(|index| self.panes[index].read(cx).draft().is_some()),
        };
        self.pane_shown_alone(pane, cx) && lives
    }

    /// A popup closes once it no longer stands rather than hold the
    /// keyboard with nothing drawn, or come back later: a Thread's or a
    /// Pane's popup with it no longer focused or under a sheet, a
    /// Session's with that Session gone, the checks card with no checks,
    /// a draft's band menu or picker with the draft gone. A page's dialog taking the keyboard closes any.
    pub(super) fn close_popup_with_nothing_to_draw(
        &mut self,
        dialog_took_focus: bool,
        cx: &mut Context<Self>,
    ) {
        let on = |thread: ThreadKey, generation: Option<u64>| {
            self.focused_thread(cx) == Some(thread)
                && !self.sheet_up(cx)
                && self.cockpit.read(cx).thread(thread).is_some_and(|open| {
                    generation.is_none_or(|generation| open.generation() == generation)
                })
        };
        let stands = match self.popups.up() {
            None => return,
            Some(_) if dialog_took_focus => false,
            Some(Popup::ContextMenu(_)) => true,
            Some(Popup::Mode(menu)) => match menu.target {
                super::mode_menu::ModeTarget::Thread { thread, generation } => {
                    on(thread, Some(generation))
                }
                super::mode_menu::ModeTarget::Draft(draft) => {
                    let pane = PaneIdentity::Draft(draft);
                    self.pane_shown_alone(pane, cx)
                        && self
                            .index_of(pane)
                            .is_some_and(|index| self.panes[index].read(cx).draft().is_some())
                }
            },
            Some(Popup::ModelPicker(ModelPicker {
                target: Target::Coordinator { .. },
                ..
            })) => self.coordinator_opening_shown(cx),
            Some(Popup::ModelPicker(picker)) => {
                let Some(pane) = picker.pane() else {
                    return;
                };
                self.composer_popup_stands(pane, cx)
            }
            Some(Popup::Usage(card)) => self.composer_popup_stands(card.pane, cx),
            Some(Popup::Checks(thread)) => {
                on(*thread, None) && self.facts.pr(*thread).is_some_and(|pr| pr.checks.is_some())
            }
            Some(Popup::Session { thread, generation }) => on(*thread, Some(*generation)),
            Some(Popup::Band(menu)) => {
                self.pane_shown_alone(menu.pane, cx)
                    && self.index_of(menu.pane).is_some_and(|index| self.panes[index].read(cx).draft().is_some())
            }
            Some(Popup::Attach { pane, .. }) => self.pane_shown_alone(*pane, cx),
        };
        if !stands {
            self.close_popup(cx);
        }
    }

    /// The popup up or leaving, drawn over everything: over the sheets,
    /// whose pickers open the context menu, and the lightbox, whose
    /// picture does.
    pub(super) fn popup_element(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.popups.settle(cx.background_executor().now());
        let (popup, left) = self.popups.drawn()?;
        let face = Face {
            motion: popup.motion(),
            left,
        };
        let element = match popup {
            Popup::ContextMenu(menu) => self.context_menu_element(menu, face, window, cx),
            Popup::Mode(menu) => self.mode_menu_element(menu, face, window, cx),
            Popup::Checks(thread) => self.context_checks_element(*thread, face, window, cx),
            Popup::Session { thread, generation } => {
                self.session_controls_element(*thread, *generation, face, window, cx)
            }
            Popup::ModelPicker(picker) => self.model_picker_element(picker, face, window, cx),
            Popup::Band(menu) => self.band_menu_element(menu, face, window, cx),
            Popup::Attach { .. } => None,
            Popup::Usage(card) => self.usage_card_element(card, face, window, cx),
        }?;
        Some(
            deferred(element)
                .with_priority(ferrite_ui::float::FLOAT_PRIORITY)
                .into_any_element(),
        )
    }

    /// A popup's surface as drawn: a press on it is its own, a press
    /// outside it closes it while it is up, and it comes in or leaves
    /// with its kind's motion. Capture phase, so no handler under the
    /// press can keep it up.
    pub(super) fn popup_face<E>(
        &self,
        face: Face,
        id: &'static str,
        surface: E,
        opens: Opens,
        cx: &mut Context<Self>,
    ) -> AnyElement
    where
        E: Styled + InteractiveElement + IntoElement + 'static,
    {
        let surface = surface
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _: &MouseDownEvent, _, cx| cx.stop_propagation()),
            )
            .when(face.left.is_none(), |surface| {
                surface.on_mouse_down_out(cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                    view.pressed_outside(event.position, cx);
                }))
            });
        motion::float_at(face.motion, face.left, id, surface, opens)
    }

    /// A press at `at` outside the popup's surface: the popup closes
    /// unless the press is its own.
    fn pressed_outside(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self
            .popups
            .up()
            .is_some_and(|popup| !popup.owns(at, &self.popups.triggers))
        {
            self.close_popup(cx);
        }
    }

    /// Where the control `key` stood as last laid out, for a popup to hang
    /// from; none yet asks for the frame that lays it out.
    pub(super) fn hang_from(&self, key: &str, window: &mut Window) -> Option<gpui::Bounds<Pixels>> {
        let trigger = self.popups.triggers.get(key);
        if trigger.is_none() {
            motion::request_frame(window);
        }
        trigger
    }

    /// Where the control `key` stands as last laid out, if it has been.
    pub(super) fn trigger(&self, key: &str) -> Option<gpui::Bounds<Pixels>> {
        self.popups.triggers.get(key)
    }

    /// Records the laid-out bounds of a control a popup hangs from, under
    /// `key`.
    pub(super) fn record_trigger(
        &self,
        key: SharedString,
    ) -> impl FnOnce(gpui::Bounds<Pixels>, &mut Window, &mut gpui::App) + 'static {
        self.popups.triggers.record(key)
    }
}

/// How many frames a card waits for its geometry (`card_corner`).
/// A Pane laid out for the first time has it by the next frame; a few more
/// cover a layout that settles over two.
const CARD_GEOMETRY_FRAMES: u8 = 3;

/// What a card hangs from (`card_corner`): its Pane's Composer (opening
/// up) or head (opening down).
#[derive(Clone, Copy)]
pub(super) enum CardFrom {
    Composer(PaneIdentity),
    Head(PaneIdentity),
}

impl CockpitView {
    /// Where a card hangs (`FloatPlace::card_corner`). Until its trigger
    /// or Pane has been laid out once, it waits a frame rather than guess —
    /// `CARD_GEOMETRY_FRAMES` of them at most, then hangs from the board's
    /// corner: a Pane with nothing to give (one whose facts have not landed,
    /// one gone from the roster draws nothing) would have the card ask for
    /// every frame for as long as it stayed open.
    pub(super) fn card_corner(
        &self,
        key: String,
        from: CardFrom,
        window: &mut Window,
        cx: &gpui::App,
    ) -> Option<Point<Pixels>> {
        let up = !matches!(from, CardFrom::Head(_));
        let (CardFrom::Composer(identity) | CardFrom::Head(identity)) = from;
        let corner = self.pane_card_corner(identity, up, cx);
        if corner.is_some() {
            self.popups.card_placed(&key);
            return corner;
        }
        if self.popups.card_waits(key) {
            window.request_animation_frame();
            return None;
        }
        Some(self.board_card_corner(up, window, cx))
    }

    /// A Pane's own card: off its Composer's right edge opening up, its
    /// head's opening down, inside the Pane. A head card hangs under the
    /// Thread details card while that is drawn, since it sits in the same
    /// corner.
    pub(super) fn pane_card_corner(&self, identity: PaneIdentity, up: bool, cx: &gpui::App) -> Option<Point<Pixels>> {
        let pane = &self.panes[self.index_of(identity)?];
        if let Some(details) = pane.read(cx).details.drawn.get().filter(|_| !up) {
            let limit_right = f32::from(details.right());
            return Some(ferrite_ui::components::FloatPlace { floor: 0., limit_right }.card_corner(details, false));
        }
        let geometry = pane.read(cx).geometry.get();
        let card = geometry.card?;
        let limit_right = f32::from(card.right()) - ferrite_ui::theme::S6;
        let (floor, trigger) = if up {
            let composer = geometry.composer?;
            (f32::from(composer.top()), composer)
        } else {
            // A head card hangs from the head's foot, not the card's.
            let head = gpui::Bounds::new(
                card.origin,
                gpui::size(card.size.width, px(ferrite_ui::theme::HEAD)),
            );
            (0., head)
        };
        Some(ferrite_ui::components::FloatPlace { floor, limit_right }.card_corner(trigger, up))
    }

    /// The limits a surface summoned with no field to hang from rests
    /// within: its foot on the board's, its right edge inside the content
    /// card's.
    pub(super) fn bar_place(&self, cx: &gpui::App) -> ferrite_ui::components::FloatPlace {
        let board = self.board.get();
        ferrite_ui::components::FloatPlace {
            floor: board.y + board.h,
            limit_right: board.x + board.w + self.panel_column_w(cx),
        }
    }

    /// Where a card hangs with no geometry to hang from: off the board as
    /// though it were the Pane — from its foot (where a Composer would be)
    /// for a card opening up, its head for one opening down.
    pub(super) fn board_card_corner(&self, up: bool, window: &Window, cx: &gpui::App) -> Point<Pixels> {
        let board = self.board_bounds(window, cx);
        let right = board.x + board.w;
        let bottom = board.y + board.h;
        let place = ferrite_ui::components::FloatPlace {
            floor: bottom,
            limit_right: right - ferrite_ui::theme::S6,
        };
        let edge = if up { bottom } else { board.y };
        place.card_corner(
            gpui::Bounds::new(gpui::point(px(right), px(edge)), gpui::Size::default()),
            up,
        )
    }
}

impl CockpitView {
    /// Whether something floats over the cockpit: a menu, a popover or a
    /// sheet. The titlebar's drag region reads it — a region that
    /// lies under an open overlay would answer Windows' hit test as the
    /// window frame, and the row under the pointer would never see the
    /// press (the frame's titlebar).
    pub(super) fn overlay_open(&self, cx: &gpui::App) -> bool {
        self.sheet_up(cx)
            || self.composer_menu.read(cx).is_open()
            || self.popup_up()
            || self.sheet_float_open()
    }

    /// The palette's `checks` command (F-11): the checks card for the
    /// focused Thread's PR, hung from its Pane's top edge. Nothing when the
    /// PR reports no checks.
    pub(crate) fn open_checks(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.focused_thread(cx) else {
            return;
        };
        let has_checks = self.facts.pr(thread).is_some_and(|pr| pr.checks.is_some());
        if !has_checks {
            return;
        }
        self.show_popup(Popup::Checks(thread), cx);
    }

    /// The checks card (`head_cards::checks_card`), hung under the Pane
    /// head.
    pub(super) fn context_checks_element(
        &self,
        thread: ThreadKey,
        face: popups::Face,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let at = self.card_corner(
            format!("ci-{}", thread.thread().get()),
            CardFrom::Head(PaneIdentity::Thread(thread)),
            window,
            cx,
        )?;
        let card = head_cards::checks_card(thread, self.facts.pr(thread)?, cx);
        // The mark rides the Pane head's checkout line: the card drops
        // below it, from its left edge.
        Some(
            anchored()
                .anchor(gpui::Anchor::TopRight)
                .position(at)
                .snap_to_window_with_margin(px(ferrite_ui::theme::WINDOW_PAD))
                .child(self.popup_face(
                    face,
                    "context-checks-in",
                    card,
                    ferrite_ui::motion::Opens::Down,
                    cx,
                ))
                .into_any_element(),
        )
    }
}

impl CockpitView {
    pub(super) fn usage_card(&self) -> Option<&UsageCard> {
        match self.popups.up() {
            Some(Popup::Usage(card)) => Some(card),
            _ => None,
        }
    }

    /// Open the plan-usage card over `pane`'s ring, its cursor on the row
    /// ticked, or shut it.
    pub(super) fn toggle_usage_card(&mut self, pane: PaneIdentity, cx: &mut Context<Self>) {
        if self.usage_card().is_some_and(|card| card.pane == pane) {
            self.close_popup(cx);
            return;
        }
        let cursor = self
            .plan_usage(pane, cx)
            .and_then(|usage| usage.accounts)
            .map_or(0, |choices| choices.ticked());
        self.show_popup(Popup::Usage(UsageCard { pane, cursor }), cx);
    }

    /// What `pane`'s ring and card read. With a choice of account, those
    /// of the account its tick is on, read as Settings › Accounts reads
    /// them (`accounts_inputs`). With none, a draft's are its provider's
    /// active account's on its machine, as the Thread it becomes will read
    /// them, and a Thread's those of the account its Session runs on,
    /// under the plan the Session reported.
    pub(super) fn plan_usage(&self, pane: PaneIdentity, cx: &gpui::App) -> Option<pane::PlanUsage> {
        let cockpit = self.cockpit.read(cx);
        let thread = match pane {
            PaneIdentity::Thread(thread) => thread,
            PaneIdentity::Draft(_) => {
                let draft = &self.panes[self.index_of(pane)?].read(cx).draft()?.binding;
                let (machine, provider) = (draft.project().machine(), draft.provider().provider);
                if Origin::of(provider, draft.provider().model.as_deref()) == Origin::SelfHosted {
                    return Some(usage_card::self_hosted());
                }
                let runnable = self.draft_runnable(draft, cx);
                let pin = usage_card::runnable_pin(&runnable, draft.pin());
                return Some(usage_card::thread_usage(runnable, pin, || {
                    let active = cockpit.active_account(machine, provider);
                    pane::PlanUsage {
                        limits: cockpit.account_limits(machine, provider, &active),
                        ..Default::default()
                    }
                }));
            }
        };
        let open = cockpit.thread(thread)?;
        let (machine, provider) = (thread.machine(), open.provider());
        if Origin::of(provider, open.model()) == Origin::SelfHosted {
            return Some(usage_card::self_hosted());
        }
        let now = ferrite_core::clock::system_time();
        let runnable = ferrite_settings::accounts::runnable(&self.accounts_inputs(cx), provider, machine, now);
        Some(usage_card::thread_usage(runnable, open.pin(), || pane::PlanUsage {
            limits: open
                .account()
                .map(|account| cockpit.account_limits(machine, provider, account))
                .unwrap_or_default(),
            plan: open.transcript().plan().map(SharedString::from),
            accounts: None,
        }))
    }

    /// The card over its ring, from the ring's left.
    fn usage_card_element(
        &self,
        card: &UsageCard,
        face: Face,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let trigger = self.hang_from(&ferrite_pane::cell::usage_ring_trigger(card.pane), window)?;
        let usage = self.plan_usage(card.pane, cx)?;
        let pane = card.pane;
        let section = usage.accounts.as_ref().map(|choices| {
            pane::account_section(choices, card.cursor, |at| {
                Box::new(cx.listener(move |view, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    view.press_account_row(pane, at, cx);
                }))
            })
        });
        let now = ferrite_core::clock::system_time();
        let surface = pane::plan_usage_card(&usage.limits, usage.plan, now, section);
        Some(
            anchored()
                .anchor(gpui::Anchor::BottomLeft)
                .position(gpui::point(trigger.left(), trigger.top() - px(ferrite_ui::theme::S3)))
                .snap_to_window_with_margin(px(ferrite_ui::theme::WINDOW_PAD))
                .child(self.popup_face(face, "usage-card-in", surface, Opens::Up, cx))
                .into_any_element(),
        )
    }

    /// ↑ ↓ ⏎ on the usage card's Account section: ↑ ↓ walk its rows and
    /// wrap, ⏎ presses the cursor's. True when the key was the card's.
    pub(super) fn usage_card_navigate(&mut self, keystroke: &gpui::Keystroke, cx: &mut Context<Self>) -> bool {
        let Some(card) = self.usage_card().filter(|_| !keystroke.modifiers.modified()) else {
            return false;
        };
        let (pane, cursor) = (card.pane, card.cursor);
        let Some(choices) = self.plan_usage(pane, cx).and_then(|usage| usage.accounts) else {
            return false;
        };
        if keystroke.key == "enter" {
            self.press_account_row(pane, cursor, cx);
            return true;
        }
        let Some(next) = card.step(&keystroke.key, choices.rows()) else {
            return false;
        };
        if let Some(Popup::Usage(card)) = self.popups.up_mut() {
            card.cursor = next;
        }
        cx.notify();
        true
    }

    /// Row `at` of `pane`'s Account section pressed: its Thread pinned to
    /// the row's account from its next turn, or a draft from its first, or
    /// following again, and the cursor on the row. The card stays up, its
    /// meters on the account.
    fn press_account_row(&mut self, pane: PaneIdentity, at: usize, cx: &mut Context<Self>) {
        let Some(pin) = self
            .plan_usage(pane, cx)
            .and_then(|usage| usage.accounts)
            .and_then(|choices| choices.pick(at))
        else {
            return;
        };
        if let Some(Popup::Usage(card)) = self.popups.up_mut() {
            card.cursor = at;
        }
        cx.notify();
        let thread = match pane {
            PaneIdentity::Thread(thread) => thread,
            PaneIdentity::Draft(_) => {
                self.pin_draft(pane, pin, cx);
                return;
            }
        };
        let standing = self
            .cockpit
            .read(cx)
            .thread(thread)
            .is_some_and(|open| open.pin() == pin.as_ref());
        if standing {
            return;
        }
        let ask = self.cockpit.update(cx, |cockpit, _| cockpit.pin_account(thread, pin));
        self.when_answered(
            ask,
            |view, answered, cx| {
                if let Err(error) = answered {
                    view.nav_notice.problem(format!("Account: {error}"));
                    cx.notify();
                }
            },
            cx,
        );
    }

    /// The accounts `draft` could start on: none where its machine's
    /// Server would start it on the active account whatever it named.
    fn draft_runnable(
        &self,
        draft: &ferrite_core::draft::DraftBinding,
        cx: &gpui::App,
    ) -> Vec<ferrite_settings::accounts::Runnable> {
        let machine = draft.project().machine();
        if !self.cockpit.read(cx).starts_pinned(machine) {
            return Vec::new();
        }
        let now = ferrite_core::clock::system_time();
        ferrite_settings::accounts::runnable(&self.accounts_inputs(cx), draft.provider().provider, machine, now)
    }

    /// The account `draft`'s first Session starts on, when pinned to one
    /// it could start on; a pin to an account gone since is none.
    pub(super) fn draft_pin(
        &self,
        draft: &ferrite_core::draft::DraftBinding,
        cx: &gpui::App,
    ) -> Option<ferrite_core::account::Account> {
        usage_card::runnable_pin(&self.draft_runnable(draft, cx), draft.pin()).cloned()
    }

    /// Pin draft `pane` to `pin`, or with `None` let it follow, and keep
    /// the choice with its words.
    fn pin_draft(
        &mut self,
        pane: PaneIdentity,
        pin: Option<ferrite_core::account::Account>,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.index_of(pane) else {
            return;
        };
        let _ = self.panes[index].update_draft(cx, |draft| draft.binding.choose_pin(pin));
        self.keep_draft(pane, cx);
        self.notify_part(parts::Part::Pane(pane), cx);
    }
}
