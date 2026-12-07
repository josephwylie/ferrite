//! A turn's next steps (HD58, `ferrite_core::next_steps`): at most two buttons
//! under the turn's answer, each sending its own words as the next prompt.
use super::*;

/// The steps as the row's owner wired them (a press sends the words), `S4`
/// apart and wrapping, with no box around them (the prototype's `.wrapup`).
pub(crate) fn render_next_steps(steps: Vec<AnyElement>) -> AnyElement {
    div()
        .debug_selector(|| "next-steps".into())
        .flex()
        .flex_wrap()
        .gap(px(theme::S4))
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .children(steps)
        .into_any_element()
}
