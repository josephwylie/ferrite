//! Glass: a surface that lets what is behind it through, blurred. The
//! prototype's `backdrop-filter: blur()` under a tint and a `LINE_2` ring,
//! lifted where the surface floats. The blur follows the surface's own
//! corners and fades with it. Only Metal's renderer blurs (`BLURS`);
//! DirectX and wgpu draw nothing for it, and a tint alone lets the words
//! behind it read through its own. So there the glass that floats over text
//! covers it instead, with no change at the call site.

use gpui::{
    div, point, px, AnyElement, App, Bounds, BoxShadow, Corners, Div, Element, ElementId,
    GlobalElementId, Hsla, InspectorElementId, InteractiveElement, Interactivity, IntoElement,
    LayoutId, ParentElement, Pixels, StyleRefinement, Styled, Window,
};

use crate::{components, theme};

/// Which glass a surface is, as the prototype draws it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glass {
    /// `FLOAT` at 72% and its ring: the Composer on New thread and the
    /// empty board.
    Composer,
    /// `FLOAT` at 82%, ring and lift: the Cite and Scroll-to-end pills and
    /// the cite popover.
    Pill,
    /// `FLOAT` at 88%, ring and lift: the Composer's `/`, `@` and `$`
    /// menus, the details card and the find bar.
    Menu,
    /// Ink at 6% inside its ring, over a smaller blur: the launch screen's
    /// Enter.
    Enter,
}

/// Whether this platform's renderer blurs (`Window::paint_backdrop_blur`).
const BLURS: bool = cfg!(target_os = "macos");

impl Glass {
    pub fn fill(self) -> theme::Paint {
        self.fill_over(BLURS)
    }

    /// Its tint over a blur; with none, a float over text is opaque, and
    /// the Composer and Enter, over art alone, keep their tint.
    fn fill_over(self, blurs: bool) -> theme::Paint {
        match self {
            Glass::Pill | Glass::Menu if !blurs => theme::Paint::solid(theme::FLOAT),
            Glass::Composer => theme::FLOAT_GLASS,
            Glass::Pill => theme::FLOAT_PILL,
            Glass::Menu => theme::FLOAT_MENU,
            Glass::Enter => theme::GLASS,
        }
    }

    pub fn blur(self) -> f32 {
        match self {
            Glass::Enter => theme::LAUNCH.enter_blur,
            Glass::Composer | Glass::Pill | Glass::Menu => theme::GLASS_BLUR,
        }
    }

    /// What it casts as shadows: where it floats, the lift's drop; Enter,
    /// its ring inside. Its outer rings are edges instead (`outer_rings`).
    pub fn shadow(self) -> Vec<BoxShadow> {
        match self {
            Glass::Composer => Vec::new(),
            Glass::Pill | Glass::Menu => components::float_shadow(),
            Glass::Enter => vec![ring(theme::LINE_2, true)],
        }
    }

    /// How many `LINE_2` rings it wears just outside its box, stacked: the
    /// Composer one, a lifted surface the lift's and one of its own
    /// (`var(--lift),0 0 0 1px var(--line-2)`). Painted as edges, never as
    /// spread shadows: a renderer paints a shadow under the whole box,
    /// which the tint would let through, where CSS paints it outside.
    fn outer_rings(self) -> usize {
        match self {
            Glass::Composer => 1,
            Glass::Pill | Glass::Menu => 2,
            Glass::Enter => 0,
        }
    }
}

/// A `HAIRLINE_W` ring in `ink`, just outside the box or (`inset`) just
/// inside it.
pub fn ring(ink: impl Into<Hsla>, inset: bool) -> BoxShadow {
    BoxShadow {
        inset,
        color: ink.into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(theme::HAIRLINE_W),
    }
}

/// A `glass` surface at `R_CARD`, filled, ringed and lifted as `glass`
/// is. The caller sizes, pads and places it like a `div`, and may round it
/// otherwise: the blur keeps to its corners.
pub fn glass(glass: Glass) -> GlassSurface {
    over(div().rounded(px(theme::R_CARD)), glass)
}

/// The floating surface (`components::floating_surface`: the UI type, a
/// column `S2` inside, its own cursor, over what it covers) as `glass`.
pub fn float(glass: Glass) -> GlassSurface {
    over(components::floating_surface(), glass)
}

fn over(surface: Div, glass: Glass) -> GlassSurface {
    GlassSurface {
        blur: glass.blur(),
        rings: glass.outer_rings(),
        div: surface.bg(glass.fill()).shadow(glass.shadow()),
    }
}

/// `glass`'s blur and tint alone, filling a surface that draws its own
/// ring: put it first, under the surface's content, and give the surface
/// no ground of its own.
pub fn backdrop(glass: Glass) -> GlassSurface {
    GlassSurface {
        blur: glass.blur(),
        rings: 0,
        div: div()
            .absolute()
            .inset_0()
            .rounded(px(theme::R_CARD))
            .bg(glass.fill()),
    }
}

/// A `div` that blurs what is painted behind its box before it paints,
/// and rings it after, outside its own clip.
pub struct GlassSurface {
    blur: f32,
    rings: usize,
    div: Div,
}

impl GlassSurface {
    /// Its corners, as its own style rounds them.
    fn corners(&mut self, window: &Window) -> Corners<Pixels> {
        let rem = window.rem_size();
        let radius = |radius: Option<gpui::AbsoluteLength>| {
            radius.map_or(px(0.), |radius| radius.to_pixels(rem))
        };
        let corners = self.div.style().corner_radii.clone();
        Corners {
            top_left: radius(corners.top_left),
            top_right: radius(corners.top_right),
            bottom_right: radius(corners.bottom_right),
            bottom_left: radius(corners.bottom_left),
        }
    }
}

impl Styled for GlassSurface {
    fn style(&mut self) -> &mut StyleRefinement {
        self.div.style()
    }
}

impl ParentElement for GlassSurface {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.div.extend(elements);
    }
}

impl InteractiveElement for GlassSurface {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.div.interactivity()
    }
}

impl IntoElement for GlassSurface {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for GlassSurface {
    type RequestLayoutState = <Div as Element>::RequestLayoutState;
    type PrepaintState = <Div as Element>::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        Element::id(&self.div)
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        self.div.source_location()
    }

    fn a11y_role(&self) -> Option<gpui::accesskit::Role> {
        self.div.a11y_role()
    }

    fn write_a11y_info(&self, node: &mut gpui::accesskit::Node) {
        self.div.write_a11y_info(node);
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.div.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.div
            .prepaint(id, inspector_id, bounds, layout, window, cx)
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        // Under the surface's own opacity, as the tint it paints between.
        let corners = self.corners(window);
        let opacity = self.div.style().opacity;
        window.with_element_opacity(opacity, |window| {
            window.paint_backdrop_blur(bounds, corners, px(self.blur));
        });
        self.div
            .paint(id, inspector_id, bounds, layout, prepaint, window, cx);
        let edge = px(theme::HAIRLINE_W);
        let ring = gpui::quad(
            bounds.dilate(edge),
            corners.map(|radius| *radius + edge),
            gpui::transparent_black(),
            edge,
            theme::LINE_2,
            gpui::BorderStyle::Solid,
        );
        window.with_element_opacity(opacity, |window| {
            for _ in 0..self.rings {
                window.paint_quad(ring.clone());
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use gpui::Fill;

    use super::*;

    /// The prototype's glass: `FLOAT` kept at 72, 82 or 88% over a 14px
    /// blur, and the launch screen's Enter at 6% ink over 6px.
    #[test]
    fn each_glass_keeps_its_tint_over_its_blur() {
        for (kind, fill, blur) in [
            (Glass::Composer, theme::mix(theme::FLOAT, 0.72), 14.),
            (Glass::Pill, theme::mix(theme::FLOAT, 0.82), 14.),
            (Glass::Menu, theme::mix(theme::FLOAT, 0.88), 14.),
            (Glass::Enter, theme::mix(theme::INK, 0.06), 6.),
        ] {
            assert_eq!(kind.fill_over(true), fill, "{kind:?}");
            let mut surface = glass(kind);
            assert_eq!(surface.style().background, Some(Fill::from(kind.fill())), "{kind:?}");
            assert_eq!(surface.blur, blur, "{kind:?}");
        }
    }

    /// Where nothing blurs, what floats over text hides it; the Composer
    /// still shows a draft's art.
    #[test]
    fn glass_over_text_covers_it_where_nothing_blurs() {
        for kind in [Glass::Pill, Glass::Menu] {
            assert_eq!(kind.fill_over(false), theme::Paint::solid(theme::FLOAT), "{kind:?}");
        }
        assert_eq!(Glass::Composer.fill_over(false), theme::FLOAT_GLASS);
        assert_eq!(Glass::Enter.fill_over(false), theme::GLASS);
    }

    /// `var(--lift),0 0 0 1px var(--line-2)`: the floats cast the lift's
    /// drop and wear its ring and one of their own as edges, none under the
    /// tint; the Composer its ring alone, Enter its ring inside.
    #[test]
    fn floating_glass_casts_the_drop_and_wears_two_rings() {
        for kind in [Glass::Pill, Glass::Menu] {
            assert_eq!(kind.shadow(), components::float_shadow(), "{kind:?}");
            assert_eq!(glass(kind).rings, 2, "{kind:?}");
        }
        assert_eq!(Glass::Composer.shadow(), Vec::new());
        assert_eq!(glass(Glass::Composer).rings, 1);
        assert!(Glass::Enter.shadow()[0].inset);
        assert_eq!(glass(Glass::Enter).rings, 0);
        assert_eq!(backdrop(Glass::Menu).rings, 0);
    }
}
