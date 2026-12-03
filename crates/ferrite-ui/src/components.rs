//! Ferrite's shared primitives: the one way render code opens a text run,
//! lays a plane or a floating surface, draws a status mark or a shortcut,
//! builds a control or a menu row, and runs the few loops the terminal
//! grammar allows (the working mark, the shimmer, the caret
//! blink). Longbridge owns the control mechanics; `theme.rs`
//! is the only token source.
//!
//! Frozen after the foundation (F3): a package that needs something new
//! builds it privately and asks for a promotion. A bug fix comes with a
//! failing test first. Styles are asserted as data in `tests` below.

use std::ops::Range;
use std::time::Duration;

use gpui::component::button::{Button, ButtonVariants};
use gpui::component::{FocusableExt, Sizable};
use gpui::prelude::*;
use gpui::{
    div, point, px, rgb, AnyElement, App, BoxShadow, Div, ElementId, FontFeatures,
    HighlightStyle, Hsla, SharedString, StyleRefinement, Window,
};

use crate::icons;
use crate::motion;
use crate::theme;

/// A compact, neutral button. Supply content with its own typography: the
/// kit sets its xsmall size (0.75rem) on the content, over anything set on
/// the button, and hover foregrounds would recolour an unset label.
pub fn button(id: impl Into<ElementId>) -> Button {
    Button::new(id)
        .ghost()
        .xsmall()
        .tab_stop(false)
        .focus_ring(false)
        .border_0()
        .focus_visible(control_focus)
        .rounded(px(theme::R_CTL))
        .font_family(theme::FONT_UI)
        .cursor_pointer()
}

/// Keyboard focus, the one recipe: a `HAIRLINE_W` (1px) inset
/// `PRIMARY_RING` outline. It survives hover's border/background refinements
/// and stays inside clipped forms without taking any layout space, so a
/// control never swaps a border to say it has focus.
pub fn control_focus(style: StyleRefinement) -> StyleRefinement {
    focus_outline(style, theme::PRIMARY_RING.into())
}

fn focus_outline(style: StyleRefinement, ink: Hsla) -> StyleRefinement {
    style.shadow(vec![BoxShadow {
        inset: true,
        color: ink,
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(theme::HAIRLINE_W),
    }])
}

/// `control_focus` on an element whose focus is a state the caller tracks
/// (tab resting on a band chip, an editing field), not the element's own.
pub fn focused<E: Styled>(mut element: E, focused: bool) -> E {
    if focused {
        let ring = control_focus(StyleRefinement::default());
        element.style().refine(&ring);
    }
    element
}

/// One hover blend for a kit `Button` (rule 2.10.2): its ground blends
/// `rest → hover` over `motion::HOVER_FADE` under a key derived from its
/// id, the kit's own hover is held at that ground
/// (`pointer::button_variant`) so it never snaps over the blend, the press
/// lands at once on `press`, and the button squishes to
/// `MOTION_BUTTON_PRESS` while it is down (`motion::pressable`). The caller
/// sets no ground of its own after it.
pub fn faded_button(
    id: impl Into<ElementId>,
    rest: Hsla,
    hover: Hsla,
    press: Hsla,
    ink: Hsla,
    cx: &App,
) -> Button {
    let id = id.into();
    let key = crate::pointer::hover_key(&id);
    let ground = motion::hover_blend(&key, rest, hover);
    let button = blended(id, ground, press, ink, cx).on_hover(motion::hover_listener(key.clone()));
    motion::pressable(button, key, theme::MOTION_BUTTON_PRESS)
}

/// A kit `Button` on `ground` (a blend read under its hover key), the kit's
/// hover held there, pressed `press`, inked `ink`. The ground is also the
/// caller-layer style: the kit draws a custom variant's rest a fifth toward
/// transparent, and replays this layer in its selected state, so the
/// blended face is exactly what shows. A clear ground paints nothing.
pub(crate) fn blended(id: ElementId, ground: Hsla, press: Hsla, ink: Hsla, cx: &App) -> Button {
    button(id)
        .custom(crate::pointer::button_variant(ground, ink, press, cx))
        .when(ground.a > 0.0, |button| button.bg(ground))
}

/// What a text button is: the prototype's `.btn` (`Plain`: glass, a faint
/// tint in a hairline), `.btn.pri` (`Primary`: both stronger) and
/// `.btn.quiet` (`Quiet`: its words alone, `TEXT_2`, nothing under the
/// pointer); and, from the same tokens, `Danger` for a verb that destroys
/// (the failed turn's tint and hairline, its words `DANGER`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    Plain,
    Primary,
    Quiet,
    Danger,
}

/// A text button's fill and hairline at rest and under the pointer, and
/// its ink.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ButtonFace {
    fill: theme::Paint,
    fill_hover: theme::Paint,
    ring: theme::Paint,
    ring_hover: theme::Paint,
    ink: u32,
}

impl ButtonKind {
    /// Its words' ink at rest.
    pub fn ink(self) -> u32 {
        self.face().ink
    }

    fn face(self) -> ButtonFace {
        use theme::*;
        match self {
            ButtonKind::Plain => ButtonFace {
                fill: CONTROL,
                fill_hover: CONTROL_HOVER,
                ring: LINE_2,
                ring_hover: CONTROL_RING_HOVER,
                ink: TEXT,
            },
            ButtonKind::Primary => ButtonFace {
                fill: PRIMARY,
                fill_hover: PRIMARY_HOVER,
                ring: PRIMARY_RING,
                ring_hover: PRIMARY_RING_HOVER,
                ink: TEXT,
            },
            ButtonKind::Quiet => ButtonFace {
                fill: TRANSPARENT,
                fill_hover: TRANSPARENT,
                ring: TRANSPARENT,
                ring_hover: TRANSPARENT,
                ink: TEXT_2,
            },
            ButtonKind::Danger => ButtonFace {
                fill: FAIL_STRIP,
                fill_hover: FAIL_STRIP_HOVER,
                ring: FAIL_STRIP_RING,
                ring_hover: FAIL_STRIP_RING,
                ink: DANGER,
            },
        }
    }
}

/// A 1px hairline inside the box (`box-shadow: inset 0 0 0 1px`): it takes
/// no layout, so a control's size is its own.
pub fn inset_ring(ink: impl Into<Hsla>) -> Vec<BoxShadow> {
    vec![BoxShadow {
        inset: true,
        color: ink.into(),
        offset: point(px(0.), px(0.)),
        blur_radius: px(0.),
        spread_radius: px(theme::HAIRLINE_W),
    }]
}

/// The one text button, the prototype's `.btn`: `CTL` high, `S4` either
/// side, its parts `S3` apart, `R_CTL`, Inter `T_SM`/`W_LABEL`, drawn as
/// `kind` says. Under the pointer its fill and hairline brighten over
/// `MOTION_BUTTON_HOVER`; pressed it squishes to `MOTION_BUTTON_PRESS`.
/// `label` is its content: words, or `led` words. Disabled, it keeps its
/// rest face in `TEXT_3` and answers nothing. A tab stop with the focus
/// ring; the caller adds the press and a tooltip.
pub fn text_button(
    id: impl Into<ElementId>,
    kind: ButtonKind,
    label: impl IntoElement,
    disabled: bool,
    cx: &App,
) -> Button {
    text_button_face(id, kind, disabled, cx).child(
        div()
            .flex()
            .items_center()
            .gap(px(theme::S3))
            .whitespace_nowrap()
            .text_size(px(theme::T_SM))
            .child(label),
    )
}

/// `text_button` with no content yet: for content of the caller's own (a
/// label and its key caps), laid in a row of its own.
pub fn text_button_face(
    id: impl Into<ElementId>,
    kind: ButtonKind,
    disabled: bool,
    cx: &App,
) -> Button {
    use gpui::component::Disableable;
    let id = id.into();
    let key = crate::pointer::hover_key(&id);
    let face = kind.face();
    let t = if disabled { 0.0 } else { motion::hover_t(&key) };
    let fill = motion::mix(face.fill.into(), face.fill_hover.into(), t);
    let ring = motion::mix(face.ring.into(), face.ring_hover.into(), t);
    let ink = rgb(if disabled { theme::TEXT_3 } else { face.ink });
    let button = blended(id, fill, fill, ink.into(), cx)
        .tab_stop(!disabled)
        .disabled(disabled)
        .flex_shrink_0()
        .h(px(theme::CTL))
        .px(px(theme::S4))
        .when(ring.a > 0.0, |button| button.shadow(inset_ring(ring)))
        .text_size(px(theme::T_SM))
        .font_weight(theme::W_LABEL)
        .text_color(ink);
    if disabled {
        button.cursor_default()
    } else {
        let button = button.on_hover(motion::hover_listener(key.clone()));
        motion::pressable(button, key, theme::MOTION_BUTTON_PRESS)
    }
}

/// Words led by an `ICON_SM` glyph (the prototype's `I(…, 'sm')`), both
/// in `ink` (the button's, `ButtonKind::ink`): a text button's content
/// when it carries a mark (`+ New task`).
pub fn led(glyph: &'static str, label: impl Into<SharedString>, ink: u32) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(theme::S3))
        .child(icons::icon(glyph, theme::ICON_SM, ink))
        .child(label.into())
}

/// A text tooltip on a faded kit `Button`, in the floating vocabulary
/// (`menu::tooltip`). The kit's own `tooltip` rides an `on_hover` listener,
/// and an element carries one: the blend's. This one is gpui's own.
pub trait Tip: Sized {
    fn tip(self, text: impl Into<SharedString>) -> Self;
    /// `tip`, but none while the popup the control opens is up: the
    /// tooltip would be drawn over it.
    fn tip_unless_open(self, open: bool, text: impl Into<SharedString>) -> Self {
        if open { self } else { self.tip(text) }
    }
    /// The verb and its key (`menu::tooltip_with_key`): `Open agent ⏎`.
    fn tip_with_key(self, label: impl Into<SharedString>, key: Option<String>) -> Self;
}

impl Tip for gpui::Stateful<Div> {
    fn tip(self, text: impl Into<SharedString>) -> Self {
        self.tooltip(crate::menu::tooltip(text))
    }

    fn tip_with_key(self, label: impl Into<SharedString>, key: Option<String>) -> Self {
        self.tooltip(crate::menu::tooltip_with_key(label, key))
    }
}

impl Tip for Button {
    fn tip(mut self, text: impl Into<SharedString>) -> Self {
        self.interactivity().tooltip(crate::menu::tooltip(text));
        self
    }

    fn tip_with_key(mut self, label: impl Into<SharedString>, key: Option<String>) -> Self {
        self.interactivity()
            .tooltip(crate::menu::tooltip_with_key(label, key));
        self
    }
}

/// A control that opens a menu, as a macOS pull-down does: `press` runs as
/// the pointer goes down on it and from Enter or Space when it has focus,
/// and the same press shuts the menu again. While `open` it wears
/// `CONTROL_HOVER`, as the Composer's chips do under their menus, and
/// has no tooltip, which would be drawn over the menu; shut, `tip` gives it
/// one. `record` gets its bounds as laid out, for the menu to hang from.
pub trait MenuButton: Styled + InteractiveElement + ParentElement + Sized {
    fn menu_button(
        self,
        open: bool,
        tip: impl FnOnce(Self) -> Self,
        record: impl FnOnce(gpui::Bounds<gpui::Pixels>, &mut Window, &mut App) + 'static,
        press: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self;
}

type MenuPress = std::rc::Rc<dyn Fn(&mut Window, &mut App)>;

fn menu_face<E: Styled + InteractiveElement + ParentElement>(
    face: E,
    open: bool,
    tip: impl FnOnce(E) -> E,
    record: impl FnOnce(gpui::Bounds<gpui::Pixels>, &mut Window, &mut App) + 'static,
    press: MenuPress,
) -> E {
    let face = if open {
        face.bg(theme::CONTROL_HOVER)
    } else {
        tip(face)
    };
    let mut face = on_bounds(face, record);
    face.interactivity()
        .on_mouse_down(gpui::MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            press(window, cx)
        });
    face
}

/// The release that ends a pointer's press is the press's, not a click
/// for whatever lies under the control.
fn keyed_press(press: MenuPress) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
    move |event, window, cx| {
        cx.stop_propagation();
        if let gpui::ClickEvent::Keyboard(_) = event {
            press(window, cx);
        }
    }
}

impl MenuButton for Button {
    fn menu_button(
        self,
        open: bool,
        tip: impl FnOnce(Self) -> Self,
        record: impl FnOnce(gpui::Bounds<gpui::Pixels>, &mut Window, &mut App) + 'static,
        press: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        let press: MenuPress = std::rc::Rc::new(press);
        menu_face(self, open, tip, record, press.clone()).on_click(keyed_press(press))
    }
}

impl MenuButton for gpui::Stateful<Div> {
    fn menu_button(
        self,
        open: bool,
        tip: impl FnOnce(Self) -> Self,
        record: impl FnOnce(gpui::Bounds<gpui::Pixels>, &mut Window, &mut App) + 'static,
        press: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        let press: MenuPress = std::rc::Rc::new(press);
        menu_face(self, open, tip, record, press.clone()).on_click(keyed_press(press))
    }
}

/// A menu button as the window has it this frame, for a view that draws
/// the button and leaves its menu to the window (ADR 0043): whether its
/// menu is up from it, and where its bounds go for the menu to hang from.
pub struct MenuDoor {
    up: bool,
    record: Box<dyn FnOnce(gpui::Bounds<gpui::Pixels>, &mut Window, &mut App)>,
}

impl MenuDoor {
    pub fn new(
        up: bool,
        record: impl FnOnce(gpui::Bounds<gpui::Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            up,
            record: Box::new(record),
        }
    }

    /// `face` as the button: `press` asks for its menu, or to shut it, and
    /// `tip` is its tooltip while the menu is shut.
    pub fn button<F: MenuButton>(
        self,
        face: F,
        tip: impl Into<SharedString>,
        press: impl Fn(&mut Window, &mut App) + 'static,
    ) -> F {
        let tip = tip.into();
        self.dressed(
            face,
            move |mut face| {
                face.interactivity().tooltip(crate::menu::tooltip(tip));
                face
            },
            press,
        )
    }

    /// `button`, with `tip` dressing the face while its menu is shut: a
    /// surface whose tooltips are its own (the nav's).
    pub fn dressed<F: MenuButton>(
        self,
        face: F,
        tip: impl FnOnce(F) -> F,
        press: impl Fn(&mut Window, &mut App) + 'static,
    ) -> F {
        face.menu_button(self.up, tip, self.record, press)
    }

    /// Whether its menu is up from it: for a face that draws its own open
    /// look (`hung`).
    pub fn up(&self) -> bool {
        self.up
    }

    /// `face` as it is, its bounds recorded for the menu to hang from: a
    /// face that draws its own open look and takes its own press, as the
    /// Composer's chips do.
    pub fn hung<E: ParentElement>(self, face: E) -> E {
        on_bounds(face, self.record)
    }
}

/// A Surface's own row of tools under the Panel's head: `SURFACE_BAR_H`
/// tall, a hairline under it.
pub fn surface_bar() -> Div {
    use theme::*;
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(S2))
        .h(px(SURFACE_BAR_H))
        .px(px(S4))
        .border_b(px(HAIRLINE_W))
        .border_color(LINE)
}

/// A row's context menu, as a right click opens one on macOS: `press` runs
/// as the right button goes down, given where, and the press goes no
/// further, so a row under it opens no menu of its own.
pub trait ContextPress: InteractiveElement + Sized {
    fn context_press(
        mut self,
        press: impl Fn(gpui::Point<gpui::Pixels>, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.interactivity()
            .on_mouse_down(gpui::MouseButton::Right, move |event, window, cx| {
                cx.stop_propagation();
                press(event.position, window, cx)
            });
        self
    }
}

impl<E: InteractiveElement> ContextPress for E {}

/// The confirming action with content of the caller's own:
/// `text_button_face` at `ButtonKind::Primary`.
pub fn primary_button(id: impl Into<ElementId>, disabled: bool, cx: &App) -> Button {
    text_button_face(id, ButtonKind::Primary, disabled, cx)
}

// ------------------------------------------------------------------- type

/// A line of the grid: `FONT_UI` · `T_MD` 14 on `LH_LG` 20 · `TEXT`.
pub fn text_ui() -> Div {
    div()
        .font_family(theme::FONT_UI)
        .text_size(px(theme::T_MD))
        .line_height(px(theme::LH_LG))
        .text_color(rgb(theme::TEXT))
}

/// Metadata: the same grid line in `TEXT_2` (one size per surface:
/// metadata is ink, not a smaller size).
pub fn text_meta() -> Div {
    div()
        .font_family(theme::FONT_UI)
        .text_size(px(theme::T_MD))
        .line_height(px(theme::LH_LG))
        .text_color(rgb(theme::TEXT_2))
}

/// A group's title inside a surface, the prototype's `.sheet h3`: 13/500
/// `TEXT` on 16, written as-is (terminal case, no rule), `S4` above what
/// it heads.
pub fn section_label(text: impl Into<SharedString>) -> Div {
    text_ui()
        .line_height(px(theme::LH_MD))
        .font_weight(theme::W_LABEL)
        .pb(px(theme::S4))
        .child(text.into())
}

/// Mono words in exactly their run's width (`run_width`: `chars × CH` at
/// the UI size, to the layout unit), as the browser lays a span of them.
pub fn cells(text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    div()
        .flex_shrink_0()
        .w(px(run_width(&text)))
        .whitespace_nowrap()
        .child(text)
}

/// `text`'s width on the UI grid: one `CH` a character.
pub fn cells_width(text: &str) -> f32 {
    text.chars().count() as f32 * theme::CH
}

/// `text`'s width as one run, as the browser holds it: its cells, rounded
/// up to the layout unit (1/64px) a measured run takes.
pub fn run_width(text: &str) -> f32 {
    (cells_width(text) * 64.0).ceil() / 64.0
}

/// Tabular figures, so a ticking count or a column of numbers never shifts.
pub fn tabular<E: Styled>(mut element: E) -> E {
    element.text_style().font_features =
        Some(FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])));
    element
}

fn layer(color: theme::Paint, y: f32, blur: f32, spread: f32) -> BoxShadow {
    BoxShadow {
        inset: false,
        color: color.into(),
        offset: point(px(0.), px(y)),
        blur_radius: px(blur),
        spread_radius: px(spread),
    }
}

/// An edge fade, `EDGE_FADE` tall, in `fill` — the surface it lies on:
/// solid over its first half (a line's cap height, so a row cut at the edge
/// is hidden, not dimmed), then easing out: held near-solid
/// (`EDGE_FADE_KNEE`) over the next quarter, where the rest of a cut line
/// falls, and gone by the far edge. gpui's gradient has two stops, so the
/// ease is two of them stacked. `rising` runs it up from the foot. It
/// answers no pointer; the caller lays it absolute over the scroller's
/// edge.
pub fn edge_fade(fill: Hsla, rising: bool) -> Div {
    let height = theme::EDGE_FADE;
    let at = |a: f32| Hsla { a, ..fill };
    let angle = if rising { 0. } else { 180. };
    let quarter = (height / 4.).round();
    let hold = div().w_full().h(px(2. * quarter)).bg(fill);
    let knee = div().w_full().h(px(quarter)).bg(gpui::linear_gradient(
        angle,
        gpui::linear_color_stop(at(1.), 0.),
        gpui::linear_color_stop(at(theme::EDGE_FADE_KNEE), 1.),
    ));
    let ease = div().w_full().flex_1().bg(gpui::linear_gradient(
        angle,
        gpui::linear_color_stop(at(theme::EDGE_FADE_KNEE), 0.),
        gpui::linear_color_stop(at(0.), 1.),
    ));
    let fade = div().flex().flex_col().w_full().h(px(height));
    if rising {
        fade.child(ease).child(knee).child(hold)
    } else {
        fade.child(hold).child(knee).child(ease)
    }
}

/// A fade `height` tall into `fill`, its alpha at each `(at, alpha)` stop
/// (fractions from the edge, the edge's first) and linear between: a CSS
/// many-stop mask, which gpui's two-stop gradients draw as a stack (T3's
/// `topbar-scroll-fade`; its scroll areas' linear
/// fade). `rising` runs it up from the foot. It answers no pointer; the
/// caller lays it absolute over the scroller's edge.
pub fn fade(fill: Hsla, rising: bool, height: f32, stops: &[(f32, f32)]) -> Div {
    let at = |a: f32| Hsla {
        a: fill.a * a,
        ..fill
    };
    let angle = if rising { 0. } else { 180. };
    let mut pieces: Vec<Div> = stops
        .windows(2)
        .map(|pair| {
            let ((x0, a0), (x1, a1)) = (pair[0], pair[1]);
            div().w_full().h(px(height * (x1 - x0))).bg(gpui::linear_gradient(
                angle,
                gpui::linear_color_stop(at(a0), 0.),
                gpui::linear_color_stop(at(a1), 1.),
            ))
        })
        .collect();
    if rising {
        pieces.reverse();
    }
    div().flex().flex_col().w_full().h(px(height)).children(pieces)
}

/// `shadow` with its ink scaled by `k` (0..1): a floating surface's shadow
/// while it fades in or out (`motion::float_in`).
pub fn shadow_faded(shadow: Vec<BoxShadow>, k: f32) -> Vec<BoxShadow> {
    shadow
        .into_iter()
        .map(|layer| BoxShadow {
            color: layer.color.opacity(k.clamp(0.0, 1.0)),
            ..layer
        })
        .collect()
}

/// The prototype's `--lift`, every floating surface's edge and cast: the
/// drop (`0 16px 40px -12px`, gpui's blur being half a CSS blur) and a 1px
/// `LINE_2` ring just outside the box, the ring painted over the drop as
/// CSS lists it first.
pub fn lift() -> Vec<BoxShadow> {
    vec![drop_shadow(), layer(theme::LINE_2, 0., 0., theme::HAIRLINE_W)]
}

/// A glass float's edge, the prototype's `var(--lift), 0 0 0 1px
/// var(--line-2)`: the lift with a second `LINE_2` ring over its own, so
/// the pills, the cite popover, the details card and the find bar read a
/// brighter edge than a menu.
pub fn glass_lift() -> Vec<BoxShadow> {
    let mut shadow = lift();
    shadow.push(layer(theme::LINE_2, 0., 0., theme::HAIRLINE_W));
    shadow
}

/// The lift's drop alone, for a surface that draws its edge as a border of
/// its own (the transcript's pills, until they are glass).
pub fn float_shadow() -> Vec<BoxShadow> {
    vec![drop_shadow()]
}

fn drop_shadow() -> BoxShadow {
    layer(theme::LIFT, theme::LIFT_Y, theme::LIFT_BLUR / 2.0, theme::LIFT_SPREAD)
}

/// How much of `FLOAT` a glass surface keeps (the prototype's
/// `color-mix(var(--float) N%, transparent)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Glass {
    /// 72%: the Composer on New thread and the empty board.
    Composer,
    /// 82%: the Cite and Scroll-to-end pills and the cite popover.
    Pill,
    /// 88%: the Composer's `/`, `@` and `$` menus, the details card and the
    /// find bar.
    Menu,
}

impl Glass {
    pub fn fill(self) -> theme::Paint {
        match self {
            Glass::Composer => theme::FLOAT_GLASS,
            Glass::Pill => theme::FLOAT_PILL,
            Glass::Menu => theme::FLOAT_MENU,
        }
    }

    /// Its edge: the Composer's the `lift`, a float's the `glass_lift`.
    pub fn edge(self) -> Vec<BoxShadow> {
        match self {
            Glass::Composer => lift(),
            Glass::Pill | Glass::Menu => glass_lift(),
        }
    }
}

/// A glass surface (README: "controls are glass"): `FLOAT` at `tint` and
/// its edge (`Glass::edge`), at `R_CARD`. The prototype frosts what lies
/// behind it (`backdrop-filter: blur(14px)`); that blur is the one thing
/// not drawn yet, and this is the one place it goes. The caller sizes,
/// pads and places it.
pub fn glass(tint: Glass) -> Div {
    div().rounded(px(theme::R_CARD)).bg(tint.fill()).shadow(tint.edge())
}

/// **The outer ring**: a 1px ring in `ink` just outside its parent's box of
/// `radius` (the mockups' `box-shadow: 0 0 0 1px`), an overlay
/// `HAIRLINE_W` past every edge, rounded to match. It takes no layout and
/// no pointer, so the box keeps its size and a state change moves nothing.
/// The parent is `relative` and does not clip. A Pane's card
/// (`pane::card_ring`), the Solo and the compact Composer wear it.
pub fn outer_ring(radius: f32, ink: impl Into<Hsla>) -> Div {
    let out = px(-theme::HAIRLINE_W);
    div()
        .absolute()
        .top(out)
        .left(out)
        .right(out)
        .bottom(out)
        .rounded(px(radius + theme::HAIRLINE_W))
        .border_1()
        .border_color(ink.into())
}

/// The floating surface, the prototype's `.pop` (menu, picker, popover,
/// card, toast): `FLOAT`, `R_CARD`, the `lift`, `S2` inside, the UI type.
/// It occludes what it covers and owns its cursor. The caller states its
/// width and position.
pub fn floating_surface() -> Div {
    float_ground().cursor_default().occlude()
}

/// The floating surface's look alone, answering no pointer: a float on its
/// way out (a toast fading away) must not hold a hit area it no longer
/// stands behind.
pub fn float_ground() -> Div {
    text_ui()
        .flex()
        .flex_col()
        .p(px(theme::S2))
        .rounded(px(theme::R_CARD))
        .bg(rgb(theme::FLOAT))
        .shadow(lift())
}

/// The modal veil: covers its parent, takes every press, centres its child.
pub fn veil() -> Div {
    veil_frame().occlude().bg(theme::VEIL)
}

/// The veil's box alone — covering its parent, centring its child — with no
/// ground and no hit area: where a sheet that went fades out
/// (`motion::veil_out`), letting presses through.
pub fn veil_frame() -> Div {
    div()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
}

// ------------------------------------------------------------- the line

/// Where the browser paints a box edge at `x` (a layout position in
/// logical pixels): on the whole pixel, half up — what Ferrite's gpui does
/// with every laid-out box (vendor/gpui-pre, "Pixel snapping"), for edges a
/// custom element paints itself.
pub fn css_px(x: f32) -> f32 {
    (x + 0.5).floor()
}

// ------------------------------------------------------------------ marks

/// A glyph set as the prototype's browser sets it: text, in the line's
/// face, size and weight, on the line's baseline, the platform's font
/// fallback supplying what Geist Mono lacks — on macOS Menlo for
/// `❯ ◆ ✓ ✗ ▾ ▸ ⌘ ⌥ ⌃ ✢ ✳ ✶ ✻ ✽`, STIX Two Math for `⏵ ⏸`. It starts
/// where its cell does; its advance is its face's.
pub fn glyph(text: impl Into<SharedString>, ink: u32) -> Div {
    div()
        .flex_shrink_0()
        .whitespace_nowrap()
        .text_color(rgb(ink))
        .child(text.into())
}

// ------------------------------------------------------------------ loops
//
// The few loops the terminal grammar allows. Each rides the
// shared pulse clock (`motion::loop_phase`: one timer on a ~30fps grid for
// the whole window, parked when nothing loops), declaring how its picture
// moves so the view that paints it is drawn only when it changes, and holds
// a static end state under reduced motion that says the same thing.

pub use loops::*;

/// The loops (see the section note above): re-exported, so callers name
/// `components::working_mark` and friends.
mod loops {
    use super::*;

    /// Which of `frames` a loop shows at `phase` [0, 1) of its turn: the
    /// cadence's own count, so the frame drawn and the step the pulse clock
    /// wakes for never disagree.
    pub fn frame_at(phase: f32, frames: usize) -> usize {
        ferrite_core::cadence::frame_at(phase, frames)
    }

    /// The app's one running glyph: four white orbs
    /// swapping corners in pairs (`working_mark`). It marks
    /// a working Thread (the nav, Pane heads, subagent tabs), the working
    /// line, a plan's current step and a running check, so a board of them
    /// shares one clock.
    pub use crate::working_mark::working_mark;

    /// The colour a shine crests at over `base`: over `TEXT_2`, T3's
    /// foreground (`TEXT`); another ink lifted toward white by
    /// `SHIMMER_LIFT`.
    pub fn shimmer_crest(base: u32) -> Hsla {
        if base == theme::TEXT_2 {
            rgb(theme::TEXT).into()
        } else {
            motion::mix(rgb(base).into(), rgb(theme::INK).into(), theme::SHIMMER_LIFT)
        }
    }

    /// T3 Code's two live shines.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Shine {
        /// `live-tool-shine`, a running call's label: a `SHIMMER_BAND`-wide
        /// band, linear up to its crest at the middle and down again, from a
        /// band before the run to its end.
        Tool,
        /// `ActivityShimmerOverlay`, the Thinking and compacting rows: a
        /// softer window (T3's mask stops), from a band before the run to a
        /// band past it.
        Activity,
    }

    /// How far toward its crest `shine` lifts the ink `x` px into a run
    /// `width` px wide, at step `step` of `SHIMMER_STEPS`. 0 outside the
    /// window.
    pub fn shine_lift(shine: Shine, x: f32, width: f32, step: usize) -> f32 {
        let band = theme::SHIMMER_BAND;
        let t = (step % theme::SHIMMER_STEPS) as f32 / theme::SHIMMER_STEPS as f32;
        let (travel, profile): (f32, &[(f32, f32)]) = match shine {
            Shine::Tool => (width + band, &[(0., 0.), (0.5, 1.), (1., 0.)]),
            Shine::Activity => (
                width + 2. * band,
                &[
                    (0., 0.),
                    (0.15, 0.12),
                    (0.35, 0.55),
                    (0.5, 1.),
                    (0.65, 0.55),
                    (0.85, 0.12),
                    (1., 0.),
                ],
            ),
        };
        let at = (x - (-band + t * travel)) / band;
        profile
            .windows(2)
            .find(|pair| (pair[0].0..=pair[1].0).contains(&at))
            .map_or(0., |pair| {
                let ((x0, y0), (x1, y1)) = (pair[0], pair[1]);
                y0 + (y1 - y0) * (at - x0) / (x1 - x0)
            })
    }

    /// A running call's live label (`Shine::Tool`): `text` in
    /// `base` under `shimmer_crest(base)`, its ink graded per device column
    /// as the browser's text-clipped gradient grades it (`ShimmerText`), the
    /// window stepping across every `MOTION_SHIMMER_MS` in `SHIMMER_STEPS`
    /// steps, the view drawn only on a step. One run, so nothing reflows;
    /// one line that truncates at its end. Any live row in sight wears it;
    /// out of sight it is not drawn, so it waits; under reduced motion it
    /// is plain `base`. The caller sets the face, size and line height.
    pub fn shimmer(text: impl Into<SharedString>, base: u32) -> AnyElement {
        shine(text, base, Shine::Tool)
    }

    /// [`shimmer`] in either of T3's shines.
    pub fn shine(text: impl Into<SharedString>, base: u32, shine: Shine) -> AnyElement {
        let shimmer = Shimmer {
            text: text.into(),
            base,
            shine,
        };
        crate::loops_overlay::hosted(move || shimmer.clone().into_any_element()).into_any_element()
    }

    #[derive(IntoElement, Clone)]
    struct Shimmer {
        text: SharedString,
        base: u32,
        shine: Shine,
    }

    impl RenderOnce for Shimmer {
        fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
            let base: Hsla = rgb(self.base).into();
            let lit = (!motion::reduced_motion(cx)).then(|| {
                let turn = Duration::from_millis(theme::MOTION_SHIMMER_MS);
                let steps = motion::Motion::Frames(theme::SHIMMER_STEPS);
                let phase = motion::css_phase(turn, steps, window.current_view(), cx);
                Lit {
                    step: frame_at(phase, theme::SHIMMER_STEPS),
                    crest: shimmer_crest(self.base),
                    shine: self.shine,
                }
            });
            div()
                .min_w_0()
                .truncate()
                .text_color(base)
                .debug_selector(|| "shimmer".into())
                .child(ShimmerText::new(self.text, base, lit))
        }
    }

    /// Where a shine stands, and what it crests at.
    #[derive(Clone, Copy)]
    struct Lit {
        step: usize,
        crest: Hsla,
        shine: Shine,
    }

    /// A run in `base`, or, while it shimmers, its glyphs painted a device
    /// column at a time in the gradient's ink there (a glyph's columns
    /// each take their own ink, as the browser's clipped gradient does).
    /// Either way the run is laid out by its `StyledText`, which truncates
    /// it with `…` to the line's width; the shimmer paints that same
    /// shaped line, so a narrow Pane cuts it where the still run is cut.
    struct ShimmerText {
        base: Hsla,
        /// Where the shine stands; `None` holds the run still.
        lit: Option<Lit>,
        child: AnyElement,
        layout: gpui::TextLayout,
    }

    #[cfg(test)]
    thread_local! {
        /// The text the shimmer last painted lit.
        pub(super) static SHIMMER_PAINTED: std::cell::RefCell<Option<String>> =
            const { std::cell::RefCell::new(None) };
    }

    impl ShimmerText {
        fn new(text: SharedString, base: Hsla, lit: Option<Lit>) -> Self {
            let text = gpui::StyledText::new(text);
            let layout = text.layout().clone();
            Self {
                base,
                lit,
                child: text.into_any_element(),
                layout,
            }
        }
    }

    impl IntoElement for ShimmerText {
        type Element = Self;

        fn into_element(self) -> Self::Element {
            self
        }
    }

    impl gpui::Element for ShimmerText {
        type RequestLayoutState = ();
        type PrepaintState = ();

        fn id(&self) -> Option<ElementId> {
            None
        }

        fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
            None
        }

        fn request_layout(
            &mut self,
            _: Option<&gpui::GlobalElementId>,
            _: Option<&gpui::InspectorElementId>,
            window: &mut Window,
            cx: &mut App,
        ) -> (gpui::LayoutId, ()) {
            (self.child.request_layout(window, cx), ())
        }

        fn prepaint(
            &mut self,
            _: Option<&gpui::GlobalElementId>,
            _: Option<&gpui::InspectorElementId>,
            _: gpui::Bounds<gpui::Pixels>,
            _: &mut (),
            window: &mut Window,
            cx: &mut App,
        ) {
            self.child.prepaint(window, cx);
        }

        fn paint(
            &mut self,
            _: Option<&gpui::GlobalElementId>,
            _: Option<&gpui::InspectorElementId>,
            bounds: gpui::Bounds<gpui::Pixels>,
            _: &mut (),
            _: &mut (),
            window: &mut Window,
            cx: &mut App,
        ) {
            let Some(Lit { step, crest, shine }) = self.lit else {
                self.child.paint(window, cx);
                return;
            };
            // The line the run laid out as: truncated, `…` and all.
            let Some(line) = self
                .layout
                .line_layouts()
                .first()
                .map(|line| line.unwrapped_layout.clone())
            else {
                return;
            };
            #[cfg(test)]
            SHIMMER_PAINTED.with(|painted| painted.replace(Some(self.layout.text())));
            let size = line.font_size;
            let line_height = self.layout.line_height();
            let width = f32::from(line.width);
            if width <= 0.0 {
                return;
            }
            let scale = window.scale_factor();
            let left = f32::from(bounds.left());
            let right = f32::from(bounds.right()).min(left + width);
            let baseline =
                bounds.top() + (line_height - line.ascent - line.descent) / 2. + line.ascent;

            let glyphs: Vec<_> = line
                .runs
                .iter()
                .flat_map(|run| run.glyphs.iter().map(move |glyph| (run.font_id, glyph)))
                .collect();
            let advance = f32::from(size);
            let first = (left * scale).floor() as i32;
            let last = (right * scale).ceil() as i32;
            for column in first..last {
                let x0 = column as f32 / scale;
                let x1 = (column + 1) as f32 / scale;
                let lift = shine_lift(shine, (x0 + x1) / 2.0 - left, width, step);
                let ink = motion::mix(self.base, crest, lift);
                let mask = gpui::Bounds::from_corners(
                    gpui::point(px(x0), bounds.top()),
                    gpui::point(px(x1), bounds.bottom()),
                );
                window.with_content_mask(Some(gpui::ContentMask { bounds: mask }), |window| {
                    for (font_id, glyph) in &glyphs {
                        let at = left + f32::from(glyph.position.x);
                        if at > x1 || at + advance < x0 {
                            continue;
                        }
                        let _ = window.paint_glyph(
                            gpui::point(px(at), baseline),
                            *font_id,
                            glyph.id,
                            size,
                            ink,
                        );
                    }
                });
            }
        }
    }

    /// How `caret_blink` moves: two equal steps a turn, shown then hidden,
    /// so the pulse clock draws it twice a turn and nothing between.
    pub const CARET_STEPS: motion::Motion<'static> = motion::Motion::Frames(2);

    /// The caret's opacity at `phase` [0, 1) of `MOTION_CARET_BLINK_MS`: a
    /// hard blink, shown for the first half of the turn and hidden for the
    /// second, as both reference apps blink theirs.
    pub fn caret_blink(phase: f32) -> f32 {
        if frame_at(phase, 2) == 0 {
            1.0
        } else {
            0.0
        }
    }
}

/// Ferrite's mark as a flat watermark in its `body` ink: nothing is lit or
/// embossed. It takes no pointer.
pub fn embossed_mark(size: f32, body: u32) -> Div {
    div().relative().flex_shrink_0().size(px(size)).child(
        gpui::svg()
            .path(icons::FERRITE_MONO)
            .absolute()
            .left_0()
            .top_0()
            .size(px(size))
            .text_color(rgb(body)),
    )
}

/// A modifier's glyph as a key combination spells it: `cmd` ⌘, `shift` ⇧,
/// `alt` ⌥, `ctrl` ⌃. `None` for a key that is its own word.
pub fn key_glyph(part: &str) -> Option<char> {
    match part {
        "cmd" => Some('\u{2318}'),
        "shift" => Some('\u{21e7}'),
        "alt" => Some('\u{2325}'),
        "ctrl" => Some('\u{2303}'),
        _ => None,
    }
}

/// A key table's combination as `key_combo` draws it, in characters:
/// `cmd-shift-N` → `⌘⇧N`, `cmd shift N` → `⌘ ⇧ N`. What a reader sees and
/// what a test compares.
#[cfg(any(test, feature = "test-support"))]
pub fn key_glyphs(keys: &str) -> String {
    let glyph = |part: &str| key_glyph(part).map_or_else(|| part.to_string(), String::from);
    keys.split(' ')
        .map(|word| word.split('-').map(glyph).collect::<String>())
        .collect::<Vec<_>>()
        .join(" ")
}

/// One stroke of a key table's spelling, split into its parts: the
/// modifiers, then the key — `cmd-shift-P` → `cmd`, `shift`, `P`; `cmd--`
/// → `cmd`, `-` (the minus key is itself a dash).
pub fn chord_parts(stroke: &str) -> Vec<&str> {
    let (modifiers, key) = match stroke.strip_suffix("--") {
        Some(head) => (Some(head), "-"),
        None if stroke == "-" => (None, "-"),
        None => match stroke.rsplit_once('-') {
            Some((head, key)) => (Some(head), key),
            None => (None, stroke),
        },
    };
    let mut parts: Vec<&str> = modifiers
        .map(|head| head.split('-').filter(|part| !part.is_empty()).collect())
        .unwrap_or_default();
    parts.push(key);
    parts
}

/// A key combination as it is set, from a key table's spelling, in the
/// code face (keys are machine text, rule 6): one run of text, as the
/// prototype types it (`⌘⇧N`, `⌘D`) — `⌘` `⌥` `⌃` in the face the platform
/// falls back to (`glyph`), `⇧` and every key word (`⌫` `⏎` `⇥`, a letter)
/// Geist Mono's own. Parts joined by `-` sit tight, as a menu shortcut or a
/// tooltip reads (`cmd-F` → `⌘F`); strokes joined by spaces keep one code
/// space apart. The run names its modifier for the tests
/// ([`key_selector`]).
pub fn key_combo(keys: &str, ink: u32) -> Div {
    let selector = key_selector(keys);
    glyph(SharedString::from(chord_text(keys)), ink)
        .font_family(theme::FONT_CODE)
        .debug_selector(move || selector.into())
}

/// The name a [`key_combo`] of `keys` carries for the tests: the first of
/// `cmd`, `alt`, `ctrl`, `shift` it holds (`command-key`, `option-key`,
/// `control-key`, `shift-key`), else `key-combo`.
pub fn key_selector(keys: &str) -> &'static str {
    let text = chord_text(keys);
    if text.contains('\u{2318}') {
        "command-key"
    } else if text.contains('\u{2325}') {
        "option-key"
    } else if text.contains('\u{2303}') {
        "control-key"
    } else if text.contains('\u{21e7}') {
        "shift-key"
    } else {
        "key-combo"
    }
}

/// One key on its own cap, the prototype's `.cap`: the glyph in
/// `FONT_CODE`, or past the Latin set its subset holds in `FONT_KEYS`,
/// `T_2XS`/`W_LABEL` `TEXT_2` on `CAP`, `MARK` high and at least as wide,
/// `INSET_XS` either side, at `R_CAP`.
pub fn key_cap(key: impl Into<SharedString>) -> Div {
    let key = key.into();
    let latin = key
        .chars()
        .all(|glyph| glyph.is_ascii() || matches!(glyph, '\u{2191}' | '\u{2193}'));
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .min_w(px(theme::MARK))
        .h(px(theme::MARK))
        .px(px(theme::INSET_XS))
        .rounded(px(theme::R_CAP))
        .bg(theme::CAP)
        .font(gpui::Font {
            family: if latin { theme::FONT_CODE } else { theme::FONT_KEYS }.into(),
            features: FontFeatures::default(),
            fallbacks: None,
            weight: theme::W_LABEL,
            style: gpui::FontStyle::Normal,
        })
        .text_size(px(theme::T_2XS))
        .line_height(px(theme::MARK))
        .text_color(rgb(theme::TEXT_2))
        .child(key)
}

/// A chord as its glyphs, one stroke after another: `cmd-k` → `⌘K`.
pub fn chord_text(keys: &str) -> String {
    keys.split(' ')
        .map(|stroke| {
            chord_parts(stroke)
                .into_iter()
                .map(|part| key_glyph(part).map_or_else(|| part.to_string(), String::from))
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The prompt mark `❯` (Geist Mono lacks U+276F), set as text at the
/// semibold weight in one character cell, as the prototype's `.g` sets it:
/// the face the platform falls back to draws it (`glyph`). The transcript
/// prompt, the Composer, the nav cursor and every selection bar share it;
/// `ink` is `TEXT` where it marks the live input or the selected row,
/// `TEXT_2` where it does not.
pub fn prompt_mark(ink: u32) -> AnyElement {
    div()
        .flex_shrink_0()
        .w(px(theme::CH))
        .font_weight(theme::W_LABEL)
        .child(glyph("\u{276f}", ink))
        .into_any_element()
}

/// The on/off toggle, the prototype's `.toggle`: a `CTL` × `MARK` pill
/// with an `ICON_SM` knob `S1` in at the end that says which: on, `ACCENT`
/// with an `ON_ACCENT` knob at the right; off, `LINE_2` with a `TEXT_2`
/// knob at the left. A flip lands at once, as the prototype's does. The
/// caller makes it a control (a tab stop that flips on a press, Enter or
/// Space).
pub fn toggle(on: bool) -> Div {
    let (track, knob): (Hsla, u32) = if on {
        (rgb(theme::ACCENT).into(), theme::ON_ACCENT)
    } else {
        (theme::LINE_2.into(), theme::TEXT_2)
    };
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .when(on, |track| track.justify_end())
        .w(px(theme::CTL))
        .h(px(theme::MARK))
        .px(px(theme::S1))
        .rounded(px(theme::MARK / 2.0))
        .bg(track)
        .child(div().size(px(theme::ICON_SM)).rounded_full().bg(rgb(knob)))
}

/// `toggle` as a control: a tab stop named `label` that the caller flips
/// on a press, Enter or Space. It has no ground of its own and takes no
/// press scale, as the prototype's does not.
pub fn toggle_button(
    id: impl Into<ElementId>,
    on: bool,
    label: impl Into<SharedString>,
    cx: &App,
) -> Button {
    use gpui::component::Selectable;
    let clear: Hsla = theme::TRANSPARENT.into();
    blended(id.into(), clear, clear, rgb(theme::TEXT).into(), cx)
        .tab_stop(true)
        .selected(on)
        .accessibility_label(label.into())
        .p_0()
        .child(toggle(on))
}

/// The one picker, the prototype's `.pick`: `CTL_SM` high, `S4` either
/// side, its parts `S3` apart, `R_CTL`, Inter `T_SM`/`W_LABEL` in `TEXT_2`,
/// a chevron after `label`. Under the pointer, or while the menu it opens
/// is `open`, it is `HOVER` with its words `TEXT`, blending over
/// `motion::HOVER_ROW`; a press does not squish it. `label` takes the
/// picker's ink unless it sets its own. The caller makes it a menu's
/// button (`MenuDoor`).
pub fn picker(id: impl Into<ElementId>, label: impl IntoElement, open: bool, cx: &App) -> Button {
    let id = id.into();
    let key = crate::pointer::hover_key(&id);
    let t = if open { 1.0 } else { motion::hover_t(&key) };
    let ground = motion::mix(theme::TRANSPARENT.into(), theme::HOVER.into(), t);
    let ink = motion::mix(rgb(theme::TEXT_2).into(), rgb(theme::TEXT).into(), t);
    blended(id, ground, ground, ink, cx)
        .on_hover(motion::hover_row(key))
        .tab_stop(true)
        .min_w_0()
        .flex_shrink(1.)
        .h(px(theme::CTL_SM))
        .px(px(theme::S4))
        .text_size(px(theme::T_SM))
        .font_weight(theme::W_LABEL)
        .text_color(ink)
        .child(
            div()
                .flex()
                .min_w_0()
                .items_center()
                .gap(px(theme::S3))
                .whitespace_nowrap()
                .text_size(px(theme::T_SM))
                .child(label)
                .child(icons::icon(icons::CHEVRON_DOWN, theme::ICON_SM, theme::TEXT).text_color(ink)),
        )
}

/// A list row that presses, the prototype's `.mi`: `ROW` high, `S4`
/// either side, its parts `S4` apart at `R_CTL`, 13px words in `TEXT_2`;
/// under the pointer a `HOVER` fill and `TEXT` over `motion::HOVER_ROW`,
/// and `selected` (`.mi[aria-selected]`) standing there. It takes no press
/// scale. `content` fills the row from its left.
pub fn row_button(
    id: impl Into<ElementId>,
    content: impl IntoElement,
    selected: bool,
    cx: &App,
) -> Button {
    let id = id.into();
    let key = crate::pointer::hover_key(&id);
    let t = if selected { 1.0 } else { motion::hover_t(&key) };
    let ground = motion::mix(theme::TRANSPARENT.into(), theme::HOVER.into(), t);
    let ink = motion::mix(rgb(theme::TEXT_2).into(), rgb(theme::TEXT).into(), t);
    blended(id, ground, ground, ink, cx)
        .on_hover(motion::hover_row(key))
        .tab_stop(true)
        .w_full()
        .h(px(theme::ROW))
        .px(px(theme::S4))
        .text_size(px(theme::T_MD))
        .font_weight(theme::W_BODY)
        .text_color(ink)
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(theme::S4))
                .text_size(px(theme::T_MD))
                .child(content),
        )
}

/// The words the home greets with: the empty board's heading.
pub const GREETING: &str = "What should we work on?";

/// The home's heading (theme `HOME_*`): the steel mark over the greeting,
/// centred, on the empty board.
pub fn greeting() -> Div {
    div()
        .debug_selector(|| "greeting".into())
        .flex()
        .flex_col()
        .items_center()
        .flex_shrink_0()
        .gap(px(theme::S6))
        .child(steel_mark(theme::HOME_MARK_H))
        .child(ask_heading().whitespace_nowrap().child(GREETING))
}

/// An empty surface's question (the prototype's `.ask-h`), its words the
/// caller's: the home's display size in `W_LABEL` `TEXT`, centred, over
/// what answers it.
pub fn ask_heading() -> Div {
    div()
        .font_family(theme::FONT_UI)
        .text_size(px(theme::T_2XL))
        .line_height(px(theme::LH_HOME_TITLE))
        .font_weight(theme::W_LABEL)
        .text_color(rgb(theme::TEXT))
        .text_center()
}

/// Ferrite's steel mark, `height` tall, cropped to the shards themselves —
/// the prototype's `viewBox="280 30 700 1130"` (the two paths of the
/// 1254-unit mark, the `#C7D5E8 → #9FB3D0 → #748EBA` gradient, a 26-unit
/// stroke with round joins) — so what follows it starts the gap after the
/// mark, not after its box. The empty board's banner draws it `HOME_MARK_H`
/// tall.
///
/// The browser draws an inline `<svg>` at its own size from its box's
/// rounded corner; an image at the mark's own 700 × 1130 would be shrunk by
/// the GPU without filtering and lose its antialiasing. So the mark is
/// rasterized at its device size, once per size (`SteelMark`).
pub fn steel_mark(height: f32) -> Div {
    // The shards span x 280..980 and y 30..1160 of the mark's 1254 box; the
    // image is cropped to them and paints their steel gradient.
    let width = height * 700.0 / 1130.0;
    div()
        .flex_shrink_0()
        .w(px(width))
        .h(px(height))
        .child(SteelMark {
            width,
            height,
            child: None,
        })
}

/// The steel mark at `width` × `height` from its box's rounded corner.
struct SteelMark {
    width: f32,
    height: f32,
    child: Option<AnyElement>,
}

impl IntoElement for SteelMark {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl gpui::Element for SteelMark {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, ()) {
        let mut style = gpui::Style::default();
        style.size.width = gpui::relative(1.).into();
        style.size.height = gpui::relative(1.).into();
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: gpui::Bounds<gpui::Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // On a canvas of whole pixels (its box then rounds to itself), the
        // drawing at its own scale, the canvas's spare width blank.
        let scale = window.scale_factor();
        let canvas = gpui::size(px(self.width.ceil()), px(self.height.ceil()));
        let image = steel_image(
            (f32::from(canvas.width) * scale).round().max(1.) as u32,
            (f32::from(canvas.height) * scale).round().max(1.) as u32,
            f32::from(canvas.width) / self.width,
            f32::from(canvas.height) / self.height,
        );
        let mut child = gpui::img(gpui::ImageSource::Image(image))
            .w(canvas.width)
            .h(canvas.height)
            .into_any_element();
        child.layout_as_root(canvas.into(), window, cx);
        child.prepaint_at(bounds.origin, window, cx);
        self.child = Some(child);
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: gpui::Bounds<gpui::Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(child) = self.child.as_mut() {
            child.paint(window, cx);
        }
    }
}

/// The steel mark's drawing on a `width` × `height` device-pixel canvas
/// `spare` times the drawing's own width and height (the rest blank, right
/// and below); one image per size.
fn steel_image(width: u32, height: u32, spare_w: f32, spare_h: f32) -> std::sync::Arc<gpui::Image> {
    type Key = (u32, u32, u32, u32);
    thread_local! {
        static STEEL: std::cell::RefCell<std::collections::HashMap<Key, std::sync::Arc<gpui::Image>>> =
            std::cell::RefCell::new(std::collections::HashMap::new());
    }
    const DRAWING: &str = include_str!("../assets/icons/ferrite-steel.svg");
    let key = (width, height, spare_w.to_bits(), spare_h.to_bits());
    STEEL.with(|cache| {
        cache
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| {
                let svg = DRAWING.replacen(
                    r#"viewBox="280 30 700 1130" width="700" height="1130""#,
                    &format!(
                        r#"viewBox="280 30 {} {}" width="{width}" height="{height}""#,
                        700.0 * spare_w,
                        1130.0 * spare_h
                    ),
                    1,
                );
                std::sync::Arc::new(gpui::Image::from_bytes(
                    gpui::ImageFormat::Svg,
                    svg.into_bytes(),
                ))
            })
            .clone()
    })
}

// --------------------------------------------------------------- controls

/// The chord an action is bound to with no key context, or in the
/// Cockpit's own (`esc` to close), as a menu shortcut spells it (`cmd-D`,
/// the last key upper-cased; `esc`, `⏎`, `⌫`): `None` when nothing binds
/// it, so a tooltip never names a key that would not act.
pub fn bound_chord(action: &str) -> Option<String> {
    bound_chord_in(action, None).or_else(|| bound_chord_in(action, Some(crate::keymap::COCKPIT)))
}

/// The chord an action is bound to in exactly `context` (`None`: no
/// context), spelled as `bound_chord` spells it — for a key that only acts
/// somewhere (⌘⌫ parks from an empty line: `ComposerEmpty`).
pub fn bound_chord_in(action: &str, context: Option<&str>) -> Option<String> {
    let (keys, _, _) = crate::keymap::active()
        .into_iter()
        .find(|(_, bound, bound_context)| *bound == action && *bound_context == context)?;
    Some(spell_chord(&keys))
}

/// A key table's spelling as a combination draws it: the modifiers stay
/// words (`key_combo` draws them), the key becomes its keycap word
/// (`key_word`): `cmd-backspace` → `cmd-⌫`, `shift-tab` → `shift-⇥`.
pub fn spell_chord(keys: &str) -> String {
    keys.split(' ')
        .map(|stroke| {
            let mut parts: Vec<String> = chord_parts(stroke)
                .into_iter()
                .map(str::to_string)
                .collect();
            if let Some(key) = parts.last_mut() {
                *key = key_word(key);
            }
            parts.join("-")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A key table's key as a combination spells it: a letter upper-cased,
/// `escape` as `esc`, `enter` `⏎`, `backspace` `⌫`, `tab` `⇥`, `shift`
/// `⇧`, the minus key `−` and the arrows as arrows — the words a keycap
/// prints.
pub fn key_word(key: &str) -> String {
    match key {
        "escape" => "esc".into(),
        "enter" => "\u{23ce}".into(),
        "backspace" => "\u{232b}".into(),
        "tab" => "\u{21e5}".into(),
        "shift" => "\u{21e7}".into(),
        "-" => "\u{2212}".into(),
        "up" => "\u{2191}".into(),
        "down" => "\u{2193}".into(),
        "left" => "\u{2190}".into(),
        "right" => "\u{2192}".into(),
        "space" => "space".into(),
        key => key.to_uppercase(),
    }
}

/// A plain text button of `label`: `text_button` at `ButtonKind::Plain`.
pub fn ghost_button(id: impl Into<ElementId>, label: impl Into<SharedString>, cx: &App) -> Button {
    text_button(id, ButtonKind::Plain, label.into(), false, cx)
}

/// The sizes an icon button comes in (the prototype's `.ib`): its square
/// and its glyph, at `R_CTL`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconSize {
    /// `CTL_XS` (20) around an `ICON_SM` glyph: on a row or a chip (a
    /// sidebar row's actions, a chip's remove).
    Inline,
    /// `CTL_XS` (20) around an `ICON`: a strip's or a title's small button
    /// (a tab's close, the tab row's chevrons, the title's menu).
    Compact,
    /// `BAR_BUTTON` (22) around an `ICON_SM`: the find bar's steps and
    /// close.
    Bar,
    /// `CTL` (28) around an `ICON`: a head's, a bar's or a foot's button.
    Standard,
    /// The nav foot's, now `Standard`'s square: the nav still names it.
    Large,
}

impl IconSize {
    /// The square's side and the glyph's size.
    fn metrics(self) -> (f32, f32) {
        match self {
            IconSize::Inline => (theme::CTL_XS, theme::ICON_SM),
            IconSize::Compact => (theme::CTL_XS, theme::ICON),
            IconSize::Bar => (theme::BAR_BUTTON, theme::ICON_SM),
            IconSize::Standard | IconSize::Large => (theme::CTL, theme::ICON),
        }
    }

    /// The square's side: the room the button takes in a row.
    pub fn side(self) -> f32 {
        self.metrics().0
    }
}

/// What an icon button says about itself. The theme owns each state's ink
/// and ground (`IconFace::of`): a caller names a state, never a colour, and
/// one value cannot be two states at once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IconState {
    /// `TEXT_3`, rising to `TEXT` on `HOVER` under the pointer.
    Plain,
    /// It turns something on and off (the Panel, the details) and says
    /// whether it is pressed: on, `TEXT` on `SEL` (`aria-pressed`).
    Toggle(bool),
    /// The menu it opened is up: held on its hover face, `TEXT` on `HOVER`,
    /// as the prototype keeps a pop's door lit.
    Open,
    /// What it marks is done (a staged file, a reviewed one): `OK`.
    Done,
    /// Its next press destroys something (the side chat's trash): `DANGER`.
    Armed,
    /// A mode it started is running (an annotation): `ACCENT` on
    /// `ACCENT_SOFT`.
    Lit,
    /// It cannot act now: its glyph at `ICON_DISABLED_OPACITY`, no hover
    /// ground, no press and no keyboard stop. Given why, its tooltip is
    /// `label · why`, and the caller adds none of its own.
    Disabled(Option<SharedString>),
}

impl IconState {
    /// `Plain` while `live`, else disabled with no reason to give.
    pub fn live(live: bool) -> Self {
        if live { IconState::Plain } else { IconState::Disabled(None) }
    }
}

/// The grounds and inks a state draws, at rest and under the pointer.
#[derive(Clone, Copy, Debug, PartialEq)]
struct IconFace {
    rest: Hsla,
    hover: Hsla,
    ink: Hsla,
    hover_ink: Hsla,
}

impl IconFace {
    fn of(state: &IconState) -> Self {
        let clear: Hsla = theme::TRANSPARENT.into();
        let quiet: Hsla = rgb(theme::TEXT_3).into();
        let lit: Hsla = rgb(theme::TEXT).into();
        let still = |rest: Hsla, hover: Hsla, ink: Hsla| IconFace { rest, hover, ink, hover_ink: ink };
        match state {
            IconState::Plain | IconState::Toggle(false) => IconFace {
                rest: clear,
                hover: theme::HOVER.into(),
                ink: quiet,
                hover_ink: lit,
            },
            IconState::Toggle(true) => still(theme::SEL.into(), theme::SEL.into(), lit),
            IconState::Open => still(theme::HOVER.into(), theme::HOVER.into(), lit),
            IconState::Done => still(clear, theme::HOVER.into(), rgb(theme::OK).into()),
            IconState::Armed => still(clear, theme::HOVER.into(), rgb(theme::DANGER).into()),
            IconState::Lit => still(
                theme::ACCENT_SOFT.into(),
                theme::ACCENT_SOFT.into(),
                rgb(theme::ACCENT).into(),
            ),
            IconState::Disabled(_) => still(clear, clear, quiet.opacity(theme::ICON_DISABLED_OPACITY)),
        }
    }
}

/// The one icon-only button, [`icon_button_as`] at `IconState::Plain`.
pub fn icon_button(
    id: impl Into<SharedString>,
    glyph: &'static str,
    size: IconSize,
    label: impl Into<SharedString>,
    cx: &App,
) -> Button {
    icon_button_as(id, glyph, size, label, IconState::Plain, cx)
}

/// A control's kit `Button` blending `rest → hover` over
/// `MOTION_CONTROL_HOVER` under its id's key, squishing to
/// `MOTION_CONTROL_PRESS` while pressed: an icon button's and Send's.
fn control_button(id: ElementId, rest: Hsla, hover: Hsla, ink: Hsla, cx: &App) -> Button {
    let key = crate::pointer::hover_key(&id);
    let ground = motion::hover_blend(&key, rest, hover);
    let button = blended(id, ground, ground, ink, cx).on_hover(motion::hover_row(key.clone()));
    motion::pressable(button, key, theme::MOTION_CONTROL_PRESS)
}

/// The one icon-only button, the prototype's `.ib`: `glyph` centred in a
/// `size` square at `R_CTL`, drawn as `state` says, its ground and glyph
/// blending to their hover face over `MOTION_CONTROL_HOVER`, squishing to
/// `MOTION_CONTROL_PRESS` pressed. Live, it is a tab stop with the focus
/// ring that Enter and Space press. A press on it never drags the slot or
/// tab it sits on (`icon_frame` lets it through). `label` is its name to assistive technology; its id is
/// its `debug_selector`. The caller adds a tooltip (`Tip`) and the press
/// (`on_click`), or makes it a menu's button (`MenuButton`).
pub fn icon_button_as(
    id: impl Into<SharedString>,
    glyph: &'static str,
    size: IconSize,
    label: impl Into<SharedString>,
    state: IconState,
    cx: &App,
) -> Button {
    let (_, glyph_size) = size.metrics();
    icon_frame(id, size, label, state, cx, |ink| {
        icons::icon(glyph, glyph_size, theme::TEXT)
            .text_color(ink)
            .into_any_element()
    })
    // The kit lets the press go on to the parent, which would pick up the
    // slot or tab the button sits on as a drag.
    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// [`icon_button_as`] around a mark the caller draws (`mark`, handed the
/// glyph's ink of the moment): a live reading in the `.ib` square, as the
/// Composer's plan-usage ring is. Its press goes on to what holds it, so it
/// can be a popover's trigger (the Composer's `+`, the ring).
pub fn icon_frame(
    id: impl Into<SharedString>,
    size: IconSize,
    label: impl Into<SharedString>,
    state: IconState,
    cx: &App,
    mark: impl FnOnce(Hsla) -> AnyElement,
) -> Button {
    use gpui::component::Disableable;
    let (id, label) = (id.into(), label.into());
    let (edge, _) = size.metrics();
    let face = IconFace::of(&state);
    let t = motion::hover_t(&crate::pointer::hover_key(&ElementId::from(id.clone())));
    let ink = motion::mix(face.ink, face.hover_ink, t);
    let selector = id.clone();
    let button = match &state {
        // No blend and no squish: nothing about it answers the pointer.
        IconState::Disabled(why) => button(id)
            .disabled(true)
            .cursor_default()
            .when_some(why.as_ref(), |button, why| button.tip(format!("{label} \u{b7} {why}"))),
        _ => control_button(id.into(), face.rest, face.hover, ink, cx).tab_stop(true),
    };
    button
        .debug_selector(move || selector.to_string())
        .accessibility_label(label)
        .when_some(
            match state {
                IconState::Toggle(on) => Some(on),
                _ => None,
            },
            Button::toggled,
        )
        .flex_shrink_0()
        .size(px(edge))
        .p_0()
        .child(mark(ink))
}

/// The Composer's one solid control, the prototype's `.send`: a `CTL`
/// square at `R_CTL`, filled `ACCENT` to send, `SEL` to interrupt (its
/// glyph inked `send_ink`); it squishes to `MOTION_CONTROL_PRESS` pressed
/// and has no hover face.
pub fn send_button(
    id: impl Into<ElementId>,
    glyph: impl IntoElement,
    interrupt: bool,
    cx: &App,
) -> Button {
    let fill: Hsla = if interrupt {
        theme::SEL.into()
    } else {
        rgb(theme::ACCENT).into()
    };
    control_button(id.into(), fill, fill, rgb(send_ink(interrupt)).into(), cx)
        .tab_stop(true)
        .flex_shrink_0()
        .size(px(theme::CTL))
        .p_0()
        .child(glyph)
}

/// The ink of `send_button`'s glyph: `ON_ACCENT` to send, `TEXT` to
/// interrupt.
pub fn send_ink(interrupt: bool) -> u32 {
    if interrupt { theme::TEXT } else { theme::ON_ACCENT }
}

// --------------------------------------------------------------- progress

/// The one chip, the prototype's `.chip`: `CTL_SM` high, `S4` in at its
/// start and `S1` at its end, where its remove (`chip_remove`) sits, its
/// parts `S3` apart at `R_CTL`; the control fill (`CONTROL`) in a `LINE_2`
/// hairline, `T_SM` words at `W_LABEL` in `TEXT_2`. The caller gives it its id, its
/// mark and words, and its press.
pub fn chip() -> Div {
    text_ui()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(theme::S3))
        .h(px(theme::CTL_SM))
        .min_w_0()
        .max_w_full()
        .pl(px(theme::S4))
        .pr(px(theme::S1))
        .rounded(px(theme::R_CTL))
        .bg(theme::CONTROL)
        .shadow(inset_ring(theme::LINE_2))
        .text_size(px(theme::T_SM))
        .line_height(px(theme::LH_SM))
        .font_weight(theme::W_LABEL)
        .text_color(rgb(theme::TEXT_2))
        .whitespace_nowrap()
}

/// A chip's remove, the prototype's `.chip .ib`: a `CTL_XS` square at
/// `R_CTL`, the `CLOSE` mark at `ICON_SM` in `TEXT_3`, a tab stop.
pub fn chip_remove(id: impl Into<ElementId>) -> Button {
    button(id)
        .tab_stop(true)
        .p_0()
        .flex_shrink_0()
        .size(px(theme::CTL_XS))
        .child(icons::icon(icons::CLOSE, theme::ICON_SM, theme::TEXT_3))
}

/// A reading of how much is used, the prototype's `.meter`: a bar `S2`
/// high at `S1` radius across what holds it, its track `SEL`, `fraction`
/// (clamped) of it filled in `ink`.
pub fn meter(fraction: f32, ink: u32) -> Div {
    div()
        .w_full()
        .h(px(theme::S2))
        .rounded(px(theme::S1))
        .overflow_hidden()
        .bg(theme::SEL)
        .child(
            div()
                .h_full()
                .rounded(px(theme::S1))
                .w(gpui::relative(fraction.clamp(0., 1.)))
                .bg(rgb(ink)),
        )
}

/// How far something has come, as a bar across what holds it: the kit's
/// `Progress` at one size, the one bar Ferrite draws. A toast that follows
/// something draws the same control through the kit's own slot
/// (`Notification::progress`). `done` is out of 1; None runs the bar to
/// and fro while there is nothing to measure yet.
pub fn progress_bar(id: impl Into<ElementId>, done: Option<f32>) -> gpui::component::progress::Progress {
    gpui::component::progress::Progress::new(id)
        .small()
        .value(done.unwrap_or_default() * 100.)
        .loading(done.is_none())
}

/// `fraction` of a turn round a ring `size` across, in `ink` on its
/// track: the plan-usage ring, and a draft's environment chip while its
/// Project is copied.
pub fn progress_ring(size: f32, fraction: f32, ink: Hsla) -> Div {
    let track: Hsla = theme::SEL.into();
    div().flex_shrink_0().size(px(size)).child(
        gpui::canvas(
            |_, _, _| {},
            move |bounds, _, window, _| {
                let stroke = px(theme::CONTEXT_RING_STROKE);
                let r = (bounds.size.width.min(bounds.size.height) - stroke) / 2.;
                let c = bounds.center();
                let at = |turn: f32| {
                    let a = std::f32::consts::TAU * turn - std::f32::consts::FRAC_PI_2;
                    gpui::point(c.x + r * a.cos(), c.y + r * a.sin())
                };
                let arc = |from: f32, to: f32| {
                    let mut path = gpui::PathBuilder::stroke(stroke);
                    path.move_to(at(from));
                    // Two halves at most, so no arc spans a full turn.
                    let mid = (from + to) / 2.;
                    for end in [mid, to] {
                        path.arc_to(gpui::point(r, r), px(0.), false, true, at(end));
                    }
                    path.build().ok()
                };
                if let Some(path) = arc(0., 1.) {
                    window.paint_path(path, track);
                }
                if fraction > 0.005 {
                    if let Some(path) = arc(0., fraction.min(1.)) {
                        window.paint_path(path, ink);
                    }
                }
            },
        )
        .size_full(),
    )
}

// ------------------------------------------------------------------ menus

/// One menu row's content.
#[derive(Clone, Debug, Default)]
pub struct MenuItem {
    pub label: SharedString,
    /// Fuzzy-match runs in `label`, drawn in `TEXT` at `W_LABEL`.
    pub matched: Vec<Range<usize>>,
    /// An aligned name column's width, when the rows share one.
    pub label_w: Option<f32>,
    /// A 12px leading mark and its ink.
    pub leading: Option<(&'static str, u32)>,
    /// A trailing detail: Ferrite's description of the row, or an `@`
    /// row's directory (`TEXT_2` in every state), in the row's UI face
    /// as Claude's pickers draw both.
    pub detail: Option<SharedString>,
    /// The key that does the same thing, faint at the right edge.
    pub shortcut: Option<SharedString>,
    /// A description under the label in the detail ink, wrapping: the row
    /// grows to hold it (`FLOAT_ROW_NOTE_H` with one line; `Always allow`'s
    /// "Matching calls run without asking for the rest of this thread.").
    pub note: Option<SharedString>,
    /// A small outlined tag after the label (`Recommended`, `Default`).
    pub badge: Option<SharedString>,
    /// The same outlined tag at the row's right edge, after its detail:
    /// where a `/` command comes from (`Skill`, `Plugin`), so an aligned
    /// description column stays aligned.
    pub tag: Option<SharedString>,
    pub checked: bool,
    /// Arms before it runs: at rest it reads like any row; armed, its label
    /// turns `DANGER` and asks for the second press.
    pub destructive: bool,
    pub disabled: bool,
    /// Why a disabled row is disabled, in its tooltip: a row stays one
    /// line, as Claude's do.
    pub why: Option<SharedString>,
    /// A small icon after the label, what it marks said in its own tooltip
    /// (T3's `ProjectEnvironmentBadge`: a Project on another machine).
    pub mark: Option<(&'static str, SharedString)>,
    /// It says what to type rather than names an act (the snooze menu's
    /// `30m, 3h, 2d or a date…`): `T_SM` in `TEXT_3`, as the prototype's
    /// `.mi.t3`.
    pub hint: bool,
}

impl MenuItem {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            ..Default::default()
        }
    }
    pub fn matched(mut self, ranges: Vec<Range<usize>>) -> Self {
        self.matched = ranges;
        self
    }
    pub fn label_w(mut self, width: f32) -> Self {
        self.label_w = Some(width);
        self
    }
    pub fn leading(mut self, path: &'static str, ink: u32) -> Self {
        self.leading = Some((path, ink));
        self
    }
    pub fn detail(mut self, text: impl Into<SharedString>) -> Self {
        self.detail = Some(text.into());
        self
    }
    pub fn mark(mut self, path: &'static str, tip: impl Into<SharedString>) -> Self {
        self.mark = Some((path, tip.into()));
        self
    }
    /// An empty shortcut is no shortcut.
    pub fn shortcut(mut self, key: impl Into<SharedString>) -> Self {
        let key = key.into();
        self.shortcut = (!key.is_empty()).then_some(key);
        self
    }
    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }
    pub fn note(mut self, text: impl Into<SharedString>) -> Self {
        self.note = Some(text.into());
        self
    }
    pub fn badge(mut self, text: impl Into<SharedString>) -> Self {
        self.badge = Some(text.into());
        self
    }
    pub fn tag(mut self, text: impl Into<SharedString>) -> Self {
        self.tag = Some(text.into());
        self
    }
    pub fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }
    pub fn hint(mut self) -> Self {
        self.hint = true;
        self
    }
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
    /// Disabled, saying `why` in the row's tooltip.
    pub fn disabled_because(mut self, why: impl Into<SharedString>) -> Self {
        self.disabled = true;
        self.why = Some(why.into());
        self
    }
}

/// A menu row's inks in one state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowInks {
    pub label: u32,
    pub detail: u32,
    pub shortcut: u32,
    /// `0xRRGGBBAA`, when the row carries a ground.
    pub ground: Option<u32>,
}

/// The row state table, as data: rest, cursor, disabled, armed — every
/// menu row's inks (`menu::row_face`), the prototype's `.mi`: `TEXT_2` at
/// rest, `TEXT` on the cursor row's `HOVER` ground, `TEXT_3` disabled. A
/// destructive row's label is `DANGER` in every live state; armed, it also
/// holds the cursor's ground — colour on the word, never a wash.
pub fn row_inks(item: &MenuItem, cursor: bool, armed: bool) -> RowInks {
    if item.disabled || item.hint {
        return RowInks {
            label: theme::TEXT_3,
            detail: theme::TEXT_3,
            shortcut: theme::TEXT_3,
            ground: None,
        };
    }
    let filled = cursor || armed;
    let ink = if filled { theme::TEXT } else { theme::TEXT_2 };
    RowInks {
        label: if armed || item.destructive { theme::DANGER } else { ink },
        detail: ink,
        shortcut: ink,
        ground: filled.then_some(theme::HOVER.rgba()),
    }
}

/// Fuzzy-match runs as highlights (the prototype's `.m`): `TEXT` at
/// `W_LABEL`, in every float that filters — the palette, the `/` and `@`
/// menus. One face, so the heavier run never moves a column. A disabled
/// row paints none.
pub fn match_highlights(
    ranges: &[Range<usize>],
    disabled: bool,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if disabled {
        return Vec::new();
    }
    ranges
        .iter()
        .map(|range| {
            (
                range.clone(),
                HighlightStyle {
                    color: Some(rgb(theme::TEXT).into()),
                    font_weight: Some(theme::W_LABEL),
                    ..Default::default()
                },
            )
        })
        .collect()
}

/// A path as the operator reads it: their home spelled `~`.
pub fn home_relative(path: &std::path::Path) -> String {
    let shown = path.display().to_string();
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && shown.starts_with(&home) => {
            format!("~{}", &shown[home.len()..])
        }
        _ => shown,
    }
}

/// A fold's chevron, every surface's (the nav's sections, the
/// panel's file blocks, the usage card's folds): `chevron-right` while
/// folded, a quarter turn down while open. The turn eases over
/// `motion::CHEVRON` when the fold flips under it, keyed
/// by `id`; first paint lands (`motion::settled`).
pub fn fold_chevron(id: impl Into<ElementId>, open: bool, size: f32, ink: u32) -> impl IntoElement {
    motion::settled(id, open, motion::CHEVRON, move |turn| {
        chevron_at(turn, size, ink)
    })
}

/// `chevron-right` `turn` of a quarter turn down (0 folded, 1 open).
pub fn chevron_at(turn: f32, size: f32, ink: u32) -> gpui::Svg {
    icons::icon(icons::CHEVRON_RIGHT, size, ink).with_transformation(gpui::Transformation::rotate(
        gpui::radians(std::f32::consts::FRAC_PI_2 * turn),
    ))
}

/// Reports `element`'s laid-out bounds, unrounded, to `record` in
/// prepaint, through an absolute box pinned to all four edges of its
/// padding box, so padding never offsets it. A border is outside that box:
/// an edged caller adds it back. What a summoned surface measures its
/// trigger and limits by.
pub fn on_bounds<E: ParentElement>(
    element: E,
    record: impl FnOnce(gpui::Bounds<gpui::Pixels>, &mut Window, &mut App) + 'static,
) -> E {
    element.child(Measured {
        record: Some(Box::new(record)),
    })
}

/// From a prepaint or paint callback: draw the view being drawn once more,
/// and no other part of the window. What a measurement asks for when it comes
/// out different from the one its frame was built on.
///
/// While an animation is asking for frames, the redraw joins its next one. A
/// window at rest gets the view marked dirty once the draw ends (a view
/// cannot be marked during one) and no frame request, so a column that has
/// landed leaves nothing waiting on a frame.
pub fn redraw_drawn_view(window: &Window, cx: &mut App) {
    if window.frame_requested() {
        window.request_animation_frame();
    } else {
        let view = window.current_view();
        cx.defer(move |cx| cx.notify(view));
    }
}

type Record = Box<dyn FnOnce(gpui::Bounds<gpui::Pixels>, &mut Window, &mut App)>;

/// An absolute box pinned to its parent's padding box that reports the
/// box's unrounded bounds in prepaint: where the browser's
/// `getBoundingClientRect` would put it, before the pixel rounding of what
/// is painted (vendor/gpui-pre, "Pixel snapping").
struct Measured {
    record: Option<Record>,
}

impl IntoElement for Measured {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl gpui::Element for Measured {
    type RequestLayoutState = gpui::LayoutId;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, gpui::LayoutId) {
        let mut style = gpui::Style::default();
        style.position = gpui::Position::Absolute;
        style.inset.top = px(0.).into();
        style.inset.right = px(0.).into();
        style.inset.bottom = px(0.).into();
        style.inset.left = px(0.).into();
        let layout_id = window.request_layout(style, None, cx);
        (layout_id, layout_id)
    }

    fn prepaint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: gpui::Bounds<gpui::Pixels>,
        layout_id: &mut gpui::LayoutId,
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(record) = self.record.take() {
            let bounds = window.unsnapped_layout_bounds(*layout_id);
            record(bounds, window, cx);
        }
    }

    fn paint(
        &mut self,
        _: Option<&gpui::GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: gpui::Bounds<gpui::Pixels>,
        _: &mut gpui::LayoutId,
        _: &mut (),
        _: &mut Window,
        _: &mut App,
    ) {
    }
}

/// One row of a picker (`menu::ChoiceMenu`), opened by a chip or a slash
/// command alike; it draws in the one menu grammar (`MenuItem`).
#[derive(Clone, Default)]
pub struct Choice {
    pub label: SharedString,
    /// A section's mark, or a row's own when the menu has no sections.
    pub icon: Option<(&'static str, u32)>,
    /// The strong check: the standing choice.
    pub checked: bool,
    pub disabled: bool,
    /// A section title: inert, skipped by the arrows, carrying `icon`.
    pub section: bool,
    /// A muted mono tag after the label (a section tag, a path).
    pub detail: Option<SharedString>,
    /// Why a disabled row is dead for now (`Available when this turn
    /// finishes`): its tooltip (SPEC §5.5).
    pub why: Option<SharedString>,
    /// The row's one-line description under its label (`MenuItem::note`).
    pub note: Option<SharedString>,
    /// A tag after the label (`MenuItem::badge`).
    pub badge: Option<SharedString>,
    /// The key that picks it, at the right edge (a mode's `1`…`5`).
    pub shortcut: Option<SharedString>,
}

impl Choice {
    /// The row's content in the menu grammar.
    pub(crate) fn item(&self, marked: bool) -> MenuItem {
        let mut item = MenuItem::new(self.label.clone())
            .checked(self.checked)
            .disabled(self.disabled);
        if let Some(detail) = &self.detail {
            item = item.detail(detail.clone());
        }
        item.note = self.note.clone();
        item.badge = self.badge.clone();
        item.shortcut = self.shortcut.clone();
        if let (true, Some((path, ink))) = (marked, self.icon) {
            item = item.leading(path, ink);
        }
        item
    }
}

/// The limits a summoned surface rests within (rule 2.4.3): `floor` is the
/// edge a surface opening upward rests `S3` above so that edge
/// stays whole — the bar's top for a status-line trigger, a Pane's Composer
/// for its own; `limit_right` is the right edge it never crosses — the
/// window's margin, or the Pane's inner edge (`S6` in).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FloatPlace {
    pub floor: f32,
    pub limit_right: f32,
}

impl FloatPlace {
    /// A card's anchor point, from its trigger's bounds and never the
    /// pointer: opening up, its foot rests `S3` above the floor;
    /// opening down, its head `S3` under the trigger. It hangs by
    /// its right corner at the trigger's right edge, pulled left to stay
    /// inside `limit_right`.
    pub fn card_corner(
        &self,
        trigger: gpui::Bounds<gpui::Pixels>,
        up: bool,
    ) -> gpui::Point<gpui::Pixels> {
        let x = f32::from(trigger.right()).min(self.limit_right);
        let y = if up {
            self.floor - theme::S3
        } else {
            f32::from(trigger.bottom()) + theme::S3
        };
        point(px(x), px(y))
    }
}

/// A menu grammar row inside a kit `PopupMenuItem`: the kit item already
/// insets its content by the row's own inline padding, so the row takes it
/// back and spans the item edge to edge. The kit draws the hover and cursor
/// face (`tokens.strong` = `SELECTION`) on the item itself.
pub fn kit_row(row: Div) -> Div {
    row.flex_1().mx(px(-theme::MENU_ROW_PAD_X)).py(px(0.))
}

/// The scrollbar. gpui paints none of its own, so Ferrite's copy of the
/// toolkit's draws it (`scrollbar.rs`): a `SCROLLBAR_THUMB_W` thumb in a
/// `SCROLLBAR_GUTTER` gutter that widens under the pointer, drags, and fades
/// out after the scroll stops (`MOTION_SCROLLBAR_LINGER_MS`) — and nothing
/// at all when the content fits.
///
/// [`gpui::base::ScrollbarMode::Hover`] is the mode, not the toolkit's default
/// `Scrolling`: under `Scrolling` the bar answers the pointer *only* while
/// it happens to be visible, so once it has faded the gutter is dead and
/// the thumb can never be grabbed — the wheel is the only way to move.
/// Hover keeps the same fade, and brings the thumb back when the pointer
/// enters the gutter, which is the only moment anyone wants to grab it.
///
/// Hang it as a *sibling* of the scrolling element inside a shared
/// `relative()` parent, never as a child, or it scrolls away with the
/// content. The `id` must be unique per scroll area: the toolkit keys the
/// bar's hover, drag and fade state off it, and one helper here means the
/// caller location cannot do that keying for us.
pub fn scrollbar(
    id: impl Into<ElementId>,
    scroll: &(impl gpui::base::ScrollbarHandle + Clone),
) -> gpui::Div {
    scrollbar_layer().child(scrollbar_bar(id, scroll))
}

/// The overlay the bar hangs in: over the whole scroller, taking no
/// layout. A scroller with a padding of its own to lay the bar in (the
/// nav's) moves its edge out.
pub fn scrollbar_layer() -> gpui::Div {
    div().absolute().top_0().left_0().right_0().bottom_0()
}

/// The vertical bar itself, in hover mode (see `scrollbar`).
pub fn scrollbar_bar(
    id: impl Into<ElementId>,
    scroll: &(impl gpui::base::ScrollbarHandle + Clone),
) -> crate::scrollbar::Scrollbar {
    crate::scrollbar::Scrollbar::vertical(scroll)
        .id(id)
        .scrollbar_show(gpui::component::scroll::ScrollbarMode::Hover)
}

/// A CI check's state, one vocabulary for every surface that lists checks
/// (the Pane head's checks card), so a state reads the same a click apart. Colour is state (rule 6):
/// a failure is `DANGER`; a run still going the working mark, its orbs
/// white; a pass is done, a shape (`check-circle`) in `TEXT_2`, never
/// the green a running one wears; a queued run a hollow ring and a skipped
/// one the ring crossed by a dash, both in `TEXT_3` — they claim
/// nothing. Only a failure colours its word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckMark {
    Failed,
    Running,
    Queued,
    Passed,
    Skipped,
}

impl CheckMark {
    /// The mark's ink.
    pub fn ink(self) -> u32 {
        match self {
            CheckMark::Failed => theme::DANGER,
            CheckMark::Running => theme::OK,
            CheckMark::Passed => theme::TEXT_2,
            CheckMark::Queued | CheckMark::Skipped => theme::TEXT_3,
        }
    }

    /// The state word's ink: only a failure is coloured.
    pub fn word_ink(self) -> u32 {
        match self {
            CheckMark::Failed => theme::DANGER,
            _ => theme::TEXT_2,
        }
    }

    /// The mark in its `ICON` box.
    pub fn element(self) -> AnyElement {
        let ink = self.ink();
        let ring = || {
            div()
                .flex()
                .items_center()
                .justify_center()
                .size(px(theme::CHECK_MARK_RING))
                .rounded_full()
                .border_1()
                .border_color(rgb(ink))
        };
        let drawn = match self {
            CheckMark::Failed => {
                icons::icon(icons::X_CIRCLE, theme::ICON, ink).into_any_element()
            }
            CheckMark::Passed => {
                icons::icon(icons::CHECK_CIRCLE, theme::ICON, ink).into_any_element()
            }
            CheckMark::Running => working_mark(theme::ICON, theme::TEXT),
            CheckMark::Queued => ring().into_any_element(),
            CheckMark::Skipped => ring()
                .child(div().w(px(theme::CHECK_SKIP_DASH)).h(px(1.)).bg(rgb(ink)))
                .into_any_element(),
        };
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(px(theme::ICON))
            .child(drawn)
            .into_any_element()
    }
}

/// The one copy button (a message's `Copy`, a changed file's `Copy path`,
/// a preview's): an icon door that writes `text` to the clipboard and
/// says so, its `copy` glyph turning to a `check` for `COPIED_HOLD_MS`,
/// then back. The check alone says it: gpui hides a tooltip on the press
/// and builds the next one once, so a swapped tooltip would show late and
/// outlive the hold. The door is `size` square at
/// `radius` holding a `glyph`-sized icon in the icon button's inks
/// (`TEXT_3`, `TEXT` under the pointer); its hover is the raised blend, or, on a ground already `SEL` (`on_raised`), a step up
/// to `SEL`. It keeps its own moment of having copied (keyed by `id`),
/// so a caller holds no state for it. A press on it is its own: it never
/// reaches the row under it.
#[derive(IntoElement)]
pub struct CopyButton {
    id: ElementId,
    text: SharedString,
    tooltip: SharedString,
    size: f32,
    glyph: f32,
    radius: f32,
    on_raised: bool,
}

/// A [`CopyButton`] for `text`, `Copy` its tooltip at rest.
pub fn copy_button(id: impl Into<ElementId>, text: impl Into<SharedString>) -> CopyButton {
    CopyButton {
        id: id.into(),
        text: text.into(),
        tooltip: "Copy".into(),
        size: theme::MESSAGE_ACTION,
        glyph: theme::ICON_SM,
        radius: theme::R_CTL,
        on_raised: false,
    }
}

impl CopyButton {
    /// The words of its tooltip at rest (`Copy path`), drawn as the
    /// measured tooltip (`menu::tooltip`).
    pub fn tooltip_text(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = tooltip.into();
        self
    }

    /// The door's box, its glyph and its corner radius.
    pub fn door(mut self, size: f32, glyph: f32, radius: f32) -> Self {
        self.size = size;
        self.glyph = glyph;
        self.radius = radius;
        self
    }

    /// The door stands on a `SEL` ground: its hover steps up to
    /// `SEL`.
    pub fn on_raised(mut self) -> Self {
        self.on_raised = true;
        self
    }
}

impl gpui::RenderOnce for CopyButton {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use crate::pointer::{Pointer, PointerPressed};
        let copied = window.use_keyed_state(
            SharedString::from(format!("copy-button-{:?}", self.id)),
            cx,
            |_, _| None::<std::time::Instant>,
        );
        let shown = copied.read(cx).is_some();
        let key = crate::pointer::hover_key(&self.id);
        // The `.ib`'s glyph: `TEXT_3`, lifting to `TEXT` with the hover.
        let ink = motion::mix(
            rgb(theme::TEXT_3).into(),
            rgb(theme::TEXT).into(),
            motion::hover_t(&key),
        );
        let text = self.text;
        let door = div()
            .id(self.id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(px(self.size))
            .rounded(px(self.radius));
        let door = if self.on_raised {
            door.cursor_pointer()
                .bg(motion::hover_blend(
                    &key,
                    theme::SEL.into(),
                    theme::SEL.into(),
                ))
                .on_hover(motion::hover_listener(key))
        } else {
            door.hover_raised(key)
        };
        door.press_raised()
            .tooltip(crate::menu::tooltip(self.tooltip))
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text.to_string()));
                // Each copy holds its own moment: a second one restarts
                // the hold rather than being cut short by the first's end.
                let at = std::time::Instant::now();
                copied.update(cx, |copied, cx| {
                    *copied = Some(at);
                    cx.notify();
                });
                let copied = copied.downgrade();
                let hold = Duration::from_millis(theme::COPIED_HOLD_MS);
                cx.spawn(async move |cx| {
                    cx.background_executor().timer(hold).await;
                    let _ = copied.update(cx, |copied, cx| {
                        if *copied == Some(at) {
                            *copied = None;
                            cx.notify();
                        }
                    });
                })
                .detach();
            })
            .child(
                icons::icon(
                    if shown { icons::CHECK } else { icons::COPY },
                    self.glyph,
                    theme::TEXT_3,
                )
                .text_color(ink),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Fill, Hsla};

    fn solid(value: u32) -> Hsla {
        rgb(value).into()
    }

    /// The prototype's `--lift`: `0 0 0 1px` of `LINE_2`, then
    /// `0 16px 40px -12px` of black at 60% (gpui's blur being half a CSS
    /// blur), neither inset.
    #[test]
    fn the_lift_is_a_hairline_ring_over_one_drop() {
        let layers = lift();
        assert_eq!(layers.len(), 2);
        let (drop, ring) = (&layers[0], &layers[1]);
        assert!(!drop.inset && !ring.inset);
        assert_eq!(drop.color, theme::mix(0x000000, 0.6).into());
        assert_eq!(drop.offset.y, px(16.));
        assert_eq!(drop.blur_radius, px(20.));
        assert_eq!(drop.spread_radius, px(-12.));
        assert_eq!(ring.color, theme::mix(theme::INK, 0.13).into());
        assert_eq!((ring.offset.y, ring.blur_radius), (px(0.), px(0.)));
        assert_eq!(ring.spread_radius, px(1.));
        assert_eq!(float_shadow(), vec![drop.clone()]);
    }

    #[test]
    fn a_faded_lift_is_fainter() {
        assert!(shadow_faded(lift(), 0.5)[0].color.a < lift()[0].color.a);
    }

    /// The prototype's `.pop`: `FLOAT`, `R_CARD`, 4px inside, the `lift`
    /// and no border of its own.
    #[test]
    fn a_floating_surface_is_the_pop() {
        let mut surface = floating_surface();
        let style = surface.style();
        assert_eq!(style.background, Some(Fill::from(rgb(theme::FLOAT))));
        assert_eq!(style.border_color, None);
        assert_eq!(style.corner_radii.top_left, Some(px(8.).into()));
        assert_eq!(style.padding.top, Some(px(4.).into()));
        assert_eq!(style.box_shadow, Some(lift()));
        assert_eq!(style.text.font_family, Some(theme::FONT_UI.into()));
    }

    /// Glass is `FLOAT` kept at 72, 82 or 88%; the Composer in the `lift`,
    /// a float in the lift with a second `LINE_2` ring.
    #[test]
    fn glass_keeps_the_float_at_its_tint() {
        for (tint, amount, rings) in [
            (Glass::Composer, 0.72, 1),
            (Glass::Pill, 0.82, 2),
            (Glass::Menu, 0.88, 2),
        ] {
            let mut surface = glass(tint);
            let style = surface.style();
            assert_eq!(style.background, Some(Fill::from(theme::mix(theme::FLOAT, amount))));
            let shadow = style.box_shadow.clone().expect("an edge");
            assert_eq!(shadow[..2], lift()[..]);
            let ring = Hsla::from(theme::LINE_2);
            assert_eq!(shadow.iter().filter(|layer| layer.color == ring).count(), rings);
        }
    }

    /// The text buttons' fills and hairlines, measured on the prototype
    /// (`.btn`, `.btn.pri`, `.btn.quiet`) at rest and under the pointer.
    #[test]
    fn text_buttons_wear_the_measured_glass() {
        let ink = |amount| theme::mix(theme::INK, amount);
        let plain = ButtonKind::Plain.face();
        assert_eq!(
            (plain.fill, plain.fill_hover, plain.ring, plain.ring_hover, plain.ink),
            (ink(0.05), ink(0.10), ink(0.13), ink(0.26), theme::TEXT)
        );
        let primary = ButtonKind::Primary.face();
        assert_eq!(
            (primary.fill, primary.fill_hover, primary.ring, primary.ring_hover, primary.ink),
            (ink(0.13), ink(0.19), ink(0.30), ink(0.44), theme::TEXT)
        );
        let quiet = ButtonKind::Quiet.face();
        assert_eq!(quiet.fill, quiet.fill_hover);
        assert_eq!(Hsla::from(quiet.ring).a, 0.0);
        assert_eq!(quiet.ink, theme::TEXT_2);
        assert_eq!(theme::MOTION_BUTTON_PRESS, 0.97);
        assert_eq!(theme::MOTION_CONTROL_PRESS, 0.96);
    }

    /// Hover and press move over the README's motion table: buttons blend
    /// over 150ms, rows, tabs and icon buttons over 120ms, every press
    /// over 120ms; menus open over 100ms and shut over 80, popovers over
    /// 120 and 100, a sheet over 200, a chevron turns over 200, a chip
    /// grows in over 300 and leaves over 160.
    #[test]
    fn hover_and_press_follow_the_motion_table() {
        let ms = |spec: motion::MotionSpec| spec.duration_ms;
        assert_eq!(ms(motion::HOVER_FADE), 150);
        assert_eq!(ms(motion::HOVER_ROW), 120);
        assert_eq!(ms(motion::PRESS), 120);
        assert_eq!((ms(motion::MENU_IN), ms(motion::MENU_OUT)), (100, 80));
        assert_eq!((ms(motion::POPOVER_IN), ms(motion::POPOVER_OUT)), (120, 100));
        assert_eq!(ms(motion::DIALOG), 200);
        assert_eq!(ms(motion::CHEVRON), 200);
        assert_eq!((theme::MOTION_CHIP_IN.ms, theme::MOTION_CHIP_OUT.ms), (300, 160));
        assert_eq!(theme::MOTION_CHIP_IN.ease, [0.2, 0.9, 0.3, 1.0]);
        assert_eq!(theme::MOTION_CHEVRON.ease, [0.4, 0.0, 0.2, 1.0]);
    }

    /// The prototype's `.toggle`: 28 × 16, on `ACCENT` with its knob at the
    /// right, off `LINE_2` with its knob at the left.
    #[test]
    fn a_toggle_says_which_with_its_track_and_knob() {
        let mut on = toggle(true);
        let style = on.style();
        assert_eq!(style.size.width, Some(px(28.).into()));
        assert_eq!(style.size.height, Some(px(16.).into()));
        assert_eq!(style.background, Some(Fill::from(rgb(theme::ACCENT))));
        assert_eq!(style.justify_content, Some(gpui::JustifyContent::End));
        let mut off = toggle(false);
        let style = off.style();
        assert_eq!(style.background, Some(Fill::from(theme::LINE_2)));
        assert_eq!(style.justify_content, None);
    }

    /// A menu shortcut is the prototype's `.kbd`; a key cap its `.cap`.
    #[test]
    fn a_key_cap_is_the_measured_cap() {
        let mut cap = key_cap("K");
        let style = cap.style();
        assert_eq!(style.size.height, Some(px(16.).into()));
        assert_eq!(style.padding.left, Some(px(3.).into()));
        assert_eq!(style.corner_radii.top_left, Some(px(4.).into()));
        assert_eq!(style.background, Some(Fill::from(theme::mix(theme::INK, 0.12))));
        assert_eq!(style.text.font_family, Some(theme::FONT_CODE.into()));
        assert_eq!(style.text.font_size, Some(px(10.).into()));
        let mut enter = key_cap("\u{23ce}");
        assert_eq!(
            enter.style().text.font_family,
            Some(theme::FONT_KEYS.into()),
            "a glyph past the prototype's Latin subset is drawn in its fallback"
        );
    }

    #[test]
    fn type_openers_pair_each_size_with_its_line_box() {
        for (mut run, face, size, line, ink) in [
            (
                text_ui(),
                theme::FONT_UI,
                theme::T_MD,
                theme::LH_LG,
                theme::TEXT,
            ),
            (
                text_meta(),
                theme::FONT_UI,
                theme::T_MD,
                theme::LH_LG,
                theme::TEXT_2,
            ),
        ] {
            let text = &run.style().text;
            assert_eq!(text.font_family, Some(face.into()));
            assert_eq!(text.font_size, Some(px(size).into()));
            assert_eq!(text.line_height, Some(px(line).into()));
            assert_eq!(text.color, Some(solid(ink)));
        }
    }

    #[test]
    fn keyboard_focus_is_the_focus_ring_ink() {
        let focus = control_focus(StyleRefinement::default());
        let shadow = &focus.box_shadow.clone().expect("an inset outline")[0];
        assert!(shadow.inset);
        assert_eq!(shadow.color, theme::PRIMARY_RING.into());
        assert_eq!(shadow.spread_radius, px(theme::HAIRLINE_W));
        assert_eq!(theme::HAIRLINE_W, 1.);
        let mut ringed = focused(div(), true);
        assert_eq!(ringed.style().box_shadow, focus.box_shadow);
        let mut plain = focused(div(), false);
        assert_eq!(plain.style().box_shadow, None);
    }

    #[test]
    fn menu_rows_follow_the_state_table() {
        let rest = MenuItem::new("Rename");
        let fill = theme::HOVER.rgba();
        assert_eq!(
            row_inks(&rest, false, false),
            RowInks {
                label: theme::TEXT_2,
                detail: theme::TEXT_2,
                shortcut: theme::TEXT_2,
                ground: None
            }
        );
        // The cursor row lifts its inks to content on its fill.
        let cursor = row_inks(&rest, true, false);
        assert_eq!(
            cursor,
            RowInks {
                label: theme::TEXT,
                detail: theme::TEXT,
                shortcut: theme::TEXT,
                ground: Some(fill)
            }
        );
        let delete = MenuItem::new("Delete thread").destructive();
        assert_eq!(row_inks(&delete, false, false).label, theme::DANGER);
        assert_eq!(row_inks(&delete, true, false).label, theme::DANGER);
        let armed = row_inks(&delete, false, true);
        assert_eq!((armed.label, armed.ground), (theme::DANGER, Some(fill)));
        let dead = MenuItem::new("Reveal").disabled(true);
        let inks = row_inks(&dead, true, false);
        assert_eq!((inks.label, inks.ground), (theme::TEXT_3, None));
        assert_eq!(MenuItem::new("x").shortcut("").shortcut, None);
        assert!(match_highlights(std::slice::from_ref(&(0..2)), true).is_empty());
        let lit = match_highlights(std::slice::from_ref(&(0..2)), false);
        assert_eq!(lit[0].1.font_weight, Some(theme::W_LABEL));
        assert_eq!(lit[0].1.color, Some(rgb(theme::TEXT).into()));
    }

    #[test]
    fn a_choice_draws_in_the_menu_grammar() {
        let choice = Choice {
            label: "Opus 5.5".into(),
            icon: Some((icons::CLAUDE, theme::PROVIDER_CLAUDE)),
            checked: true,
            detail: Some("1M".into()),
            ..Default::default()
        };
        let item = choice.item(false);
        assert!(item.checked && !item.disabled);
        assert_eq!(item.leading, None, "the mark rides the section title");
        assert_eq!(item.detail, Some("1M".into()));
        assert_eq!(
            choice.item(true).leading,
            Some((icons::CLAUDE, theme::PROVIDER_CLAUDE))
        );
        let dead = Choice {
            label: "Sonnet 5".into(),
            disabled: true,
            ..Default::default()
        };
        assert_eq!(
            row_inks(&dead.item(true), false, false).label,
            theme::TEXT_3
        );
        // A menu row is neutral whatever it names: `Manual`'s amber is
        // its footer chip's alone (Claude's).
        let manual = Choice {
            label: "Manual".into(),
            ..Default::default()
        };
        assert_eq!(
            row_inks(&manual.item(false), false, false).label,
            theme::TEXT_2
        );
    }

    /// The loops' frame arithmetic: ten frames a turn, wrapping, never out
    /// of range.
    #[test]
    fn a_loop_shows_one_frame_per_tick_of_its_turn() {
        assert_eq!(frame_at(0.0, 10), 0);
        assert_eq!(frame_at(0.099, 10), 0);
        assert_eq!(frame_at(0.1, 10), 1);
        assert_eq!(frame_at(0.95, 10), 9);
        assert_eq!(frame_at(1.0, 10), 0, "a turn wraps");
        assert_eq!(frame_at(0.9999999, 10), 9);
    }

    /// T3's shines: a fixed 72px window stepping left to right in 30 steps
    /// over 2.2s, whatever the run's width; the tool's band crests at its
    /// middle, the activity's softer window at its mask stops.
    #[test]
    fn a_shine_steps_a_fixed_band_across_the_run() {
        use Shine::*;
        assert_eq!(theme::MOTION_SHIMMER_MS, 2_200);
        assert_eq!(theme::SHIMMER_STEPS, 30);
        // At its first step both windows wait a band before the run.
        for x in [1.0, 50.0, 199.0] {
            assert_eq!(shine_lift(Tool, x, 200.0, 0), 0.0);
            assert_eq!(shine_lift(Activity, x, 200.0, 0), 0.0);
        }
        // The tool's band (travel 272px over 30 steps) crests at its middle.
        let tool_at = |step: usize| -72.0 + step as f32 / 30.0 * 272.0 + 36.0;
        assert!((shine_lift(Tool, tool_at(15), 200.0, 15) - 1.0).abs() < 1e-4);
        assert!((shine_lift(Tool, tool_at(15) + 18.0, 200.0, 15) - 0.5).abs() < 1e-4);
        assert_eq!(shine_lift(Tool, tool_at(15) + 40.0, 200.0, 15), 0.0);
        // The band is 72px wide on a short run and a long one alike.
        let width = |run: f32, step: usize| {
            (0..(run as usize + 200))
                .filter(|x| shine_lift(Tool, *x as f32 - 100.0, run, step) > 0.0)
                .count()
        };
        assert_eq!(width(120.0, 15), width(600.0, 15));
        // The activity window's stops: 12% at 10.8px, 55% at 25.2px.
        let left = -72.0 + 15.0 / 30.0 * 344.0;
        assert!((shine_lift(Activity, left + 10.8, 200.0, 15) - 0.12).abs() < 1e-3);
        assert!((shine_lift(Activity, left + 25.2, 200.0, 15) - 0.55).abs() < 1e-3);
        assert!((shine_lift(Activity, left + 36.0, 200.0, 15) - 1.0).abs() < 1e-3);
        // Over `TEXT_2` it crests at `TEXT`.
        assert_eq!(
            shimmer_crest(theme::TEXT_2),
            Hsla::from(rgb(theme::TEXT))
        );
    }

    /// The caret's hard blink: shown for the first half of a 1s turn,
    /// hidden for the second, nothing between.
    #[test]
    fn the_caret_blinks_hard() {
        assert_eq!(theme::MOTION_CARET_BLINK_MS, 1_000);
        assert_eq!(caret_blink(0.0), 1.0);
        assert_eq!(caret_blink(0.49), 1.0);
        assert_eq!(caret_blink(0.5), 0.0);
        assert_eq!(caret_blink(0.9999), 0.0);
        assert_eq!(caret_blink(1.0), 1.0, "a period wraps");
    }

    /// The pulse clock draws the caret on `CARET_STEPS`: inside each step
    /// the blink holds exactly one value.
    #[test]
    fn the_caret_holds_still_inside_each_declared_step() {
        let motion::Motion::Frames(steps) = CARET_STEPS else {
            unreachable!("the blink moves in steps")
        };
        for step in 0..100_000 {
            let p = step as f32 / 100_000.0;
            let first = (frame_at(p, steps) as f32) / steps as f32;
            assert_eq!(
                caret_blink(p),
                caret_blink(first),
                "moved at {p} inside a step"
            );
        }
    }

    /// In tests the kit rests (reduced motion): each loop draws its still
    /// state and leases nothing, so a board of working marks schedules no frame.
    #[gpui::test]
    fn working_marks_and_the_shimmer_hold_still_at_rest(cx: &mut gpui::TestAppContext) {
        struct Board;
        impl gpui::Render for Board {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
                    .child(working_mark(theme::ICON, theme::OK))
                    .child(shimmer("Working", theme::TEXT_2))
            }
        }
        let window = cx.add_window(|_, _| Board);
        window
            .update(cx, |_, window, _| window.refresh())
            .unwrap();
        cx.run_until_parked();
        cx.update(|cx| assert!(motion::pulse_parked(cx), "no loop leased the clock"));
    }

    /// Lit, a shine steps: it declares its next step on the pulse clock and
    /// asks the display for no frame between steps.
    #[gpui::test]
    fn a_lit_shine_wakes_only_on_its_steps(cx: &mut gpui::TestAppContext) {
        motion::testing::drive();
        struct Line;
        impl gpui::Render for Line {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div().child(shine("Thinking", theme::TEXT_2, Shine::Activity))
            }
        }
        let window = cx.add_window(|_, _| Line);
        cx.run_until_parked();
        window
            .update(cx, |_, window, cx| {
                assert!(!motion::testing::frame_leased(window, cx), "no display frame");
                assert!(!motion::pulse_parked(cx), "its next step is declared");
            })
            .unwrap();
    }

    /// Lit, the shimmer paints the line its run laid out as: in a box
    /// narrower than its words, cut with `…` as the still run is, never
    /// the whole run clipped mid-glyph.
    #[gpui::test]
    fn a_narrow_shimmer_is_cut_with_an_ellipsis(cx: &mut gpui::TestAppContext) {
        motion::testing::drive();
        struct Narrow;
        impl gpui::Render for Narrow {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div().flex().w(px(80.)).child(shimmer(
                    "Checking the supplied arguments",
                    theme::TEXT_2,
                ))
            }
        }
        cx.add_window(|_, _| Narrow);
        cx.run_until_parked();
        let painted = loops::SHIMMER_PAINTED.with(|painted| painted.borrow().clone());
        let painted = painted.expect("the shimmer painted lit");
        assert!(painted.ends_with('…'), "cut with an ellipsis: {painted:?}");
        assert!(painted.len() < "Checking the supplied arguments".len());
    }

    /// The shared icon button presses from the pointer and, as a tab stop,
    /// from Enter and Space once Tab lands on it.
    #[gpui::test]
    fn an_icon_button_presses_by_pointer_and_from_the_keyboard(cx: &mut gpui::TestAppContext) {
        use std::{cell::Cell, rc::Rc};

        use gpui::{ClickEvent, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers};

        struct Bar(Rc<Cell<usize>>, Rc<Cell<usize>>);
        impl gpui::Render for Bar {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                let (presses, keyed) = (self.0.clone(), self.1.clone());
                div().tab_group().child(
                    icon_button("icon-under-test", icons::CLOSE, IconSize::Standard, "Close", cx)
                        .on_click(move |event, _, _| {
                            presses.set(presses.get() + 1);
                            if matches!(event, ClickEvent::Keyboard(_)) {
                                keyed.set(keyed.get() + 1);
                            }
                        }),
                )
            }
        }

        cx.update(theme::init_components);
        let (presses, keyed) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let (_, cx) = cx.add_window_view({
            let (presses, keyed) = (presses.clone(), keyed.clone());
            move |_, _| Bar(presses, keyed)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let button = cx.debug_bounds("icon-under-test").expect("the button, under its id");
        assert_eq!(button.size, gpui::size(px(theme::CTL), px(theme::CTL)));
        cx.simulate_click(button.center(), Modifiers::default());
        assert_eq!(presses.get(), 1, "a press runs its handler");
        assert_eq!(keyed.get(), 0);

        cx.update(|window, cx| {
            assert!(window.focused(cx).is_none(), "a press does not take focus");
            window.focus_next(cx);
            assert!(window.focused(cx).is_some(), "Tab stops on it");
            window.draw(cx).clear(cx);
        });
        for key in ["enter", "space"] {
            let keystroke = Keystroke::parse(key).unwrap();
            cx.simulate_event(KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            cx.simulate_event(KeyUpEvent { keystroke });
        }
        assert_eq!(presses.get(), 3, "Enter and Space each press it once");
        assert_eq!(keyed.get(), 2);
    }

    /// Each state draws the theme's ground and ink, at rest and under the
    /// pointer: only a toggle that is on and a running mode have a ground of
    /// their own, only the plain and toggle inks rise, and a disabled glyph
    /// is the rest ink faded with no hover face.
    #[test]
    fn each_icon_state_draws_the_themes_ink_and_ground() {
        let clear: Hsla = theme::TRANSPARENT.into();
        let quiet: Hsla = rgb(theme::TEXT_3).into();
        let strong: Hsla = rgb(theme::TEXT).into();
        let hover: Hsla = theme::HOVER.into();
        let face = |rest, hover, ink, hover_ink| IconFace { rest, hover, ink, hover_ink };
        let cases = [
            (IconState::Plain, face(clear, hover, quiet, strong)),
            (IconState::Toggle(false), face(clear, hover, quiet, strong)),
            (
                IconState::Toggle(true),
                face(theme::SEL.into(), theme::SEL.into(), strong, strong),
            ),
            (IconState::Done, face(clear, hover, rgb(theme::OK).into(), rgb(theme::OK).into())),
            (IconState::Armed, face(clear, hover, rgb(theme::DANGER).into(), rgb(theme::DANGER).into())),
            (
                IconState::Lit,
                face(
                    theme::ACCENT_SOFT.into(),
                    theme::ACCENT_SOFT.into(),
                    rgb(theme::ACCENT).into(),
                    rgb(theme::ACCENT).into(),
                ),
            ),
            (
                IconState::Disabled(Some("why".into())),
                face(
                    clear,
                    clear,
                    quiet.opacity(theme::ICON_DISABLED_OPACITY),
                    quiet.opacity(theme::ICON_DISABLED_OPACITY),
                ),
            ),
        ];
        for (state, want) in cases {
            assert_eq!(IconFace::of(&state), want, "{state:?}");
        }
    }

    /// A disabled icon button takes no press from the pointer or the
    /// keyboard, lets none through to what it sits on, is no Tab stop, and
    /// still shows the tooltip that says why.
    #[gpui::test]
    fn a_disabled_icon_button_takes_no_press_and_no_focus(cx: &mut gpui::TestAppContext) {
        use std::{cell::Cell, rc::Rc};

        use gpui::Modifiers;

        struct Bar(Rc<Cell<usize>>, Rc<Cell<usize>>);
        impl gpui::Render for Bar {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                let (presses, beneath) = (self.0.clone(), self.1.clone());
                div()
                    .id("beneath")
                    .tab_group()
                    .p(px(10.))
                    .on_click(move |_, _, _| beneath.set(beneath.get() + 1))
                    .child(
                        icon_button_as(
                            "icon-under-test",
                            icons::BRANCH,
                            IconSize::Standard,
                            "Fork",
                            IconState::Disabled(Some("Nothing to fork".into())),
                            cx,
                        )
                        .on_click(move |_, _, _| presses.set(presses.get() + 1)),
                    )
            }
        }

        cx.update(theme::init_components);
        let (presses, beneath) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        let (_, cx) = cx.add_window_view({
            let (presses, beneath) = (presses.clone(), beneath.clone());
            move |_, _| Bar(presses, beneath)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let button = cx.debug_bounds("icon-under-test").expect("the button, under its id");
        assert_eq!(button.size, gpui::size(px(theme::CTL), px(theme::CTL)));
        cx.simulate_click(button.center(), Modifiers::default());
        assert_eq!(presses.get(), 0, "a press does nothing");
        assert_eq!(beneath.get(), 0, "nor reaches what it sits on");

        cx.update(|window, cx| {
            window.focus_next(cx);
            assert!(window.focused(cx).is_none(), "Tab does not stop on it");
        });
        cx.simulate_keystrokes("enter space");
        assert_eq!(presses.get(), 0, "no key presses it");

        cx.simulate_mouse_move(button.center(), None, Modifiers::none());
        cx.simulate_mouse_move(button.center() + gpui::point(px(1.), px(0.)), None, Modifiers::none());
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
        assert!(cx.debug_bounds("tooltip").is_some(), "its tooltip says why");
    }

    /// A tooltip says what its control does now. One asked for at the hover
    /// and still waiting when the control is pressed is called off: shown
    /// after the press it would say what the press already did (`Stage` on
    /// a file just staged). The next move of the pointer asks again.
    #[gpui::test]
    fn a_tooltip_asked_for_before_a_press_never_shows_after_it(cx: &mut gpui::TestAppContext) {
        use std::{cell::RefCell, rc::Rc};

        use gpui::{Modifiers, MouseButton};

        struct File {
            staged: bool,
            built: Rc<RefCell<Vec<&'static str>>>,
        }
        impl gpui::Render for File {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                let words = if self.staged { "Unstage" } else { "Stage" };
                let built = self.built.clone();
                div().p(px(10.)).child(
                    div()
                        .id("stage")
                        .debug_selector(|| "stage".into())
                        .size(px(theme::CTL))
                        .tooltip(move |window, cx| {
                            built.borrow_mut().push(words);
                            crate::menu::tooltip(words)(window, cx)
                        })
                        .on_click(cx.listener(|file, _, _, cx| {
                            file.staged = !file.staged;
                            cx.notify();
                        })),
                )
            }
        }

        cx.update(theme::init_components);
        let built = Rc::new(RefCell::new(Vec::new()));
        let (_, cx) = cx.add_window_view({
            let built = built.clone();
            move |_, _| File { staged: false, built }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let at = cx.debug_bounds("stage").expect("the button").center();
        let step = gpui::point(px(1.), px(0.));
        let wait = |cx: &mut gpui::VisualTestContext| {
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
        };

        // A quick press: the pointer arrives and presses before the tooltip is up.
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_mouse_move(at + step, None, Modifiers::none());
        cx.simulate_click(at + step, Modifiers::none());
        wait(cx);
        assert!(!built.borrow().contains(&"Stage"), "built {:?}", built.borrow());

        // The pointer slips while the button is held, as a hand's does.
        built.borrow_mut().clear();
        cx.simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(at + step, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(at + step, MouseButton::Left, Modifiers::none());
        wait(cx);
        assert!(!built.borrow().contains(&"Unstage"), "built {:?}", built.borrow());

        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.simulate_mouse_move(at + step, None, Modifiers::none());
        wait(cx);
        assert_eq!(built.borrow().last(), Some(&"Stage"), "the next move asks again");
        assert!(cx.debug_bounds("tooltip").is_some(), "and its tooltip is up");
    }

    /// An icon button given its caller's focus handle is focused by it: a
    /// view that moves the keyboard between its own stops presses the
    /// button from Enter.
    #[gpui::test]
    fn an_icon_button_is_focused_by_its_callers_handle(cx: &mut gpui::TestAppContext) {
        use std::{cell::Cell, rc::Rc};

        use gpui::{FocusHandle, KeyDownEvent, KeyUpEvent, Keystroke};

        struct Bar(FocusHandle, Rc<Cell<usize>>);
        impl gpui::Render for Bar {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                let presses = self.1.clone();
                div().child(
                    icon_button("icon-under-test", icons::CLOSE, IconSize::Standard, "Close", cx)
                        .track_focus(&self.0)
                        .on_click(move |_, _, _| presses.set(presses.get() + 1)),
                )
            }
        }

        cx.update(theme::init_components);
        let presses = Rc::new(Cell::new(0));
        let (view, cx) = cx.add_window_view({
            let presses = presses.clone();
            move |_, cx| Bar(cx.focus_handle(), presses)
        });
        cx.update(|window, cx| {
            let handle = view.read(cx).0.clone();
            window.focus(&handle, cx);
            window.draw(cx).clear(cx);
        });
        let enter = Keystroke::parse("enter").unwrap();
        cx.simulate_event(KeyDownEvent {
            keystroke: enter.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke: enter });
        assert_eq!(presses.get(), 1, "Enter on the caller's handle presses it");
    }

    /// An icon button on something that drags (a slot's head, a tab) is
    /// pressed, never dragged: a press that starts on it and moves off picks
    /// nothing up, where the same press beside it picks the parent up.
    #[gpui::test]
    fn a_press_on_an_icon_button_never_drags_what_it_sits_on(cx: &mut gpui::TestAppContext) {
        use gpui::{Modifiers, MouseButton};

        struct Grip;
        impl gpui::Render for Grip {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                gpui::Empty
            }
        }
        struct Head;
        impl gpui::Render for Head {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
                    .id("head")
                    .debug_selector(|| "head".into())
                    .flex()
                    .w(px(200.))
                    .p(px(10.))
                    .on_drag(Grip, |_, _, _, cx| cx.new(|_| Grip))
                    .child(div().w(px(100.)))
                    .child(icon_button("door", icons::CLOSE, IconSize::Standard, "Close", cx))
            }
        }

        cx.update(theme::init_components);
        let (_, cx) = cx.add_window_view(|_, _| Head);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let dragging = |cx: &mut gpui::VisualTestContext| cx.update(|_, cx| cx.has_active_drag());
        let door = cx.debug_bounds("door").expect("the button").center();
        cx.simulate_mouse_down(door, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(door + gpui::point(px(0.), px(40.)), MouseButton::Left, Modifiers::none());
        assert!(!dragging(cx), "a press on the button is not a drag");
        cx.simulate_mouse_up(door, MouseButton::Left, Modifiers::none());

        let beside = gpui::point(cx.debug_bounds("head").unwrap().left() + px(20.), door.y);
        cx.simulate_mouse_down(beside, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(beside + gpui::point(px(0.), px(40.)), MouseButton::Left, Modifiers::none());
        assert!(dragging(cx), "the same press beside it picks the head up");
    }

    /// A context press answers the right button going down, where it went
    /// down, and neither the left button nor the row under it.
    #[gpui::test]
    fn a_context_press_answers_the_right_button_where_it_went_down(cx: &mut gpui::TestAppContext) {
        use std::{cell::RefCell, rc::Rc};

        use gpui::{Modifiers, MouseButton, Pixels, Point};

        type Pressed = Rc<RefCell<Vec<(&'static str, Point<Pixels>)>>>;
        struct Row(Pressed);
        impl gpui::Render for Row {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                let (row, heading) = (self.0.clone(), self.0.clone());
                div().p(px(10.)).context_press(move |at, _, _| row.borrow_mut().push(("row", at))).child(
                    div()
                        .id("heading-under-test")
                        .debug_selector(|| "heading-under-test".into())
                        .size(px(40.))
                        .context_press(move |at, _, _| heading.borrow_mut().push(("heading", at))),
                )
            }
        }

        let pressed = Pressed::default();
        let (_, cx) = cx.add_window_view({
            let pressed = pressed.clone();
            move |_, _| Row(pressed)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let heading = cx.debug_bounds("heading-under-test").expect("the heading");
        cx.simulate_mouse_down(heading.center(), MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(heading.center(), MouseButton::Left, Modifiers::none());
        assert!(pressed.borrow().is_empty(), "the left button is no context press");
        cx.simulate_mouse_down(heading.center(), MouseButton::Right, Modifiers::none());
        assert_eq!(*pressed.borrow(), [("heading", heading.center())], "the heading's, where it went down");
    }

    /// A menu's icon button opens it as the pointer goes down, once for the
    /// whole press, and from Enter.
    #[gpui::test]
    fn a_menu_button_opens_on_the_press_down_and_from_enter(cx: &mut gpui::TestAppContext) {
        use std::{cell::Cell, rc::Rc};

        use gpui::{Modifiers, MouseButton};

        struct Bar(Rc<Cell<usize>>);
        impl gpui::Render for Bar {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                let opened = self.0.clone();
                div().tab_group().p(px(10.)).child(
                    icon_button("menu-under-test", icons::FACTORY, IconSize::Standard, "Factory", cx)
                        .menu_button(false, |button| button, |_, _, _| {}, move |_, _| {
                            opened.set(opened.get() + 1)
                        }),
                )
            }
        }

        cx.update(theme::init_components);
        let opened = Rc::new(Cell::new(0));
        let (_, cx) = cx.add_window_view({
            let opened = opened.clone();
            move |_, _| Bar(opened)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let button = cx.debug_bounds("menu-under-test").expect("the button");
        cx.simulate_mouse_down(button.center(), MouseButton::Left, Modifiers::none());
        assert_eq!(opened.get(), 1, "open on the press down");
        cx.simulate_mouse_up(button.center(), MouseButton::Left, Modifiers::none());
        assert_eq!(opened.get(), 1, "the release opens nothing more");

        cx.update(|window, cx| {
            window.focus_next(cx);
            window.draw(cx).clear(cx);
        });
        let enter = gpui::Keystroke::parse("enter").unwrap();
        cx.simulate_event(gpui::KeyDownEvent {
            keystroke: enter.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(gpui::KeyUpEvent { keystroke: enter });
        assert_eq!(opened.get(), 2, "Enter opens it");
    }
}
