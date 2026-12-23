//! Cite from the open file: a drag that selects text ends with the
//! transcript's Cite pill at the pointer. It quotes the passage under the
//! file it is in and, from the source, its lines, so the agent can find it.

use ferrite_core::ThreadKey;
use ferrite_ui::pill::cite_button;
use ferrite_ui::{motion, theme};
use gpui::prelude::*;
use gpui::{px, AnyElement, App, Context, MouseDownEvent, Pixels, Point, Window};

use super::{FilesEvent, FilesView};

pub(super) struct Offer {
    thread: ThreadKey,
    /// None when the selection is too long to quote.
    quote: Option<String>,
    at: Point<Pixels>,
}

impl FilesView {
    /// A press let go over the open file, at `at`: the pill, if text is
    /// selected.
    pub(super) fn offer_cite(
        &mut self,
        thread: ThreadKey,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // The selection settles after the release is heard.
        cx.defer_in(window, move |view, window, cx| {
            view.cite = view.selection(thread, window, cx).map(|quote| Offer { thread, quote, at });
            cx.notify();
        });
    }

    pub(super) fn withdraw_cite(&mut self, cx: &mut Context<Self>) {
        if self.cite.take().is_some() {
            cx.notify();
        }
    }

    /// The key that cites a selection, with the keyboard in the open file.
    /// Whether there was one to cite.
    pub fn cite_selection(&mut self, thread: ThreadKey, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(Some(quote)) = self.selection(thread, window, cx) else {
            return false;
        };
        self.cite = None;
        cx.emit(FilesEvent::Cite { thread, quote });
        cx.notify();
        true
    }

    /// What is selected in the open file, headed by where it is: `None`
    /// with no selection, `Some(None)` when it is too long to quote.
    fn selection(&self, thread: ThreadKey, window: &mut Window, cx: &mut Context<Self>) -> Option<Option<String>> {
        let files = self.files_ref(thread)?;
        let tab = &files.tabs[files.active?];
        let (lines, text) = match tab.shown_editor() {
            Some(editor) => editor.read(cx).selection()?,
            None => (String::new(), gpui::base::TextSelection::selected_text(window, cx)),
        };
        if text.trim().is_empty() {
            return None;
        }
        if ferrite_pane::quote::too_long(&text) {
            return Some(None);
        }
        let path = files.relative(&tab.path);
        Some(Some(format!("{path}{lines}\n{}", text.trim_matches('\n'))))
    }

    /// The pill, while its Thread's file shows.
    pub(super) fn cite_float(&self, thread: ThreadKey, cx: &mut Context<Self>) -> Option<AnyElement> {
        let offer = self.cite.as_ref().filter(|offer| offer.thread == thread)?;
        let files = cx.entity();
        let press = offer.quote.clone().map(|quote| {
            move |window: &mut Window, cx: &mut App| {
                gpui::base::TextSelection::clear(window, cx);
                files.update(cx, |view, cx| {
                    view.cite = None;
                    cx.emit(FilesEvent::Cite { thread, quote: quote.clone() });
                    cx.notify();
                })
            }
        });
        let pill = cite_button("files-cite-pill", press);
        let pill = gpui::div()
            .id("files-cite")
            .debug_selector(|| "files-cite".into())
            .flex()
            .occlude()
            .on_mouse_down_out(cx.listener(|view, _: &MouseDownEvent, _, cx| view.withdraw_cite(cx)))
            .child(motion::fade_in("files-cite-in", pill, motion::POPOVER_IN, 1.));
        Some(
            gpui::deferred(
                gpui::anchored()
                    .anchor(gpui::Anchor::TopLeft)
                    .position(offer.at + gpui::point(px(theme::S2), px(theme::S5)))
                    .snap_to_window()
                    .child(pill),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }
}
