//! The Workflows surface, which the editor's view draws and whose presses
//! it says as `WorkflowsEvent`s: its head with the Workflows' picker, the
//! draft's problems, the outline of Steps with their routes, and the empty
//! state. The Factory head's surface tabs are the Factory view's.

use ferrite_core::factory_board::{Approver, Destination, RouteKind, Step};
use gpui::component::Disableable as _;
use gpui::prelude::*;
use gpui::{
    div, px, rgb, AnyElement, ClickEvent, Context, Div, MouseButton, MouseDownEvent, SharedString,
    Window,
};

use super::pickers::{model_name, template_picks};
use super::{
    provider_mark, Inspected, StepDrag, StepDragPreview, WorkflowsEvent, WorkflowsInputs,
    WorkflowsView, OUTLINE_W,
};
use crate::field::Field;
use crate::picker::Trigger;

impl WorkflowsView {
    /// The Workflows surface: its head, the draft's problems, the outline
    /// and the inspector; while the Project has no Workflow, the empty
    /// state.
    pub(super) fn surface(
        &self,
        inputs: Option<WorkflowsInputs>,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        use ferrite_ui::theme::*;
        let Some(inputs) = inputs else {
            return div()
                .debug_selector(|| "workflows-empty".into())
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(S4))
                .child(
                    div()
                        .font_weight(W_LABEL)
                        .text_color(rgb(TEXT))
                        .child("No workflows yet"),
                )
                .child(
                    div()
                        .text_size(px(T_SM))
                        .text_color(rgb(TEXT_2))
                        .child(
                            "A workflow is your process: agents in order. Start Blank or from \
                             the Issue to reviewed PR template.",
                        ),
                )
                .child(self.new_workflow_button(cx));
        };
        let problems = &inputs.problems;
        let unsaved = inputs.unsaved;
        let version = match inputs.saved {
            Some(saved) if unsaved => format!("version {saved} \u{b7} edited"),
            Some(saved) => format!("version {saved}"),
            None => "not saved".into(),
        };
        let runnable = inputs.saved.is_some() && problems.is_empty();
        let save_disabled = !unsaved || !problems.is_empty();
        let picker = Trigger::default();
        let head = div()
            .debug_selector(|| "workflows-head".into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(S4))
            .h(px(CTL + S6))
            .px(px(S6))
            .border_b_1()
            .border_color(LINE)
            .child(
                div()
                    .id("workflow-picker")
                    .debug_selector(|| "workflow-picker".into())
                    .flex()
                    .items_center()
                    .gap(px(S2))
                    .px(px(S4))
                    .h(px(CTL))
                    .rounded(px(R_CTL))
                    .cursor_pointer()
                    .hover(|picker| picker.bg(HOVER))
                    .font_weight(W_LABEL)
                    .child(SharedString::from(inputs.title.clone()))
                    .child(ferrite_ui::icons::icon(
                        ferrite_ui::icons::CHEVRON_DOWN,
                        ICON,
                        TEXT_2,
                    ))
                    .relative()
                    .child(picker.probe())
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |_, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            cx.emit(WorkflowsEvent::Workflows {
                                trigger: picker.clone(),
                                at: event.position,
                            });
                        }),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "workflow-version".into())
                    .px(px(S3))
                    .rounded(px(R_CTL))
                    .border_1()
                    .border_color(LINE)
                    .text_size(px(T_SM))
                    .text_color(rgb(TEXT_2))
                    .child(SharedString::from(version)),
            )
            .child(div().flex_1())
            .child(self.new_workflow_button(cx))
            .child(
                ferrite_ui::components::text_button(
                    "workflow-run",
                    ferrite_ui::components::ButtonKind::Plain,
                    ferrite_ui::components::led(
                        ferrite_ui::icons::ARROW_RIGHT,
                        "Run task",
                        ferrite_ui::components::ButtonKind::Plain.ink(),
                    ),
                    false,
                    cx,
                )
                .debug_selector(|| "workflow-run".into())
                .disabled(!runnable)
                .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(WorkflowsEvent::Run);
                })),
            )
            .child(
                ferrite_ui::form::primary_button(
                    "workflow-save",
                    if unsaved { "Save" } else { "Saved" },
                    save_disabled,
                    cx,
                )
                .debug_selector(|| "workflow-save".into())
                .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(WorkflowsEvent::Save);
                })),
            );

        let listed = (!problems.is_empty()).then(|| {
            let mut list = div()
                .debug_selector(|| "workflow-problems".into())
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(S1))
                .px(px(S6))
                .py(px(S4))
                .border_b_1()
                .border_color(LINE)
                .text_size(px(T_SM))
                .child(div().font_weight(W_LABEL).text_color(rgb(WARN)).child(
                    SharedString::from(match problems.len() {
                        1 => "1 problem: it cannot be saved or run until fixed".to_string(),
                        n => format!("{n} problems: it cannot be saved or run until fixed"),
                    }),
                ));
            for (at, problem) in problems.iter().enumerate() {
                let step = problem.step.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("workflow-problem-{at}")))
                        .debug_selector(move || format!("workflow-problem-{at}"))
                        .text_color(rgb(TEXT))
                        .when(step.is_some(), |row| row.cursor_pointer())
                        .child(SharedString::from(problem.message.clone()))
                        .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                            if let Some(step) = step.clone() {
                                cx.emit(WorkflowsEvent::Select(step));
                            }
                        })),
                );
            }
            list
        });

        div()
            .debug_selector(|| "workflows".into())
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(head)
            .children(listed)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .child(self.outline(&inputs, window, cx))
                    .child(self.inspector(&inputs, window, cx)),
            )
    }

    /// `New workflow`: the templates' picker.
    fn new_workflow_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        use ferrite_ui::theme::*;
        let trigger = Trigger::default();
        div()
            .id("workflow-new")
            .debug_selector(|| "workflow-new".into())
            .flex()
            .items_center()
            .gap(px(S3))
            .h(px(CTL))
            .pl(px(S4))
            .pr(px(S4))
            .rounded(px(R_CTL))
            .bg(SEL)
            .hover(|button| button.bg(SEL))
            .cursor_pointer()
            .text_size(px(T_MD))
            .font_weight(W_LABEL)
            .text_color(rgb(TEXT))
            .child(ferrite_ui::icons::icon(
                ferrite_ui::icons::PLUS,
                ICON,
                TEXT,
            ))
            .child("New workflow")
            .relative()
            .child(trigger.probe())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(WorkflowsEvent::Picks {
                        picks: template_picks(),
                        trigger: trigger.clone(),
                        at: event.position,
                    });
                }),
            )
    }

    /// The outline: the Workflow's name, then each Step's row with its
    /// routes, in order. No box round a row; the chosen row is filled.
    pub(super) fn outline(
        &self,
        inputs: &WorkflowsInputs,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use ferrite_ui::theme::*;
        let draft = &inputs.draft;
        let problems = &inputs.problems;
        let approval_shown = self.inspected == Inspected::Approval;
        // While the start or the approval settings show, no Step's row
        // is the chosen one.
        let shown = inputs
            .step
            .clone()
            .filter(|_| self.inspected == Inspected::Step);
        let name_field = Field::WorkflowName(inputs.workflow.clone());
        let mut outline = div()
            .id("outline")
            .debug_selector(|| "outline".into())
            .track_focus(&self.outline_focus)
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(OUTLINE_W))
            .min_h_0()
            .gap(px(S2))
            .p(px(S6))
            .border_r_1()
            .border_color(LINE)
            .overflow_y_scroll()
            .track_scroll(&self.outline_scroll)
            .on_key_down(cx.listener(|editor, event: &gpui::KeyDownEvent, _, cx| {
                editor.outline_key(&event.keystroke, cx)
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|editor, _: &MouseDownEvent, _, cx| {
                    editor.focused = None;
                    cx.emit(WorkflowsEvent::Focused);
                }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .children(self.input(&name_field, "Workflow name", window, cx))
                    .child(self.start_row(inputs, cx))
                    .child(
                        div()
                            .flex()
                            .gap(px(S4))
                            .pt(px(S4))
                            .text_size(px(T_SM))
                            .text_color(rgb(TEXT_2))
                            .child(div().font_weight(W_LABEL).child("Agents, in order"))
                            .child("\u{201c}Next agent\u{201d} follows this order"),
                    ),
            );
        for (at, step) in draft.steps.iter().enumerate() {
            let flagged = problems
                .iter()
                .any(|problem| problem.step.as_deref() == Some(step.id.as_str()));
            outline = outline.child(Self::outline_row(
                inputs,
                step,
                at,
                shown.as_deref() == Some(step.id.as_str()),
                flagged,
                cx,
            ));
        }
        let approval_flagged = problems.iter().any(|problem| problem.approval);
        let approval = &draft.approval;
        let decides = match approval.by {
            Approver::Human => "You approve".to_string(),
            Approver::Agent => match approval.step.as_deref().and_then(|id| draft.step(id))
            {
                Some(step) => format!("{} decides", step.name),
                None => "An agent decides".into(),
            },
        };
        outline
            .child(
                div()
                    .id("outline-approval")
                    .debug_selector(move || {
                        match (approval_shown, approval_flagged) {
                            (true, true) => "outline-approval-selected-flagged",
                            (true, false) => "outline-approval-selected",
                            (false, true) => "outline-approval-flagged",
                            (false, false) => "outline-approval",
                        }
                        .into()
                    })
                    .mt(px(S4))
                    .flex()
                    .items_center()
                    .gap(px(S4))
                    .px(px(S4))
                    .h(px(LH_LG + S4))
                    .rounded(px(R_CTL))
                    .cursor_pointer()
                    .when(approval_shown, |row| row.bg(SEL))
                    .when(!approval_shown, |row| row.hover(|row| row.bg(HOVER)))
                    .child(div().font_weight(W_LABEL).child("Approval"))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(T_SM))
                            .text_color(rgb(if approval_flagged {
                                DANGER
                            } else {
                                TEXT_2
                            }))
                            .child(SharedString::from(decides)),
                    )
                    .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        cx.emit(WorkflowsEvent::Approval)
                    })),
            )
            .child(
                div().pt(px(S4)).child(
                    ferrite_ui::components::ghost_button("outline-add", "+ Add agent", cx)
                        .debug_selector(|| "outline-add".into())
                        .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
                            cx.stop_propagation();
                            cx.emit(WorkflowsEvent::Add);
                        })),
                ),
            )
            .into_any_element()
    }

    fn outline_row(
        inputs: &WorkflowsInputs,
        step: &Step,
        at: usize,
        selected: bool,
        flagged: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use ferrite_ui::theme::*;
        let id = step.id.clone();
        let key = format!("outline-row-{}", step.id);
        let name = if step.name.trim().is_empty() {
            "Untitled agent".to_string()
        } else {
            step.name.clone()
        };
        let provider = step.agent.provider;
        let mut meta = vec![match &step.agent.model {
            Some(model) => model_name(inputs.models(provider), model),
            None => provider.to_string(),
        }];
        if let Some(effort) = &step.agent.effort {
            meta.push(effort.clone());
        }
        match step.skills.len() {
            0 => {}
            1 => meta.push("1 skill".into()),
            n => meta.push(format!("{n} skills")),
        }
        if step.fresh {
            meta.push("starts fresh".into());
        }
        let route = |kind: RouteKind, to: &Destination, cx: &mut Context<Self>| {
            let trigger = Trigger::default();
            let label = inputs.draft.route_label(&step.id, to);
            let broken = inputs.draft.broken(&step.id, to).is_some();
            let which = kind.word();
            let selector = format!(
                "outline-route-{}-{which}{}",
                step.id,
                if broken { "-flagged" } else { "" }
            );
            let step_id = step.id.clone();
            div()
                .flex()
                .items_center()
                .gap(px(S4))
                .text_size(px(T_SM))
                .child(
                    div()
                        .w(px(132.))
                        .flex_shrink_0()
                        .text_color(rgb(TEXT_2))
                        .child(kind.label()),
                )
                .child(
                    div()
                        .id(SharedString::from(selector.clone()))
                        .debug_selector(move || selector.clone())
                        .flex()
                        .items_center()
                        .gap(px(S2))
                        .px(px(S2))
                        .rounded(px(R_CTL))
                        .cursor_pointer()
                        .hover(|route| route.bg(HOVER))
                        .text_color(rgb(if broken { DANGER } else { TEXT }))
                        .when(broken, |route| {
                            route.child(ferrite_ui::icons::icon(
                                ferrite_ui::icons::WARNING,
                                ICON,
                                DANGER,
                            ))
                        })
                        .child(SharedString::from(label))
                        .child(ferrite_ui::icons::icon(
                            ferrite_ui::icons::CHEVRON_DOWN,
                            ICON,
                            TEXT_2,
                        ))
                        .relative()
                        .child(trigger.probe())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |_, event: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                cx.emit(WorkflowsEvent::Route {
                                    step: step_id.clone(),
                                    kind,
                                    trigger: trigger.clone(),
                                    at: event.position,
                                });
                            }),
                        ),
                )
        };
        // One route per merge result when it routes by them (#223).
        let routes: Vec<_> = step
            .routes()
            .into_iter()
            .map(|(kind, to)| route(kind, to, cx))
            .collect();
        let more_id = step.id.clone();
        let more_key = format!("{key}-more");
        let more = Trigger::default();
        let drag = StepDrag::new(step.id.clone(), SharedString::from(name.clone()));
        let select = id.clone();
        div()
            .id(SharedString::from(key.clone()))
            .debug_selector({
                let key = if selected {
                    format!("{key}-selected")
                } else {
                    key.clone()
                };
                move || key.clone()
            })
            .flex()
            .gap(px(S4))
            .px(px(S4))
            .py(px(S4))
            .rounded(px(R_CTL))
            .cursor_pointer()
            .map(|row| {
                if selected {
                    row.bg(SEL)
                } else {
                    row.hover(|row| row.bg(HOVER))
                }
            })
            .on_drag(drag, |drag: &StepDrag, _, _, cx| {
                let name = drag.name.clone();
                cx.new(|_| StepDragPreview(name))
            })
            .drag_over::<StepDrag>(|style, _, _, _| style.bg(SEL))
            .on_drop(cx.listener(move |_, drag: &StepDrag, _, cx| {
                cx.emit(WorkflowsEvent::Drop {
                    drag: drag.clone(),
                    onto: at,
                })
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _: &MouseDownEvent, _, cx| {
                    cx.emit(WorkflowsEvent::Select(select.clone()))
                }),
            )
            .child(
                div()
                    .w(px(S6))
                    .flex_shrink_0()
                    .text_color(rgb(TEXT_2))
                    .child(SharedString::from((at + 1).to_string())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(S2))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S4))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(W_LABEL)
                                    .text_color(rgb(TEXT))
                                    .child(SharedString::from(name)),
                            )
                            .when(flagged, |line| {
                                line.child(ferrite_ui::icons::icon(
                                    ferrite_ui::icons::WARNING,
                                    ICON,
                                    WARN,
                                ))
                            })
                            .child(
                                div()
                                    .id(SharedString::from(more_key.clone()))
                                    .debug_selector(move || more_key.clone())
                                    .px(px(S2))
                                    .rounded(px(R_CTL))
                                    .hover(|more| more.bg(HOVER))
                                    .child(ferrite_ui::icons::icon(
                                        ferrite_ui::icons::ELLIPSIS,
                                        ICON,
                                        TEXT_2,
                                    ))
                                    .relative()
                                    .child(more.probe())
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |_, event: &MouseDownEvent, _, cx| {
                                            cx.stop_propagation();
                                            cx.emit(WorkflowsEvent::RowMenu {
                                                step: more_id.clone(),
                                                trigger: more.clone(),
                                                at: event.position,
                                            });
                                        }),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(S2))
                            .text_size(px(T_SM))
                            .text_color(rgb(TEXT_2))
                            .child(provider_mark(step.agent.provider))
                            .child(SharedString::from(meta.join(" \u{b7} "))),
                    )
                    .children(routes),
            )
            .into_any_element()
    }

    /// The outline's row for the start, above the agents.
    fn start_row(&self, inputs: &WorkflowsInputs, cx: &mut Context<Self>) -> AnyElement {
        use ferrite_ui::theme::*;
        let selected = self.inspected == Inspected::Start;
        let key = if selected {
            "outline-start-selected"
        } else {
            "outline-start"
        };
        let start = &inputs.draft.start;
        let mut said = start.kind.label().to_string();
        if start.kind.automatic() {
            said = format!(
                "{said} \u{b7} automatic starts {}",
                inputs.switch.word().to_lowercase()
            );
        }
        div()
            .id("outline-start")
            .debug_selector(move || key.into())
            .flex()
            .items_center()
            .gap(px(S4))
            .px(px(S4))
            .py(px(S3))
            .rounded(px(R_CTL))
            .cursor_pointer()
            .map(|row| {
                if selected {
                    row.bg(SEL)
                } else {
                    row.hover(|row| row.bg(HOVER))
                }
            })
            .child(
                div()
                    .flex_shrink_0()
                    .font_weight(W_LABEL)
                    .text_color(rgb(TEXT))
                    .child("Tasks start"),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(T_SM))
                    .text_color(rgb(TEXT_2))
                    .child(SharedString::from(said)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(WorkflowsEvent::Start);
                }),
            )
            .into_any_element()
    }
}
