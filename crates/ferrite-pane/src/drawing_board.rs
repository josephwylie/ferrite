//! Drawing over a picture: the marks, the tools that make them and their
//! undo. A `Board` is the picture with its pointer; its host lays it out,
//! places its `tools`, `inks` and history, and takes its marks. The browser
//! annotation editor and the drawing sheet over a draft's image are its two
//! hosts. `flatten` puts the same marks into an image's pixels.
use crate::composer::{Composer, Role};
use ferrite_core::browser_annotations::{Drawing, Ink, Point as Spot, Rect};
use ferrite_ui::{
    components::{self, Tip},
    icons, theme,
};
use gpui::{
    canvas, div, point, prelude::*, px, rgb, size, AnyElement, App, AvailableSpace, Bounds,
    Context, Entity, FocusHandle, MouseButton, Pixels, Window,
};
use std::{cell::Cell, path::PathBuf, rc::Rc};

pub mod flatten;
pub mod label;

gpui::actions!(drawing_board, [Cancel, Undo, Redo]);

/// The context `Cancel`, `Undo` and `Redo` are bound in: a host's root, and
/// every field over the picture.
pub const KEY_CONTEXT: &str = "DrawingBoard";

/// A label's text size, and its line's height in text sizes.
const LABEL_SIZE: f64 = 16.;
const LABEL_LINE: f64 = 1.2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Pen,
    Line,
    Arrow,
    Rectangle,
    Ellipse,
    Step,
    Text,
}
impl Tool {
    fn label(self) -> &'static str {
        match self {
            Self::Pen => "Pen",
            Self::Line => "Line",
            Self::Arrow => "Arrow",
            Self::Rectangle => "Rectangle",
            Self::Ellipse => "Ellipse",
            Self::Step => "Steps",
            Self::Text => "Text",
        }
    }
}
/// What is drawn on: the file shown, and the space its marks are in.
#[derive(Clone, Debug)]
pub struct Picture {
    pub file: PathBuf,
    pub width: f64,
    pub height: f64,
    /// How long one CSS pixel of ink is in that space: marks on a picture
    /// of many pixels are as large to the eye as on one of few.
    pub unit: f64,
    /// The part the marks are about, outlined.
    pub highlight: Option<Rect>,
}

/// A label being typed where the picture was pressed.
struct Typing {
    at: Spot,
    field: Entity<Composer>,
}

pub struct Board {
    picture: Picture,
    tool: Tool,
    /// `width` is in CSS pixels, scaled by the picture's unit as it is drawn.
    ink: Ink,
    drawings: Vec<Drawing>,
    redo: Vec<Vec<Drawing>>,
    undo: Vec<Vec<Drawing>>,
    gesture: Option<Vec<Spot>>,
    typing: Option<Typing>,
    laid: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// The host's: where the keyboard is while no label is typed.
    keyboard: FocusHandle,
}

impl Board {
    /// The board over `picture`, holding `drawings` made before: undo takes
    /// those off one by one too.
    pub fn new(picture: Picture, drawings: Vec<Drawing>, ink: u32, keyboard: FocusHandle) -> Self {
        Self {
            picture,
            tool: Tool::Pen,
            ink: Ink {
                color: format!("#{ink:06x}"),
                width: 3.,
            },
            redo: vec![],
            undo: (0..drawings.len()).map(|kept| drawings[..kept].to_vec()).collect(),
            drawings,
            gesture: None,
            typing: None,
            laid: Rc::default(),
            keyboard,
        }
    }
    pub fn select_tool(&mut self, tool: Tool, cx: &mut Context<Self>) {
        self.gesture = None;
        self.commit_label(cx);
        self.tool = tool;
        cx.notify();
    }
    pub fn drawings(&self) -> &[Drawing] {
        &self.drawings
    }
    /// The marks as a host takes them, a label still being typed among them.
    pub fn finished(&mut self, cx: &mut Context<Self>) -> Vec<Drawing> {
        self.commit_label(cx);
        self.drawings.clone()
    }
    /// Whether the keyboard is in the label being typed.
    pub fn typing(&self, window: &Window, cx: &App) -> bool {
        self.typing.as_ref().is_some_and(|typing| {
            gpui::Focusable::focus_handle(typing.field.read(cx), cx).is_focused(window)
        })
    }
    /// Whether a label being typed has words that are not on the picture yet.
    pub fn half_typed(&self, cx: &App) -> bool {
        self.typing
            .as_ref()
            .is_some_and(|typing| !typing.field.read(cx).text().trim().is_empty())
    }
    pub fn picture_bounds(&self) -> Option<Bounds<Pixels>> {
        self.laid.get()
    }
    /// Where the marks lie on screen.
    pub fn marked_bounds(&self, also: Option<Rect>) -> Option<Bounds<Pixels>> {
        let laid = self.laid.get()?;
        let extent = extent(also.as_ref(), &self.drawings)?;
        Some(self.picture.on_screen(&extent, laid))
    }
    pub fn undo(&mut self, cx: &mut Context<Self>) {
        self.gesture = None;
        if let Some(previous) = self.undo.pop() {
            self.redo
                .push(std::mem::replace(&mut self.drawings, previous));
        }
        cx.notify();
    }
    pub fn redo(&mut self, cx: &mut Context<Self>) {
        self.gesture = None;
        if let Some(next) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.drawings, next));
        }
        cx.notify();
    }
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        if !self.drawings.is_empty() {
            self.checkpoint();
            self.drawings.clear();
        }
        cx.notify();
    }
    fn checkpoint(&mut self) {
        self.undo.push(self.drawings.clone());
        self.redo.clear();
    }
    fn push(&mut self, drawing: Drawing) {
        self.checkpoint();
        self.drawings.push(drawing);
    }
    fn location(&self, at: gpui::Point<Pixels>) -> Option<Spot> {
        let bounds = self.laid.get()?;
        if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
            return None;
        }
        let along = |at: Pixels, from: Pixels, length: Pixels, whole: f64| {
            (f64::from(f32::from(at - from)) / f64::from(f32::from(length)) * whole).clamp(0., whole)
        };
        Some(Spot {
            x: along(at.x, bounds.left(), bounds.size.width, self.picture.width),
            y: along(at.y, bounds.top(), bounds.size.height, self.picture.height),
        })
    }
    fn inked(&self) -> Ink {
        Ink {
            color: self.ink.color.clone(),
            width: self.ink.width * self.picture.unit,
        }
    }
    /// The mark a gesture through `points` makes; none for one that never
    /// moved, but for a step.
    fn operation(&self, points: &[Spot]) -> Option<Drawing> {
        let from = points.first()?.clone();
        let to = points.last()?.clone();
        if self.tool != Tool::Step && points.iter().all(|point| *point == from) {
            return None;
        }
        let ink = self.inked();
        let bounds = Rect {
            x: from.x.min(to.x),
            y: from.y.min(to.y),
            width: (from.x - to.x).abs(),
            height: (from.y - to.y).abs(),
        };
        Some(match self.tool {
            Tool::Pen => Drawing::Pen {
                points: points.to_vec(),
                ink,
            },
            Tool::Line => Drawing::Line { from, to, ink },
            Tool::Arrow => Drawing::Arrow { from, to, ink },
            Tool::Rectangle => Drawing::Rectangle { bounds, ink },
            Tool::Ellipse => Drawing::Ellipse { bounds, ink },
            Tool::Step => Drawing::Step {
                at: from,
                number: self
                    .drawings
                    .iter()
                    .filter_map(|drawing| match drawing {
                        Drawing::Step { number, .. } => Some(*number),
                        _ => None,
                    })
                    .max()
                    .unwrap_or(0)
                    + 1,
                ink,
            },
            Tool::Text => return None,
        })
    }
    fn press(&mut self, at: gpui::Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.commit_label(cx);
        let Some(at) = self.location(at) else {
            return;
        };
        if self.tool == Tool::Text {
            let field = cx.new(|cx| {
                let mut field = Composer::new(cx);
                field.set_role(Role::Field(Some(KEY_CONTEXT)), cx);
                field
            });
            window.focus(&gpui::Focusable::focus_handle(field.read(cx), cx), cx);
            self.typing = Some(Typing { at, field });
        } else {
            window.focus(&self.keyboard, cx);
            self.gesture = Some(vec![at]);
        }
        cx.notify();
    }
    fn follow(&mut self, at: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        let Some(at) = self.location(at) else {
            return;
        };
        if let Some(points) = self.gesture.as_mut().filter(|points| points.last() != Some(&at)) {
            points.push(at);
            cx.notify();
        }
    }
    fn finish(&mut self, at: gpui::Point<Pixels>, cx: &mut Context<Self>) {
        self.follow(at, cx);
        let Some(points) = self.gesture.take() else {
            return;
        };
        if let Some(mut drawing) = self.operation(&points) {
            if let Drawing::Step { at, number, .. } = &mut drawing {
                *at = label::placed(at.clone(), &number.to_string(), &self.picture, cx).0;
            }
            self.push(drawing);
        }
        cx.notify();
    }
    /// Put the label being typed on the picture; an empty one goes.
    fn commit_label(&mut self, cx: &mut Context<Self>) {
        let Some(Typing { at, field }) = self.typing.take() else {
            return;
        };
        let text = field.read(cx).text().split_whitespace().collect::<Vec<_>>().join(" ");
        if !text.is_empty() {
            let (at, text) = label::placed(at, &text, &self.picture, cx);
            let ink = self.inked();
            self.push(Drawing::Text { at, text, ink });
        }
        cx.notify();
    }

    /// The tools, each a tab.
    pub fn tools(&self, cx: &mut Context<Self>) -> gpui::Div {
        row().children(
            [
                Tool::Pen,
                Tool::Line,
                Tool::Arrow,
                Tool::Rectangle,
                Tool::Ellipse,
                Tool::Step,
                Tool::Text,
            ]
            .map(|tool| {
                let selector = format!("annotation-tool-{}", tool.label());
                ferrite_ui::controls::tab(
                    gpui::SharedString::from(selector.clone()),
                    tool.label(),
                    self.tool == tool,
                    cx,
                )
                .debug_selector(move || selector)
                .on_click(cx.listener(move |this, _, _, cx| this.select_tool(tool, cx)))
            }),
        )
    }
    /// The colours, a dot each, and the widths.
    pub fn inks(&self, cx: &mut Context<Self>) -> gpui::Div {
        let colors = [
            ("Red", theme::DANGER),
            ("Blue", theme::ANSI_BLUE),
            ("Green", theme::OK),
            ("White", theme::ACCENT),
        ]
        .map(|(name, color)| {
            let selector = format!("annotation-ink-{name}");
            ferrite_ui::controls::tab(
                gpui::SharedString::from(selector.clone()),
                div()
                    .size(px(theme::ICON_SM))
                    .rounded_full()
                    .bg(rgb(color)),
                self.ink.color == format!("#{color:06x}"),
                cx,
            )
            .accessibility_label(name)
            .tip(name)
            .debug_selector(move || selector)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.ink.color = format!("#{color:06x}");
                cx.notify();
            }))
        });
        let widths = [1, 3, 6].map(|width| {
            let selector = format!("annotation-width-{width}");
            ferrite_ui::controls::tab(
                gpui::SharedString::from(selector.clone()),
                format!("{width} px"),
                self.ink.width == width as f64,
                cx,
            )
            .debug_selector(move || selector)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.ink.width = width as f64;
                cx.notify();
            }))
        });
        row().children(colors).children(widths)
    }
    /// Undo and redo.
    pub fn history(&self, cx: &mut Context<Self>) -> gpui::Div {
        let door = |id: &'static str, glyph, label: &'static str, some: bool| {
            let state = if some {
                components::IconState::Plain
            } else {
                components::IconState::Disabled(None)
            };
            components::icon_button_as(id, glyph, components::IconSize::Standard, label, state, cx)
                .debug_selector(move || id.into())
        };
        row()
            .child(
                door("annotation-undo", icons::UNDO_2, "Undo", !self.undo.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
            )
            .child(
                door("annotation-redo", icons::REDO_2, "Redo", !self.redo.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| this.redo(cx))),
            )
    }

    /// The label being typed, over the picture where it was pressed.
    fn label_field(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Typing { at, field } = self.typing.as_ref()?;
        let laid = self.laid.clone();
        let picture = self.picture.clone();
        let at = at.clone();
        let mut field = div()
            .debug_selector(|| "annotation-label".into())
            .occlude()
            .w(px(theme::ATTACH_CHIP_MAX_W))
            .min_h(px(theme::CTL))
            .px(px(theme::S4))
            .py(px(theme::S2))
            .rounded(px(theme::R_CTL))
            .bg(rgb(theme::FLOAT))
            .shadow(components::lift())
            .text_color(rgb(color(&self.ink)))
            .on_action(cx.listener(|this, _: &crate::composer::Submit, window, cx| {
                this.commit_label(cx);
                window.focus(&this.keyboard, cx);
            }))
            .on_action(cx.listener(|this, _: &Cancel, window, cx| {
                this.typing = None;
                window.focus(&this.keyboard, cx);
                cx.notify();
            }))
            .child(field.clone())
            .into_any_element();
        Some(
            canvas(
                move |slot, window, cx| {
                    let extent = field.layout_as_root(
                        size(AvailableSpace::MinContent, AvailableSpace::MinContent),
                        window,
                        cx,
                    );
                    let at = laid.get().map_or(slot.origin, |laid| picture.to_screen(&at, laid));
                    let within = |at: Pixels, from: Pixels, to: Pixels, length: Pixels| {
                        at.min(to - length).max(from)
                    };
                    let at = point(
                        within(at.x, slot.left(), slot.right(), extent.width),
                        within(at.y, slot.top(), slot.bottom(), extent.height),
                    );
                    field.prepaint_at(at, window, cx);
                    field
                },
                |_, mut field, window, cx| field.paint(window, cx),
            )
            .absolute()
            .inset_0()
            .into_any_element(),
        )
    }
}

fn row() -> gpui::Div {
    div().flex().flex_wrap().items_center().gap(px(theme::S1))
}

impl Render for Board {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut drawings = self.drawings.clone();
        drawings.extend(
            self.gesture
                .as_ref()
                .and_then(|points| self.operation(points)),
        );
        let drawing = self.gesture.as_ref().map(|_| cx.entity().downgrade());
        stage(self.picture.clone(), drawings, self.laid.clone())
            .size_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                    if this
                        .laid
                        .get()
                        .is_some_and(|bounds| bounds.contains(&event.position))
                    {
                        this.press(event.position, window, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                if this.gesture.is_some() {
                    this.follow(event.position, cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseUpEvent, _, cx| {
                    this.finish(event.position, cx);
                    cx.stop_propagation();
                }),
            )
            .child(
                // A gesture goes on past the picture's edge.
                canvas(
                    |_, _, _| {},
                    move |_, _, window, _| {
                        let Some(board) = drawing else {
                            return;
                        };
                        let moved = board.clone();
                        window.on_mouse_event(move |event: &gpui::MouseMoveEvent, phase, _, cx| {
                            if phase == gpui::DispatchPhase::Capture
                                && event.pressed_button == Some(MouseButton::Left)
                            {
                                moved
                                    .update(cx, |this, cx| this.follow(event.position, cx))
                                    .ok();
                            }
                        });
                        window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, _, cx| {
                            if phase == gpui::DispatchPhase::Capture
                                && event.button == MouseButton::Left
                            {
                                board
                                    .update(cx, |this, cx| this.finish(event.position, cx))
                                    .ok();
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
            .children(self.label_field(cx))
    }
}

/// The smallest rectangle around `also` and every one of `drawings`.
fn extent(also: Option<&Rect>, drawings: &[Drawing]) -> Option<Rect> {
    let mut bounds: Option<Bounds<f64>> = None;
    let mut include = |x, y| {
        let next = Bounds {
            origin: point(x, y),
            size: size(0., 0.),
        };
        bounds = Some(bounds.map_or(next, |current| current.union(&next)));
    };
    if let Some(also) = also {
        include(also.x, also.y);
        include(also.x + also.width, also.y + also.height);
    }
    for drawing in drawings {
        match drawing {
            Drawing::Pen { points, .. } => {
                for p in points {
                    include(p.x, p.y);
                }
            }
            Drawing::Line { from, to, .. } | Drawing::Arrow { from, to, .. } => {
                include(from.x, from.y);
                include(to.x, to.y);
            }
            Drawing::Rectangle { bounds, .. } | Drawing::Ellipse { bounds, .. } => {
                include(bounds.x, bounds.y);
                include(bounds.x + bounds.width, bounds.y + bounds.height);
            }
            Drawing::Text { at, .. } | Drawing::Step { at, .. } => include(at.x, at.y),
            Drawing::Unknown => {}
        }
    }
    bounds.map(|bounds| Rect {
        x: bounds.origin.x,
        y: bounds.origin.y,
        width: bounds.size.width,
        height: bounds.size.height,
    })
}

impl Picture {
    fn to_screen(&self, spot: &Spot, laid: Bounds<Pixels>) -> gpui::Point<Pixels> {
        laid.origin
            + point(
                laid.size.width * (spot.x / self.width) as f32,
                laid.size.height * (spot.y / self.height) as f32,
            )
    }
    fn on_screen(&self, rect: &Rect, laid: Bounds<Pixels>) -> Bounds<Pixels> {
        let far = Spot {
            x: rect.x + rect.width,
            y: rect.y + rect.height,
        };
        let near = Spot { x: rect.x, y: rect.y };
        Bounds::from_corners(self.to_screen(&near, laid), self.to_screen(&far, laid))
    }
}

/// `picture` fitted to its slot with `drawings` on it; where it lies goes
/// in `laid`.
pub fn stage(
    picture: Picture,
    drawings: Vec<Drawing>,
    laid: Rc<Cell<Option<Bounds<Pixels>>>>,
) -> gpui::Div {
    let words = drawings.iter().filter_map(words).collect::<Vec<_>>();
    div()
        .debug_selector(|| "annotation-stage".into())
        .relative()
        .flex_1()
        .min_h(px(theme::LH_LG * 4.))
        .w_full()
        .overflow_hidden()
        .child(
            canvas(
                move |slot, window, cx| {
                    let scale = (f32::from(slot.size.width) / picture.width as f32)
                        .min(f32::from(slot.size.height) / picture.height as f32);
                    let extent = size(
                        px(picture.width as f32 * scale),
                        px(picture.height as f32 * scale),
                    );
                    let bounds = Bounds {
                        origin: slot.center() - point(extent.width / 2., extent.height / 2.),
                        size: extent,
                    };
                    laid.set(Some(bounds));
                    let mut image = gpui::img(picture.file.clone())
                        .object_fit(gpui::ObjectFit::Fill)
                        .size_full()
                        .into_any_element();
                    image.prepaint_as_root(
                        bounds.origin,
                        extent.map(AvailableSpace::Definite),
                        window,
                        cx,
                    );
                    let text = px((LABEL_SIZE * picture.unit) as f32 * scale);
                    let labels = words
                        .into_iter()
                        .map(|(at, words, ink)| {
                            let mut label = div()
                                .font_family(theme::FONT_UI)
                                .font_weight(theme::W_LABEL)
                                .whitespace_nowrap()
                                .text_color(rgb(color(&ink)))
                                .text_size(text)
                                .line_height(text * LABEL_LINE as f32)
                                .child(words)
                                .into_any_element();
                            label.prepaint_as_root(
                                picture.to_screen(&at, bounds),
                                size(AvailableSpace::MaxContent, AvailableSpace::MinContent),
                                window,
                                cx,
                            );
                            label
                        })
                        .collect::<Vec<_>>();
                    (image, labels, bounds, picture)
                },
                move |_, (mut image, labels, bounds, picture), window, cx| {
                    image.paint(window, cx);
                    window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                        if let Some(highlight) = &picture.highlight {
                            let fill: gpui::Hsla = rgb(theme::ACCENT).into();
                            window.paint_quad(gpui::fill(
                                picture.on_screen(highlight, bounds),
                                fill.opacity(0.1),
                            ));
                            let outline = Drawing::Rectangle {
                                bounds: highlight.clone(),
                                ink: Ink {
                                    color: format!("#{:06x}", theme::ACCENT),
                                    width: 2. * picture.unit,
                                },
                            };
                            paint(&outline, bounds, &picture, window);
                        }
                        for drawing in &drawings {
                            paint(drawing, bounds, &picture, window);
                        }
                        for mut label in labels {
                            label.paint(window, cx);
                        }
                    });
                },
            )
            .size_full(),
        )
}

fn color(ink: &Ink) -> u32 {
    u32::from_str_radix(ink.color.trim_start_matches('#'), 16).unwrap_or(theme::DANGER)
}
/// What a label or a step says, and where.
fn words(drawing: &Drawing) -> Option<(Spot, String, Ink)> {
    match drawing {
        Drawing::Text { at, text, ink } => Some((at.clone(), text.clone(), ink.clone())),
        Drawing::Step { at, number, ink } => Some((at.clone(), number.to_string(), ink.clone())),
        _ => None,
    }
}

/// The line a drawing's ink follows on a picture of `unit`; none for words.
fn outline(drawing: &Drawing, unit: f64) -> Option<(Vec<Spot>, &Ink)> {
    Some(match drawing {
        Drawing::Pen { points, ink } => (points.clone(), ink),
        Drawing::Line { from, to, ink } | Drawing::Arrow { from, to, ink } => {
            let mut points = vec![from.clone(), to.clone()];
            if matches!(drawing, Drawing::Arrow { .. }) {
                let angle = (to.y - from.y).atan2(to.x - from.x);
                let length = 10. * unit + ink.width * 2.;
                for turn in [-0.5, 0.5] {
                    points.push(Spot {
                        x: to.x - length * (angle + turn).cos(),
                        y: to.y - length * (angle + turn).sin(),
                    });
                    points.push(to.clone());
                }
            }
            (points, ink)
        }
        Drawing::Rectangle { bounds: r, ink } => (
            vec![
                Spot { x: r.x, y: r.y },
                Spot {
                    x: r.x + r.width,
                    y: r.y,
                },
                Spot {
                    x: r.x + r.width,
                    y: r.y + r.height,
                },
                Spot {
                    x: r.x,
                    y: r.y + r.height,
                },
                Spot { x: r.x, y: r.y },
            ],
            ink,
        ),
        Drawing::Ellipse { bounds: r, ink } => (
            (0..=64)
                .map(|i| {
                    let a = i as f64 / 64. * std::f64::consts::TAU;
                    Spot {
                        x: r.x + r.width / 2. + r.width / 2. * a.cos(),
                        y: r.y + r.height / 2. + r.height / 2. * a.sin(),
                    }
                })
                .collect(),
            ink,
        ),
        Drawing::Text { .. } | Drawing::Step { .. } | Drawing::Unknown => return None,
    })
}

fn paint(drawing: &Drawing, laid: Bounds<Pixels>, picture: &Picture, window: &mut Window) {
    let Some((points, ink)) = outline(drawing, picture.unit) else {
        return;
    };
    let mut path =
        gpui::PathBuilder::stroke(laid.size.width * (ink.width / picture.width) as f32);
    for (index, spot) in points.iter().enumerate() {
        if index == 0 {
            path.move_to(picture.to_screen(spot, laid));
        } else {
            path.line_to(picture.to_screen(spot, laid));
        }
    }
    if let Ok(path) = path.build() {
        let color: gpui::Hsla = rgb(color(ink)).into();
        window.paint_path(path, color);
    }
}
