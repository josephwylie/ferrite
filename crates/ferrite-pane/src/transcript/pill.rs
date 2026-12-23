//! The pill that takes the reader back to the end of the transcript.

use gpui::{div, prelude::*, px, AnyElement, Context, MouseButton, SharedString};

use super::{Navigate, TranscriptEvent, TranscriptView};
use ferrite_ui::theme;

impl TranscriptView {
    /// How far the rows run on under the transcript's foot, past the
    /// list's own foot room (its padding and runway, which hold no row).
    pub(super) fn rows_below(&self) -> gpui::Pixels {
        let state = self.scroll.list_state();
        let below = state.max_offset_for_scrollbar().y + state.scroll_px_offset_for_scrollbar().y;
        below - px(theme::body_pad_b(self.input.presentation.solo) + self.runway.get().room)
    }

    /// Scroll to end: while the reader is scrolled away from the tail, a
    /// glass pill (`pill::Pill::ToEnd`) `S6 + S4` over the transcript's
    /// foot (the prototype's `.toend{bottom:112px}` over its 88px Composer)
    /// eases back to it. It shows `SCROLL_END_SHOW_DELAY_MS` after it
    /// is first wanted in this namespace (so a Subject switch never flashes
    /// it), fading in over `FADE_QUICK`, and goes at once; never while the
    /// find bar is open, nor while a programmatic scroll moves.
    pub(super) fn scroll_to_end_pill(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // Within a couple of lines of the end there is nothing to scroll to.
        let away = !self.scroll.is_following_tail() && self.rows_below() >= px(2. * self.grid().line);
        let wanted = (away || self.input.presentation.passage) && !self.scroll.easing() && self.find.is_none();
        if !wanted {
            self.scroll_end_wanted = None;
            return None;
        }
        let now = cx.background_executor().now();
        let delay = std::time::Duration::from_millis(theme::SCROLL_END_SHOW_DELAY_MS);
        let since = match &self.scroll_end_wanted {
            Some((namespace, since)) if *namespace == self.input.presentation.namespace => *since,
            _ => {
                self.scroll_end_wanted = Some((self.input.presentation.namespace.clone(), now));
                cx.spawn(async move |view, cx| {
                    cx.background_executor().timer(delay).await;
                    let _ = view.update(cx, |view, cx| {
                        if matches!(&view.scroll_end_wanted, Some((_, wanted)) if *wanted == now) {
                            cx.notify();
                        }
                    });
                })
                .detach();
                now
            }
        };
        if now.saturating_duration_since(since) < delay {
            return None;
        }
        let id = gpui::ElementId::from(SharedString::from(format!(
            "transcript-scroll-end-{}",
            self.input.presentation.namespace
        )));
        let weak = cx.entity().downgrade();
        let queued = (self.input.presentation.queued > 0).then(|| {
            div()
                .debug_selector(|| "scroll-to-end-queued".into())
                .child(format!("\u{b7} {} queued", self.input.presentation.queued))
        });
        let pill = ferrite_ui::pill::glass_pill(
            id.clone(),
            ferrite_ui::pill::Pill::ToEnd,
            Some(ferrite_ui::icons::CHEVRON_DOWN),
            "Scroll to end",
        )
        .debug_selector(|| "scroll-to-end".into())
        .children(queued)
        // Down, not click: the press never takes focus from the Composer
        // (the transcript root's own press would).
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            cx.stop_propagation();
            let _ = weak.update(cx, |view, cx| view.scroll_to_end(cx));
        });
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(theme::S6 + theme::S4))
                .flex()
                .justify_center()
                .child(ferrite_ui::motion::fade_in(
                    SharedString::from(format!("{id:?}-in")),
                    pill,
                    ferrite_ui::motion::FADE_QUICK,
                    1.,
                ))
                .into_any_element(),
        )
    }

    /// Scroll to end's press: the pill goes at once, the room and the sent
    /// prompt's hold are let go, and the transcript eases to the tail (at
    /// once under reduced motion), following it from there.
    /// From a passage of the log, whose end is not the Thread's, the Pane
    /// goes back to the live rows.
    fn scroll_to_end(&mut self, cx: &mut Context<Self>) {
        if self.input.presentation.passage {
            cx.emit(TranscriptEvent::LeavePassage);
            return;
        }
        self.navigate(Navigate::Tail { eased: true }, cx);
    }
}
