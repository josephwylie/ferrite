//! A turn's wrap-up box (HD58, `ferrite_core::wrap_up`): at most two next
//! steps under the turn's answer, each a button that sends its own words as
//! the next prompt. It sits on the content column as a hairline card, the
//! way Claude's does.
use super::*;

/// The box, as Claude draws it (`claude/parity/wrapup-*.png`): no ground,
/// a `CARD_RING` hairline at `R_CARD`, `SPACE_4` inside, the steps as the
/// row's owner wired them (a press sends the words) `SPACE_3` apart.
pub(crate) fn render_wrap_up(steps: Vec<AnyElement>) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .child(
            div()
                .debug_selector(|| "wrap-up".into())
                .flex()
                .flex_wrap()
                .gap(px(theme::SPACE_3))
                .w_full()
                .min_w_0()
                .p(px(theme::SPACE_4))
                .rounded(px(theme::R_CARD))
                .border_1()
                .border_color(theme::paint::CARD_RING)
                .children(steps),
        )
        .into_any_element()
}
