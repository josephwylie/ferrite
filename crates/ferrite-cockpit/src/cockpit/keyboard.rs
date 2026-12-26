//! Whose keys they are: the Pane they act on, and what stands over it.
//!
//! `layers` is the one list of what can cover the Thread. A new cover is a
//! line there, and every key that acts on the Thread stands down under it.
//! Such a key takes a `Keyed`, which only this module makes.
//!
//! The focus pump's one rule for text fields (`render`) is here too: it
//! never takes the keyboard from a field the operator is typing in. A new
//! field needs no word in the pump; being a Composer is enough.

use super::popups::Back;
use super::*;

/// The Thread has the keys: nothing covers it. A key that acts on the Thread
/// takes one, so it cannot be listened for without asking.
pub(super) struct Keyed(());

/// The root's handler for a key that acts on the Thread. With the Thread
/// covered the key goes on, to what covers it.
pub(super) fn on_thread<A>(
    act: impl Fn(&mut CockpitView, Keyed, &A, &mut Window, &mut Context<CockpitView>),
) -> impl Fn(&mut CockpitView, &A, &mut Window, &mut Context<CockpitView>) {
    move |view, action, window, cx| match view.keyed(cx) {
        Some(keyed) => act(view, keyed, action, window, cx),
        None => cx.propagate(),
    }
}

/// What the rule remembers from the frame before. Private to this module,
/// so the pump's one call a frame is the only thing that moves it.
#[derive(Default)]
pub(super) struct FieldWatch {
    /// What held the keyboard when the pump last looked.
    seen: Option<FocusHandle>,
    /// What the pump wanted the keyboard on then.
    handed: Option<FocusHandle>,
    /// The layers that had the keyboard, from the board up to the last
    /// frame's topmost.
    held: Vec<Held>,
}

/// The board, or what stands over it.
#[derive(Clone, Copy, PartialEq)]
enum Layer {
    Board(Option<PaneIdentity>),
    Cover(gpui::EntityId),
}

/// The keyboard as a layer had it while it was the topmost.
struct Held {
    layer: Layer,
    keyboard: Back,
}

impl CockpitView {
    /// The Pane the board shows, by its index in this window's mirror; with
    /// none, one no Pane has. A core act can receive roster changes before
    /// the next pump reconciles the Panes; another Thread's old index must
    /// never receive this one's input.
    pub(super) fn board_pane(&self, cx: &gpui::App) -> usize {
        match self.cockpit.read(cx).roster().focused() {
            Some(identity) => self.index_of(identity).unwrap_or(0),
            None => self.panes.len(),
        }
    }

    /// The Thread the board shows: the window's own, whose nav row, head
    /// and Panel it draws.
    pub(super) fn board_thread(&self, cx: &gpui::App) -> Option<ThreadKey> {
        self.cockpit.read(cx).roster().focused_thread()
    }

    /// The Panes there should be, in their order: the roster's, then the
    /// side chats'.
    pub(super) fn wanted_panes<'a>(&'a self, cx: &'a gpui::App) -> impl Iterator<Item = PaneIdentity> + 'a {
        let forks = self.panel.side_chat.read(cx).settled();
        let roster = self.cockpit.read(cx).roster().panes().iter().copied();
        // One parked when its Server restarted has none until it is back.
        let open = forks.into_iter().filter(|fork| self.cockpit.read(cx).thread(*fork).is_some());
        roster.chain(open.map(PaneIdentity::Thread))
    }

    /// The Pane the operator types in, whose Composer, requests and turn
    /// the keys act on: the board's, or while they are in it the side
    /// chat's beside it. None has the keys while its fork is on its way.
    pub(super) fn focused(&self, cx: &gpui::App) -> usize {
        if self.in_side_chat(cx) {
            return self.side_chat_pane(cx).unwrap_or(self.panes.len());
        }
        self.board_pane(cx)
    }

    /// `focused`'s Thread.
    pub(super) fn focused_thread(&self, cx: &gpui::App) -> Option<ThreadKey> {
        if self.in_side_chat(cx) {
            return self.panes.get(self.focused(cx))?.thread();
        }
        self.board_thread(cx)
    }

    /// Whether Pane `index` draws as the one in use: the board's does
    /// beside a side chat with the keys, and the side chat's with them.
    pub(super) fn in_use(&self, index: usize, cx: &gpui::App) -> bool {
        index == self.board_pane(cx) || index == self.focused(cx)
    }

    /// The window's layers from the board up: the destination in its place,
    /// the sheet over that, the float over both.
    fn layers(&self, cx: &gpui::App) -> Vec<Layer> {
        let pane = self.panes.get(self.board_pane(cx)).map(|pane| pane.identity);
        let destination = self.destination.as_ref().map(|destination| match &destination.shows {
            destination::Shows::Factory(_, view) => view.entity_id(),
            destination::Shows::Prs => self.prs.entity_id(),
            destination::Shows::Usage(view, _) => view.entity_id(),
        });
        let sheet = self.sheets.read(cx).up().map(sheets::Sheet::id);
        let palette = self.floats.palette.as_ref().map(Entity::entity_id);
        let float = palette.or(self.floats.shortcuts.as_ref().map(Entity::entity_id));
        let covers = [destination, sheet, float].into_iter().flatten().map(Layer::Cover);
        std::iter::once(Layer::Board(pane)).chain(covers).collect()
    }

    /// Something stands over the focused Thread, so the keys that act on it
    /// or walk it do nothing to it. A Factory drawing that Thread as its
    /// Worker or Coordinator does not cover it.
    pub(super) fn thread_covered(&self, cx: &gpui::App) -> bool {
        let Some(Layer::Cover(top)) = self.layers(cx).pop() else {
            return false;
        };
        let drawn = self
            .factory()
            .filter(|factory| factory.entity_id() == top)
            .and_then(|_| self.factory_worker_drawn(cx));
        drawn.is_none_or(|drawn| self.focused_thread(cx) != Some(drawn))
    }

    /// The keys, for one that acts on the Thread: none while it is covered.
    pub(super) fn keyed(&self, cx: &gpui::App) -> Option<Keyed> {
        (!self.thread_covered(cx)).then_some(Keyed(()))
    }

    /// What comes over the Thread ends a line being edited in the sidebar,
    /// and as it closes the keyboard goes back where the layer now topmost
    /// had it, however many covers came between. Tended once a frame, before
    /// the focus rule.
    pub(super) fn tend_covered_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let layers = self.layers(cx);
        let top = layers[layers.len() - 1];
        let now = self.keyboard(window, cx);
        // The list's cursor walks without a frame of the window's, and is
        // gone once the list has let go of the keyboard.
        let cursor = self.nav_view.read(cx).cursor.clone();
        let held = &mut self.field_watch.held;
        if let Some(Held { keyboard: Back::Nav(at), .. }) = held.last_mut() {
            *at = cursor.or(at.take());
        }
        if let Some(last) = held.last().filter(|last| last.layer != top) {
            // A command run from the palette may have moved the keyboard on.
            let moved_on = last.keyboard != now;
            held.retain(|held| layers.contains(&held.layer));
            // What it goes back to may not have been in the last frame:
            // `field_holds_keyboard` leaves it be for the one that draws it.
            if let Some(held) = held.last().filter(|held| held.layer == top && !moved_on) {
                let back = held.keyboard.clone();
                self.give_back(back, window, cx);
            }
        }
        let opened = matches!(top, Layer::Cover(_))
            && self.field_watch.held.iter().all(|held| held.layer != top);
        if opened {
            self.finish_rename(false, cx);
            self.nav_view.update(cx, |nav, cx| nav.finish_snooze(false, cx));
        }
    }

    /// Keep where the topmost layer has the keyboard, once the focus rule
    /// has placed it. A popup and a line edited in the sidebar have it only
    /// until they close, so it stays as they found it.
    pub(super) fn note_keyboard(&mut self, window: &Window, cx: &gpui::App) {
        let editing = self.rename.is_open() || self.nav_view.read(cx).snooze_line().is_some();
        if self.popup_up() || editing {
            return;
        }
        let Some(layer) = self.layers(cx).pop() else {
            return;
        };
        let keyboard = self.keyboard(window, cx);
        let held = &mut self.field_watch.held;
        held.retain(|held| held.layer != layer);
        held.push(Held { layer, keyboard });
    }

    /// Whether a text field holds the keyboard the pump must leave alone:
    /// the focused node sits inside a Composer the last frame drew, and that
    /// Composer is none of the pump's own, a Pane's prompt or the field it
    /// `wanted` the keyboard on last frame (the Factory's answer box, a
    /// rename), which it takes back once it wants another; nor is it inside
    /// a Pane the operator has since moved away from.
    ///
    /// The last frame is all there is to read, and a field opened by a key
    /// (⌘F's bar) takes the keyboard before it is ever drawn. So a focus
    /// that is new since the pump last looked, on something not yet drawn,
    /// is left alone for the one frame that draws it, and judged on the next.
    ///
    /// Called once a frame, by the pump: it moves `FieldWatch` on.
    pub(super) fn field_holds_keyboard(
        &mut self,
        wanted: &FocusHandle,
        window: &Window,
        cx: &gpui::App,
    ) -> bool {
        let focus = window.focused(cx);
        let fresh = focus != self.field_watch.seen;
        self.field_watch.seen = focus.clone();
        let handed = self
            .field_watch
            .handed
            .replace(wanted.clone())
            .filter(|handed| *handed != self.focus);
        let Some(focus) = focus else {
            return false;
        };
        let prompt = self
            .panes
            .iter()
            .any(|pane| pane.read(cx).composer.read(cx).focus_handle(cx).contains_focused(window, cx));
        let pumped = handed.is_some_and(|handed| handed.contains_focused(window, cx));
        if prompt || pumped || focus == self.focus {
            return false;
        }
        if !self.focus.contains_focused(window, cx) {
            return fresh;
        }
        let focused = self.focused(cx);
        let in_composer = window
            .context_stack()
            .iter()
            .any(|context| context.contains(ferrite_pane::composer::KEY_CONTEXT));
        in_composer
            && !self.panes.iter().enumerate().any(|(index, pane)| {
                index != focused && pane.read(cx).controls_focus.contains_focused(window, cx)
            })
    }

    /// A field that stops being drawn while it holds the keyboard (a find
    /// bar closed by Esc) leaves it on nothing drawn, and no frame follows
    /// to take it back: the window asks for one. The notify waits for the
    /// draw to end, since one inside it marks nothing dirty.
    pub(super) fn watch_lost_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.on_focus_lost(window, |view, window, cx| {
            view.keep_keyboard_in_browser(window, cx);
            cx.defer_in(window, |_, _, cx| cx.notify())
        })
        .detach();
    }
}
