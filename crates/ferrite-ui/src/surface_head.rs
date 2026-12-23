//! A Panel Surface's own controls (ADR 0039): one row under the Panel's
//! tabs, the same for every Surface that has controls.
//!
//! `lead` is what the Surface shows of itself: a scope, an address, a
//! name. It has the width the actions leave and gives way first, so what
//! may be cut there is `min_w_0` and truncates. A control there has `S4` of
//! its own padding before its words, which puts them over what the Surface
//! draws under the row; bare text has none and starts with an `S4` margin.
//! `action` adds a control at
//! the right end, in the order added; an action is never cut or pushed out.

use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, App, Window};

use crate::theme::*;

#[derive(IntoElement)]
pub struct SurfaceHead {
    id: &'static str,
    lead: Vec<AnyElement>,
    actions: Vec<AnyElement>,
    loading: bool,
}

/// An empty row, selected as `id`.
pub fn surface_head(id: &'static str) -> SurfaceHead {
    SurfaceHead {
        id,
        lead: Vec::new(),
        actions: Vec::new(),
        loading: false,
    }
}

impl SurfaceHead {
    /// Add to what the row shows at its left.
    pub fn lead(mut self, element: impl IntoElement) -> Self {
        self.lead.push(element.into_any_element());
        self
    }

    /// Add a control at the row's right end.
    pub fn action(mut self, element: impl IntoElement) -> Self {
        self.actions.push(element.into_any_element());
        self
    }

    /// Draw a line along the row's lower edge while what it heads loads.
    /// The line moves nothing.
    pub fn loading(mut self, loading: bool) -> Self {
        self.loading = loading;
        self
    }
}

impl RenderOnce for SurfaceHead {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        let id = self.id;
        div()
            .debug_selector(move || id.into())
            .relative()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(S4))
            .w_full()
            .h(px(SURFACE_BAR_H))
            .px(px(S4))
            .pb(px(S4))
            .text_size(px(T_SM))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(px(S4))
                    .children(self.lead),
            )
            .when(!self.actions.is_empty(), |row| {
                row.child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(S1))
                        .children(self.actions),
                )
            })
            .when(self.loading, |row| {
                row.child(
                    div()
                        .debug_selector(move || format!("{id}-loading"))
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .h(px(S1))
                        .bg(rgb(TEXT)),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{size, Context, TestAppContext};

    struct Row {
        lead_w: f32,
    }

    impl Render for Row {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let control = |id: &'static str| {
                div()
                    .debug_selector(move || id.into())
                    .flex_shrink_0()
                    .size(px(CTL))
            };
            div().size_full().child(
                surface_head("head")
                    .lead(
                        div()
                            .debug_selector(|| "lead".into())
                            .min_w_0()
                            .w(px(self.lead_w))
                            .h(px(CTL)),
                    )
                    .action(control("first"))
                    .action(control("last")),
            )
        }
    }

    /// However long the lead, the actions keep their size at the right
    /// end, in order.
    #[gpui::test]
    fn a_long_lead_never_moves_the_actions(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, _| Row { lead_w: 40. });
        cx.simulate_resize(size(px(320.), px(200.)));
        cx.run_until_parked();
        let at = |cx: &mut gpui::VisualTestContext, id| cx.debug_bounds(id).expect(id);
        let (first, last) = (at(cx, "first"), at(cx, "last"));
        assert_eq!(last.right(), px(320. - S4));
        assert!(first.right() <= last.left());

        view.update(cx, |row, cx| {
            row.lead_w = 2000.;
            cx.notify();
        });
        cx.run_until_parked();
        assert_eq!((at(cx, "first"), at(cx, "last")), (first, last));
        assert!(at(cx, "lead").right() <= first.left());
    }
}
