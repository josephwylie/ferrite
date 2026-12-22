//! The keyboard in a Browser (ADR 0036). It is in there until the operator
//! takes it out: whatever had it goes (a button, the find bar, the page
//! shown for another), it goes on to the page shown, or to the address where
//! there is none. The root hands it on (`focus_browser`, `verbs.rs`), and
//! nothing else in the Browser moves it for a control that goes.
use super::*;
use gpui::{Focusable as _, WeakFocusHandle};

pub(super) struct Keyboard {
    /// Around all of the Browser. Focused itself, the keyboard waits for the
    /// page on its way, and no key does anything but the Browser's own.
    pub(super) body: FocusHandle,
    /// Around what takes the keyboard by itself, the page's dialog and an
    /// annotation's review, which leave it where they found it.
    pub(super) over: FocusHandle,
    /// What had the keyboard last in the Browser, while it is in there.
    held: Option<WeakFocusHandle>,
    /// The operator opened the Browser: the keyboard comes with its next
    /// frame.
    pub(super) opened: bool,
}

/// Where the keyboard goes from the Browser's body.
pub(super) enum Rest {
    /// Nowhere yet: what shows next is on its way.
    Waits,
    At(FocusHandle),
    Address,
}

impl Keyboard {
    pub(super) fn new(cx: &gpui::App) -> Self {
        Self {
            body: cx.focus_handle(),
            over: cx.focus_handle(),
            held: None,
            opened: false,
        }
    }

    pub(super) fn held(&self) -> bool {
        self.held.is_some()
    }

    /// Once a frame, as last drawn within `root`: whether the keyboard is in
    /// the Browser. True when it is to be brought there: the operator opened
    /// it, or what had it is gone. A handle that is gone let the keyboard go
    /// with it, where a blur left it in place. A `popup` has it on loan.
    pub(super) fn tend(
        &mut self,
        root: &FocusHandle,
        popup: bool,
        window: &Window,
        cx: &gpui::App,
    ) -> bool {
        let focused = window.focused(cx);
        let gone = focused.is_none()
            && self
                .held
                .as_ref()
                .is_some_and(|held| held.upgrade().is_none());
        if std::mem::take(&mut self.opened) || (gone && !popup) {
            return true;
        }
        if !popup && !self.over.contains_focused(window, cx) {
            // A field just opened, the find bar's, is not drawn yet.
            let inside = self.body.contains_focused(window, cx)
                || (self.held() && !root.contains_focused(window, cx));
            self.held = focused
                .filter(|_| inside)
                .map(|focused| focused.downgrade());
        }
        false
    }
}

impl Browser {
    /// Where the keyboard rests in it, `new_tab` while one is being entered.
    pub(super) fn rest(&self, new_tab: bool, review: Option<&Review>, cx: &gpui::App) -> Rest {
        // The Server has still to answer what may change the page shown.
        let changing = self.attaching.is_some()
            || self
                .waiting
                .iter()
                .any(|waiting| matches!(waiting, Waiting::Action { .. }));
        if changing {
            return Rest::Waits;
        }
        if let Some(review) = review {
            return match review {
                Review::Editing(editor) => Rest::At(editor.focus_handle(cx)),
                Review::Loading { .. } => Rest::Waits,
            };
        }
        let Some(tab) = self.shown_tab(new_tab) else {
            return Rest::Address;
        };
        match self.pages.get(&tab.id) {
            Some(page) => Rest::At(page.web.focus_handle(cx)),
            None if tab.error.is_none() && self.error.is_none() => Rest::Waits,
            None => Rest::Address,
        }
    }
}
