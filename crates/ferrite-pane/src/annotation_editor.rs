//! Feedback on retained evidence. This surface never owns a live BrowserView.
//! The local display cache is separate from the immutable Server receipt.
use crate::composer::{Composer, Edited, Role};
use crate::drawing_board::{self, Board, Cancel, Picture};
use ferrite_core::browser_annotations::{
    Annotation, Drawing, LiveScreenshot, Rect, Selection, Viewport,
};
use ferrite_ui::{components, icons, theme};
use gpui::{
    canvas, div, point, prelude::*, px, rgb, size, AnyElement, App, AvailableSpace, Bounds,
    Context, Entity, EventEmitter, Pixels, Window,
};
use std::{path::PathBuf, rc::Rc};

pub enum EditorEvent {
    Added {
        comment: String,
        drawings: Vec<Drawing>,
    },
    Cancelled,
}
pub struct AnnotationEditor {
    retained: Annotation,
    comment: Entity<Composer>,
    /// The capture and the marks on it, or why it cannot be shown.
    board: Result<Entity<Board>, &'static str>,
    options_expanded: bool,
}
impl EventEmitter<EditorEvent> for AnnotationEditor {}
impl gpui::Focusable for AnnotationEditor {
    fn focus_handle(&self, cx: &App) -> gpui::FocusHandle {
        gpui::Focusable::focus_handle(self.comment.read(cx), cx)
    }
}
impl AnnotationEditor {
    pub fn new(retained: Annotation, local_image: PathBuf, cx: &mut Context<Self>) -> Self {
        let comment = cx.new(|cx| {
            let mut field = Composer::new(cx);
            field.set_role(Role::Field(Some(drawing_board::KEY_CONTEXT)), cx);
            field.set_visible_row_limit(4, cx);
            field.set(retained.comment().into(), cx);
            field
        });
        cx.subscribe(&comment, |_, _, _: &Edited, cx| cx.notify())
            .detach();
        let keyboard = gpui::Focusable::focus_handle(comment.read(cx), cx);
        let board = picture(&retained, local_image).map(|picture| {
            let board =
                cx.new(|_| Board::new(picture, retained.drawings().to_vec(), theme::ACCENT, keyboard));
            cx.observe(&board, |_, _, cx| cx.notify()).detach();
            board
        });
        Self {
            retained,
            comment,
            board,
            options_expanded: false,
        }
    }
}
fn action(
    id: &'static str,
    label: &'static str,
    cx: &App,
) -> gpui::component::button::Button {
    components::text_button(id, components::ButtonKind::Plain, label, false, cx)
}

fn control_group() -> gpui::Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(theme::S1))
        .p(px(theme::S2))
        .rounded(px(theme::R_CARD))
        .bg(rgb(theme::FLOAT))
}

/// The part of the page the feedback is about.
fn selected(annotation: &Annotation) -> Option<Rect> {
    match &annotation.capture().selection {
        Selection::Region {
            x,
            y,
            width,
            height,
        } => Some(Rect {
            x: *x,
            y: *y,
            width: *width,
            height: *height,
        }),
        Selection::Element { context } => Some(context.bounds_css.clone()),
        Selection::Live { feedback } => match &feedback.screenshot {
            LiveScreenshot::Captured { crop } => Some(Rect {
                x: 0.,
                y: 0.,
                width: crop.width,
                height: crop.height,
            }),
            LiveScreenshot::Unavailable { .. } => None,
        },
        Selection::Unknown => None,
    }
}

fn editor_position(
    viewport: Bounds<Pixels>,
    target: Bounds<Pixels>,
    extent: gpui::Size<Pixels>,
) -> gpui::Point<Pixels> {
    let gap = px(8.);
    let candidates = [
        point(target.right() + gap, target.top()),
        point(target.left() - extent.width - gap, target.top()),
        point(target.right() - extent.width, target.bottom() + gap),
        point(
            target.right() - extent.width,
            target.top() - extent.height - gap,
        ),
    ];
    let overflow = |p: gpui::Point<Pixels>| {
        (viewport.left() - p.x).max(px(0.))
            + (viewport.top() - p.y).max(px(0.))
            + (p.x + extent.width - viewport.right()).max(px(0.))
            + (p.y + extent.height - viewport.bottom()).max(px(0.))
    };
    let best = candidates
        .into_iter()
        .reduce(|best, candidate| {
            if overflow(candidate) < overflow(best) {
                candidate
            } else {
                best
            }
        })
        .unwrap();
    point(
        best.x.clamp(
            viewport.left() + gap,
            (viewport.right() - extent.width - gap).max(viewport.left() + gap),
        ),
        best.y.clamp(
            viewport.top() + gap,
            (viewport.bottom() - extent.height - gap).max(viewport.top() + gap),
        ),
    )
}

impl Render for AnnotationEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let board = self.board.as_ref().ok().cloned();
        let (tools, inks, history) = match &board {
            Some(board) => board.update(cx, |board, cx| {
                (
                    control_group().child(board.tools(cx)),
                    board.inks(cx),
                    board.history(cx),
                )
            }),
            None => (div(), div(), div()),
        };
        let clear = board.clone().map(|board| {
            action("annotation-clear", "Clear drawings", cx).on_click(move |_, _, cx| {
                board.update(cx, |board, cx| board.clear(cx));
            })
        });
        let history = history
            .children(clear)
            .child(
                action("annotation-cancel", "Cancel", cx)
                    .debug_selector(|| "annotation-cancel".into())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(EditorEvent::Cancelled))),
            );
        let about = board.clone().map(|board| (board, selected(&self.retained)));
        let stage = match board {
            Some(board) => board.into_any_element(),
            None => notice(self.board.as_ref().err().copied()),
        };
        let focused = gpui::Focusable::focus_handle(self.comment.read(cx), cx).is_focused(window);
        let comment = div()
            .relative()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h(px(32.))
            .max_h(px(96.))
            .py(px(6.))
            .border_b_1()
            .border_color(if focused {
                rgb(theme::ACCENT).into()
            } else {
                gpui::Hsla::transparent_black()
            })
            .text_size(px(14.))
            .line_height(px(20.))
            .debug_selector(|| "annotation-comment".into())
            .when(self.comment.read(cx).is_empty(), |field| {
                field.child(
                    div()
                        .absolute()
                        .top(px(6.))
                        .left_0()
                        .text_color(rgb(theme::TEXT_2))
                        .child("Describe the change…"),
                )
            })
            .child(self.comment.clone());
        let composer = div()
            .id("annotation-popover")
            .debug_selector(|| "annotation-popover".into())
            .occlude()
            .flex()
            .flex_col()
            .min_w_0()
            .overflow_y_scroll()
            .rounded(px(theme::R_CARD))
            .bg(rgb(theme::FLOAT))
            .shadow(components::lift())
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .p(px(8.))
                    .child(
                        components::icon_button_as(
                            "annotation-options",
                            icons::LIST_FILTER,
                            components::IconSize::Standard,
                            "Options",
                            components::IconState::Toggle(self.options_expanded),
                            cx,
                        )
                        .debug_selector(|| "annotation-options".into())
                        .on_click(cx.listener(|this, _, _, cx| {
                                this.options_expanded = !this.options_expanded;
                                cx.notify();
                            })),
                    )
                    .child(comment)
                    .child(
                        components::text_button(
                            "annotation-add",
                            components::ButtonKind::Primary,
                            "Attach",
                            false,
                            cx,
                        )
                        .debug_selector(|| "annotation-add".into())
                        .on_click(cx.listener(|this, _, _, cx| {
                            let drawings = match &this.board {
                                Ok(board) => board.update(cx, |board, cx| board.finished(cx)),
                                Err(_) => this.retained.drawings().to_vec(),
                            };
                            cx.emit(EditorEvent::Added {
                                comment: this.comment.read(cx).text().to_owned(),
                                drawings,
                            });
                        })),
                    ),
            )
            .when(self.options_expanded, |popover| {
                popover.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .p(px(8.))
                        .border_t_1()
                        .border_color(theme::LINE)
                        .child(inks)
                        .child(history),
                )
            });
        let chrome = canvas(
            move |bounds, window, cx| {
                let available_width = (bounds.size.width - px(16.)).max(px(1.));
                let mut tools = tools
                    .max_w(available_width)
                    .shadow(components::lift())
                    .into_any_element();
                let toolbar_size = tools.layout_as_root(
                    size(AvailableSpace::MaxContent, AvailableSpace::MinContent),
                    window,
                    cx,
                );
                tools.prepaint_at(
                    bounds.origin + point((bounds.size.width - toolbar_size.width) / 2., px(10.)),
                    window,
                    cx,
                );
                let mut composer = composer
                    .w(px(360.).min(available_width))
                    .max_h((bounds.size.height - px(16.)).max(px(1.)))
                    .into_any_element();
                let extent = composer.layout_as_root(
                    size(AvailableSpace::MinContent, AvailableSpace::MinContent),
                    window,
                    cx,
                );
                let target = about
                    .and_then(|(board, selected)| board.read(cx).marked_bounds(selected))
                    .unwrap_or(Bounds {
                        origin: bounds.center(),
                        size: size(px(0.), px(0.)),
                    });
                composer.prepaint_at(editor_position(bounds, target, extent), window, cx);
                (tools, composer)
            },
            |_, (mut tools, mut composer), window, cx| {
                tools.paint(window, cx);
                composer.paint(window, cx);
            },
        )
        .absolute()
        .inset_0();
        div()
            .id("annotation-editor")
            .debug_selector(|| "annotation-editor".into())
            .relative()
            .size_full()
            .min_w_0()
            .overflow_hidden()
            .key_context(drawing_board::KEY_CONTEXT)
            .on_action(cx.listener(|_, _: &Cancel, _, cx| {
                cx.emit(EditorEvent::Cancelled);
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(|_, event: &gpui::KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(EditorEvent::Cancelled);
                    cx.stop_propagation();
                }
            }))
            .flex()
            .flex_col()
            .font_family(theme::FONT_UI)
            .text_size(px(14.))
            .line_height(px(20.))
            .text_color(rgb(theme::TEXT))
            .child(stage)
            .child(chrome)
    }
}

fn display_viewport(annotation: &Annotation) -> Viewport {
    if let Selection::Live { feedback } = &annotation.capture().selection {
        if let LiveScreenshot::Captured { crop } = &feedback.screenshot {
            return Viewport {
                width_css: crop.width,
                height_css: crop.height,
                device_scale: annotation.capture().viewport.device_scale,
            };
        }
    }
    annotation.capture().viewport.clone()
}

pub fn annotation_context(annotation: &Annotation) -> AnyElement {
    let mut context = div().flex().flex_col().gap(px(theme::S4));
    if let Selection::Live { feedback } = &annotation.capture().selection {
        if let LiveScreenshot::Unavailable { reason } = &feedback.screenshot {
            context = context.child(format!("Screenshot unavailable. {reason}"));
        }
        for target in &feedback.elements {
            let label = target
                .element
                .component_name
                .as_deref()
                .unwrap_or(&target.element.tag_name);
            context = context.child(format!(
                "{label} · {}",
                target.element.selector.as_deref().unwrap_or("Element")
            ));
            if let Some(source) = &target.element.source {
                if let Some(file) = &source.file_name {
                    context = context.child(format!("{file}:{}", source.line_number.unwrap_or(1)));
                }
            }
        }
        if !feedback.regions.is_empty() {
            context = context.child(format!("{} region targets", feedback.regions.len()));
        }
        if !feedback.strokes.is_empty() {
            context = context.child(format!("{} drawn strokes", feedback.strokes.len()));
        }
        for change in &feedback.style_changes {
            context = context.child(format!(
                "{}: {} → {}",
                change.property, change.previous_value, change.value
            ));
        }
    }
    context.into_any_element()
}

/// Review the recorded selection and operations without consulting a live page.
pub fn annotation_stage(annotation: &Annotation, local_image: PathBuf) -> AnyElement {
    match picture(annotation, local_image) {
        Ok(picture) => {
            drawing_board::stage(picture, annotation.drawings().to_vec(), Rc::default())
                .into_any_element()
        }
        Err(why) => notice(Some(why)),
    }
}

fn notice(why: Option<&'static str>) -> AnyElement {
    div().flex_1().children(why).into_any_element()
}

/// The retained capture as a board shows it, or why it cannot be shown.
fn picture(annotation: &Annotation, local_image: PathBuf) -> Result<Picture, &'static str> {
    let viewport = display_viewport(annotation);
    let shown = |length: f64| length.is_finite() && length > 0.;
    if !shown(viewport.width_css) || !shown(viewport.height_css) {
        return Err("Capture geometry is unavailable. Capture the page again.");
    }
    if !local_image.is_file() {
        return Err("The retained image is unavailable. Reopen the annotation to try again.");
    }
    if matches!(annotation.capture().selection, Selection::Unknown) {
        return Err("This selection requires a newer Ferrite version.");
    }
    let live = matches!(annotation.capture().selection, Selection::Live { .. });
    Ok(Picture {
        file: local_image,
        width: viewport.width_css,
        height: viewport.height_css,
        unit: 1.,
        highlight: selected(annotation).filter(|_| !live),
    })
}

#[cfg(test)]
mod tests;
