//! The edge a column is dragged wider or narrower by.

use gpui::{div, prelude::*, px, App, Context, CursorStyle, Div, Empty, Stateful, Window};

use crate::theme;

/// The drag of the edge with this id, for the `on_drag_move` of whatever
/// holds the column: `DragMoveEvent<ResizeEdge>` has the pointer and the
/// holder's bounds. Nothing is drawn under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResizeEdge(pub &'static str);

impl Render for ResizeEdge {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

/// An `S2` strip down a column's full height, selected as `id`; the caller
/// puts it on a side. A double click is `reset`.
pub fn resize_edge(
    id: &'static str,
    reset: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .absolute()
        .top_0()
        .bottom_0()
        .w(px(theme::S2))
        .occlude()
        .cursor(CursorStyle::ResizeLeftRight)
        .on_drag(ResizeEdge(id), |edge, _, _, cx| {
            let edge = *edge;
            cx.new(|_| edge)
        })
        .on_click(move |event, window, cx| {
            if event.click_count() == 2 {
                reset(window, cx);
            }
        })
}
