//! The list's scroll-edge fades, drawn only once layout has clamped the
//! scroll: a render reads the offset of the frame before, so a list grown
//! back to fit would keep the fade of when it was scrolled.

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement,
    LayoutId, Pixels, ScrollHandle, Window,
};

/// `fade`, drawn only while `past` says the scroll has rows beyond its
/// edge, asked once this frame's layout has clamped the scroll. It must
/// come after the scroller among its siblings.
pub(super) fn past_edge(
    scroll: &ScrollHandle,
    past: fn(&ScrollHandle) -> bool,
    fade: impl IntoElement,
) -> PastEdge {
    PastEdge {
        scroll: scroll.clone(),
        past,
        fade: fade.into_any_element(),
    }
}

pub(super) struct PastEdge {
    scroll: ScrollHandle,
    past: fn(&ScrollHandle) -> bool,
    fade: AnyElement,
}

impl IntoElement for PastEdge {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for PastEdge {
    type RequestLayoutState = ();
    /// Whether the fade is drawn this frame.
    type PrepaintState = bool;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.fade.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> bool {
        let shown = (self.past)(&self.scroll);
        if shown {
            self.fade.prepaint(window, cx);
        }
        shown
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        shown: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) {
        if *shown {
            self.fade.paint(window, cx);
        }
    }
}
