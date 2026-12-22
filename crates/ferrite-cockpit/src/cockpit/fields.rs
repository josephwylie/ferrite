//! The focus pump's one rule for text fields (`render`): it never takes the
//! keyboard from a field the operator is typing in. A new field needs no
//! word in the pump; being a Composer is enough.

use super::*;

/// What the rule remembers from the frame before. Private to this module,
/// so the pump's one call a frame is the only thing that moves it.
#[derive(Default)]
pub(super) struct FieldWatch {
    /// What held the keyboard when the pump last looked.
    seen: Option<FocusHandle>,
    /// What the pump wanted the keyboard on then.
    handed: Option<FocusHandle>,
    /// What held the keyboard on the board, for when it is back.
    under: Option<Under>,
}

/// The keyboard as the board last had it, with nothing over it.
struct Under {
    pane: Option<PaneIdentity>,
    focus: FocusHandle,
    /// What has held it since a destination or a float stands over the board.
    cover: Option<FocusHandle>,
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

    /// The keyboard goes back where it was as what stood over the Thread
    /// closes: a sheet, a destination, a float. Tended once a frame, before
    /// the focus rule.
    pub(super) fn tend_covered_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tend_sheet_focus(window, cx);
        if self.sheet_up(cx) {
            return;
        }
        let focused = window.focused(cx);
        if self.destination_shown() || self.sheet_float_open() {
            if let Some(under) = &mut self.field_watch.under {
                under.cover = focused;
            }
            return;
        }
        let pane = self.panes.get(self.focused(cx)).map(|pane| pane.identity);
        // A command run from the palette, or a Thread opened there, may have
        // moved the keyboard on. What it goes back to was not in the last
        // frame: `field_holds_keyboard` leaves it be for the one that draws it.
        if let Some(under) = self.field_watch.under.take() {
            if under.cover.is_some() && under.cover == focused && under.pane == pane {
                window.focus(&under.focus, cx);
            }
        }
        self.field_watch.under = window.focused(cx).map(|focus| Under { pane, focus, cover: None });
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
