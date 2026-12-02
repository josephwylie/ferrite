//! The pill that takes the reader back to the end of the transcript.

use gpui::{div, prelude::*, px, AnyElement, Context, MouseButton, SharedString};

use super::{Navigate, TranscriptView};
use ferrite_ui::theme;

impl TranscriptView {
    /// How far the rows run on under the transcript's foot, past the
    /// list's own foot room (its padding and runway, which hold no row).
    pub(super) fn rows_below(&self) -> gpui::Pixels {
        let state = self.scroll.list_state();
        let below = state.max_offset_for_scrollbar().y + state.scroll_px_offset_for_scrollbar().y;
        below - px(theme::body_pad_b(self.input.presentation.solo) + self.runway.get().room)
    }

    /// Scroll to end (T3 Code's): while the reader is scrolled away from
    /// the tail, a pill over the transcript's foot eases back to it. It
    /// shows `SCROLL_END_SHOW_DELAY_MS` after it is first wanted in this
    /// namespace (so a Subject switch never flashes it) and goes at once,
    /// with no fade; never while the find bar is open, nor while a
    /// programmatic scroll moves.
    pub(super) fn scroll_to_end_pill(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // Within a couple of lines of the end there is nothing to scroll to.
        let wanted = !self.scroll.is_following_tail()
            && !self.scroll.easing()
            && self.find.is_none()
            && self.rows_below() >= px(2. * self.grid().line);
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
        let key = ferrite_ui::pointer::hover_key(&id);
        let t = ferrite_ui::motion::hover_t(&key);
        if t > 0. && t < 1. {
            crate::file_links::mark_fading();
        }
        let weak = cx.entity().downgrade();
        let queued = (self.input.presentation.queued > 0).then(|| {
            div()
                .debug_selector(|| "scroll-to-end-queued".into())
                .text_color(gpui::rgb(theme::TEXT_2))
                .child(format!("· {} queued", self.input.presentation.queued))
        });
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom(px(theme::S4))
                .flex()
                .justify_center()
                .child(
                    div()
                        .id(id)
                        .debug_selector(|| "scroll-to-end".into())
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(theme::S2))
                        .h(px(theme::CTL_SM))
                        .px(px(theme::S3))
                        .rounded_full()
                        .whitespace_nowrap()
                        .bg(gpui::rgb(theme::GROUND))
                        .border_1()
                        .border_color(ferrite_ui::motion::mix(
                            theme::LINE_2.into(),
                            theme::LINE_2.into(),
                            t,
                        ))
                        .shadow(ferrite_ui::components::float_shadow())
                        .font_family(theme::FONT_UI)
                        .text_size(px(theme::T_SM))
                        .line_height(px(theme::LH_SM))
                        .font_weight(theme::W_LABEL)
                        .text_color(gpui::rgb(theme::TEXT))
                        .cursor_pointer()
                        .on_hover(ferrite_ui::motion::hover_listener(key))
                        // Down, not click: the press never takes focus from
                        // the Composer (the transcript root's own press would).
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            let _ = weak.update(cx, |view, cx| view.scroll_to_end(cx));
                        })
                        .child(ferrite_ui::icons::icon(
                            ferrite_ui::icons::CHEVRON_DOWN,
                            theme::ICON,
                            theme::TEXT_2,
                        ))
                        .child("Scroll to end")
                        .children(queued),
                )
                .into_any_element(),
        )
    }

    /// Scroll to end's press: the pill goes at once, the room and the sent
    /// prompt's hold are let go, and the transcript eases to the tail (at
    /// once under reduced motion), following it from there.
    fn scroll_to_end(&mut self, cx: &mut Context<Self>) {
        self.navigate(Navigate::Tail { eased: true }, cx);
    }
}
