//! The Factory's Coordinator surface (#224): the Coordinator's ordinary
//! transcript and Composer, its Provider, model and effort, and the
//! proposals it raised as cards the operator accepts or dismisses.
//!
//! The Coordinator is an ordinary owned Thread the Server starts on the
//! operator's first word; until then the surface shows an empty
//! conversation and a field whose Send starts it. Once it runs, its Pane
//! is the one the window already holds, handed in as its cell
//! (`ferrite_pane::cell::CellSlot`) and drawn here as a Task's Worker tab
//! draws a Worker's. A proposal changes nothing until accepted.
//!
//! `CoordinatorView` owns the opening field (ADR 0041), held by the
//! Factory. It reads the Coordinator and its proposals through a `Source`
//! the window makes over itself and a test over a fixture
//! (`CoordinatorInputs`); what is pressed it says as a `CoordinatorEvent`,
//! since every change is a Server ask (`cockpit/coordinator.rs`).

use ferrite_core::factory_board::{Agent, ProposalId, ProposalStatus, TaskId};
use ferrite_core::provider::Provider;
use ferrite_pane::cell::CellSlot;
use ferrite_pane::composer::{Composer, Role};
use ferrite_ui::source::Source;
use gpui::prelude::*;
use gpui::{
    div, px, rgb, AnyElement, App, ClickEvent, Context, Div, Entity, EventEmitter, FocusHandle,
    Focusable, MouseButton, Pixels, Point, SharedString, Window,
};

use crate::picker::{CoordinatorPick, Pick, Trigger};
use crate::workflows::pickers::{model_choices, model_chosen, model_name};

/// The proposals' column beside the conversation.
const PROPOSALS_W: f32 = 380.;

/// What the Coordinator surface asks of the window.
pub enum CoordinatorEvent {
    /// Send: the Coordinator starts on the opening field's words.
    Send,
    /// A setting's chooser: its rows open under `trigger`.
    Picks {
        picks: Vec<(ferrite_ui::menu::Item, Pick)>,
        trigger: Trigger,
        at: Point<Pixels>,
    },
    /// A proposal's action: accepting it runs it.
    Accept(ProposalId),
    /// `Not now`: the proposal is dismissed and changes nothing.
    Dismiss(ProposalId),
    /// `Open task` on an accepted proposal: the Task's panel on the Board.
    OpenTask(TaskId),
}

/// What the surface draws from the window: the Coordinator and its
/// proposals as the board says them now.
pub struct CoordinatorInputs {
    /// What it runs on: the Factory's choice, else the operator's defaults.
    pub agent: Agent,
    /// That Provider's models, as a chooser names and offers them.
    pub models: Vec<ferrite_core::ModelInfo>,
    /// It is being started, or has started.
    pub starting: bool,
    /// Why it could not start, last time.
    pub error: Option<String>,
    /// Its proposals, waiting ones first, newest first within each.
    pub proposals: Vec<ProposalCard>,
    /// Its Pane's cell, once it runs and the window holds the Pane.
    pub pane: Option<CellSlot>,
}

/// One proposal as its card says it.
pub struct ProposalCard {
    pub id: ProposalId,
    pub title: String,
    /// Exactly what accepting it does, line by line.
    pub lines: Vec<(String, String)>,
    /// Its accept button's word.
    pub action: &'static str,
    pub status: ProposalStatus,
    /// The Task it started or redirects, while the board has it.
    pub task: Option<TaskId>,
}

/// A Factory's Coordinator surface: the field whose Send starts the
/// Coordinator, made once for as long as the Factory is open.
pub struct CoordinatorView {
    /// The Coordinator and its proposals, as the window has them.
    inputs: Source<CoordinatorInputs>,
    field: Entity<Composer>,
}

impl EventEmitter<CoordinatorEvent> for CoordinatorView {}

impl CoordinatorView {
    pub fn new(inputs: Source<CoordinatorInputs>, cx: &mut Context<Self>) -> Self {
        let field = cx.new(Composer::new);
        field.update(cx, |field, cx| field.set_role(Role::Field(None), cx));
        cx.observe(&field, |_, _, cx| cx.notify()).detach();
        Self { inputs, field }
    }

    /// The opening field, whose words Send starts the Coordinator on.
    pub fn field(&self) -> &Entity<Composer> {
        &self.field
    }

    /// The opening field's focus, which holds the keyboard while the
    /// surface shows and the Coordinator has no Pane.
    pub fn focus(&self, cx: &App) -> FocusHandle {
        self.field.read(cx).focus_handle(cx)
    }

    /// The Coordinator surface: the conversation (its Pane once it runs,
    /// else the empty one with its opening box) and the proposals beside
    /// it.
    fn surface(&self, inputs: CoordinatorInputs, window: &Window, cx: &mut Context<Self>) -> Div {
        use ferrite_ui::theme::*;
        let pane = inputs.pane.clone().map(CellSlot::draw);
        let inputs = &inputs;
        let conversation = match pane {
            Some(pane) => div()
                .debug_selector(|| "coordinator-pane".into())
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex()
                .flex_col()
                .p(px(S4))
                .child(pane),
            None => self.opening(inputs, window, cx),
        };

        let column = (!inputs.proposals.is_empty()).then(|| {
            div()
                .id("coordinator-proposals")
                .debug_selector(|| "coordinator-proposals".into())
                .flex()
                .flex_col()
                .flex_shrink_0()
                .w(px(PROPOSALS_W))
                .min_h_0()
                .gap(px(S5))
                .p(px(S6))
                .border_l_1()
                .border_color(LINE)
                .overflow_y_scroll()
                .child(
                    div()
                        .font_weight(W_LABEL)
                        .text_size(px(T_MD))
                        .child("Proposals"),
                )
                .children(
                    inputs
                        .proposals
                        .iter()
                        .map(|card| Self::proposal_card(card, cx)),
                )
        });

        div()
            .debug_selector(|| "coordinator-surface".into())
            .flex_1()
            .min_h_0()
            .flex()
            .flex_row()
            .child(conversation)
            .children(column)
    }

    /// Before the Coordinator runs, the prototype's `.empty`: its question
    /// over the opening box, the box a Composer's (`FLOAT` at `R_CARD` in a
    /// `LINE_2` ring, `COMPOSER_W` at most): the field and its hint, then
    /// what it runs on (the Provider, model and effort picks) and Send.
    fn opening(&self, inputs: &CoordinatorInputs, window: &Window, cx: &mut Context<Self>) -> Div {
        use ferrite_ui::components::{ask_heading, outer_ring, send_button, send_ink};
        use ferrite_ui::theme::*;
        let field = self.field.clone();
        let focused = field.read(cx).focus_handle(cx).is_focused(window);
        let empty = field.read(cx).text().is_empty();
        let send = send_button(
            "coordinator-send",
            ferrite_ui::icons::icon(ferrite_ui::icons::ARROW_UP, ICON, send_ink(false)),
            false,
            cx,
        )
        .debug_selector(|| "coordinator-send".into())
        .accessibility_label("Send")
        .on_click(cx.listener(|_, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            cx.emit(CoordinatorEvent::Send)
        }));
        let agent = &inputs.agent;
        let (glyph, ink) = ferrite_ui::provider::mark(agent.provider);
        let provider = div()
            .flex()
            .items_center()
            .gap(px(S3))
            .child(ferrite_ui::icons::icon(glyph, ICON_SM, ink))
            .child(SharedString::from(agent.provider.to_string()));
        let model = agent
            .model
            .as_deref()
            .map_or_else(|| "Default model".into(), |model| model_name(&inputs.models, model));
        let effort = agent
            .effort
            .as_deref()
            .map_or_else(|| "Default effort".into(), ferrite_ui::provider::effort_title);
        let picks = div()
            .debug_selector(|| "coordinator-settings".into())
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(px(S1))
            .child(self.setting("coordinator-provider", provider, inputs, "provider", cx))
            .child(self.setting("coordinator-model", SharedString::from(model), inputs, "model", cx))
            .child(self.setting("coordinator-effort", SharedString::from(effort), inputs, "effort", cx));
        let line = div()
            .id("coordinator-field")
            .debug_selector(|| "coordinator-field".into())
            .flex()
            .min_h(px(COMPOSER_ROW_H))
            .px(px(S5))
            .pt(px(S5))
            .pb(px(S2))
            .text_size(px(T_LG))
            .line_height(px(COMPOSER_ROW_H))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // An element answers to one selector: the field's own is the
            // line's, the keyboard's the hint's box inside it.
            .child(
                ferrite_ui::field::hinted(field, "Ask, delegate, or change how work happens", empty)
                    .when(focused, |line| line.debug_selector(|| "factory-field-focused".into())),
            );
        let composer = div()
            .debug_selector(|| "coordinator-composer".into())
            .relative()
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(COMPOSER_W))
            .rounded(px(R_CARD))
            .bg(rgb(FLOAT))
            .child(outer_ring(R_CARD, LINE_2))
            .child(line)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S1))
                    .px(px(S4))
                    .pt(px(S2))
                    .pb(px(S4))
                    .child(picks)
                    .child(send),
            );
        let said = if inputs.starting {
            Some(div().text_color(rgb(TEXT_2)).child("Starting the Coordinator\u{2026}"))
        } else {
            inputs.error.clone().map(|error| {
                div()
                    .debug_selector(|| "coordinator-error".into())
                    .text_color(rgb(DANGER))
                    .child(SharedString::from(format!("The Coordinator could not start: {error}")))
            })
        };
        div()
            .debug_selector(|| "coordinator-empty".into())
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(S4 + S1))
            .px(px(S6))
            .pb(px(EMPTY_LIFT))
            .child(ask_heading().mb(px(S3)).child("What should we work on?"))
            .children(said.map(|said| said.text_size(px(T_SM))))
            .child(composer)
    }

    /// One of what the Coordinator runs on, a Composer pick (the
    /// prototype's `.pick`): its rows, `which` setting's, open under it.
    fn setting(
        &self,
        selector: &'static str,
        label: impl IntoElement,
        inputs: &CoordinatorInputs,
        which: &str,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let trigger = Trigger::default();
        let picks = std::rc::Rc::new(coordinator_picks(inputs, which));
        ferrite_ui::components::picker(selector, label, false, cx)
            .debug_selector(move || selector.into())
            .relative()
            .child(trigger.probe())
            .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                cx.stop_propagation();
                cx.emit(CoordinatorEvent::Picks {
                    picks: (*picks).clone(),
                    trigger: trigger.clone(),
                    at: event.position(),
                })
            }))
    }

    /// One proposal: what it is, exactly what accepting it does, and its
    /// buttons while it waits (its outcome after).
    fn proposal_card(card: &ProposalCard, cx: &mut Context<Self>) -> AnyElement {
        use ferrite_ui::theme::*;
        let key = format!("proposal-{}", card.id);
        let status = match card.status {
            ProposalStatus::Pending => None,
            ProposalStatus::Accepted => Some("accepted"),
            ProposalStatus::Dismissed => Some("dismissed"),
        };
        let mut head = div().flex().items_center().gap(px(S4)).child(
            div()
                .flex_1()
                .min_w_0()
                .font_weight(W_LABEL)
                .child(SharedString::from(card.title.clone())),
        );
        if let Some(word) = status {
            let selector = format!("{key}-{word}");
            head = head.child(
                div()
                    .debug_selector(move || selector.clone())
                    .px(px(S2))
                    .rounded(px(R_CTL))
                    .bg(SEL)
                    .text_size(px(T_SM))
                    .text_color(rgb(TEXT_2))
                    .child(word),
            );
        }
        let lines: Vec<Div> = card
            .lines
            .iter()
            .cloned()
            .enumerate()
            .map(|(at, (label, value))| {
                let selector = format!("{key}-line-{at}");
                div()
                    .debug_selector(move || selector.clone())
                    .flex()
                    .gap(px(S4))
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(80.))
                            .text_size(px(T_SM))
                            .text_color(rgb(TEXT_2))
                            .child(SharedString::from(label)),
                    )
                    .child(div().flex_1().min_w_0().child(SharedString::from(value)))
            })
            .collect();
        let mut actions = div().flex().items_center().gap(px(S4));
        match card.status {
            ProposalStatus::Pending => {
                let accept_id = card.id.clone();
                let dismiss_id = card.id.clone();
                let accept_key = format!("{key}-accept");
                let dismiss_key = format!("{key}-dismiss");
                actions = actions
                    .child(
                        ferrite_ui::form::primary_button(
                            SharedString::from(accept_key.clone()),
                            card.action,
                            false,
                            cx,
                        )
                        .debug_selector(move || accept_key.clone())
                        .on_click(cx.listener(
                            move |_, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                cx.emit(CoordinatorEvent::Accept(accept_id.clone()))
                            },
                        )),
                    )
                    .child(
                        ferrite_ui::components::ghost_button(
                            SharedString::from(dismiss_key.clone()),
                            "Not now",
                            cx,
                        )
                        .debug_selector(move || dismiss_key.clone())
                        .on_click(cx.listener(
                            move |_, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                cx.emit(CoordinatorEvent::Dismiss(dismiss_id.clone()))
                            },
                        )),
                    );
            }
            ProposalStatus::Accepted => {
                if let Some(task) = card.task.clone() {
                    let open_key = format!("{key}-open");
                    actions = actions.child(
                        ferrite_ui::components::text_button(
                            SharedString::from(open_key.clone()),
                            ferrite_ui::components::ButtonKind::Plain,
                            format!("Open task {task}"),
                            false,
                            cx,
                        )
                        .debug_selector(move || open_key.clone())
                        .on_click(cx.listener(
                            move |_, _: &ClickEvent, _, cx| {
                                cx.stop_propagation();
                                cx.emit(CoordinatorEvent::OpenTask(task.clone()))
                            },
                        )),
                    );
                }
            }
            ProposalStatus::Dismissed => {}
        }
        div()
            .id(SharedString::from(key.clone()))
            .debug_selector(move || key.clone())
            .flex()
            .flex_col()
            .gap(px(S4))
            .p(px(S5))
            .rounded(px(R_CARD))
            .border_1()
            .border_color(LINE)
            .when(card.status == ProposalStatus::Dismissed, |each| {
                each.opacity(0.6)
            })
            .child(head)
            .children(lines)
            .child(actions)
            .into_any_element()
    }
}

impl Render for CoordinatorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.inputs.read(&(), cx) {
            Some(inputs) => self.surface(inputs, window, cx),
            None => div(),
        }
    }
}

/// A chooser's rows: `which` of the Coordinator's settings, as `inputs`
/// say them.
fn coordinator_picks(inputs: &CoordinatorInputs, which: &str) -> Vec<(ferrite_ui::menu::Item, Pick)> {
    let agent = &inputs.agent;
    let pick = |item: ferrite_ui::menu::Item, choice: CoordinatorPick| {
        (item, Pick::Coordinator(choice))
    };
    let models = &inputs.models;
    match which {
        "provider" => Provider::ALL
            .into_iter()
            .map(|provider| {
                pick(
                    ferrite_ui::menu::Item::new(provider.to_string())
                        .checked(agent.provider == provider),
                    CoordinatorPick::Provider(provider),
                )
            })
            .collect(),
        "model" => model_choices(models)
            .into_iter()
            .map(|(label, value)| {
                let chosen = model_chosen(agent.model.as_deref(), &value);
                pick(
                    ferrite_ui::menu::Item::new(label).checked(chosen),
                    CoordinatorPick::Model(value),
                )
            })
            .collect(),
        _ => {
            let mut efforts: Vec<String> = agent
                .model
                .as_ref()
                .and_then(|value| models.iter().find(|model| &model.value == value))
                .map(|model| model.efforts.clone())
                .unwrap_or_default();
            if efforts.is_empty() {
                for model in models {
                    for effort in &model.efforts {
                        if !efforts.contains(effort) {
                            efforts.push(effort.clone());
                        }
                    }
                }
            }
            std::iter::once(pick(
                ferrite_ui::menu::Item::new("Default").checked(agent.effort.is_none()),
                CoordinatorPick::Effort(String::new()),
            ))
            .chain(efforts.into_iter().map(|effort| {
                pick(
                    ferrite_ui::menu::Item::new(ferrite_ui::provider::effort_title(&effort))
                        .checked(agent.effort.as_deref() == Some(effort.as_str())),
                    CoordinatorPick::Effort(effort),
                )
            }))
            .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use ferrite_ui::testing::{click, mount, record, shows};
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;

    /// What a test's window keeps of the Coordinator: what it runs on,
    /// whether it is starting, why it could not, and its proposals.
    struct Kept {
        starting: bool,
        error: Option<String>,
        proposals: Vec<ProposalCard>,
    }

    fn proposal(id: &str, status: ProposalStatus, task: Option<&str>) -> ProposalCard {
        ProposalCard {
            id: id.into(),
            title: format!("Proposal {id}"),
            lines: vec![("Task".into(), "Fix the flaky login test".into())],
            action: "Start task",
            status,
            task: task.map(str::to_string),
        }
    }

    fn open(kept: Kept, cx: &mut TestAppContext) -> (Entity<CoordinatorView>, Entity<Kept>, &mut VisualTestContext) {
        let kept = cx.new(|_| kept);
        let inputs = Source::of(&kept, |kept: &Kept, _: &(), _| {
            Some(CoordinatorInputs {
                agent: Agent {
                    provider: Provider::Claude,
                    model: None,
                    effort: None,
                },
                models: Vec::new(),
                starting: kept.starting,
                error: kept.error.clone(),
                proposals: kept
                    .proposals
                    .iter()
                    .map(|card| proposal(&card.id, card.status, card.task.as_deref()))
                    .collect(),
                pane: None,
            })
        });
        let (view, cx) = mount(cx, |_, cx| CoordinatorView::new(inputs, cx));
        (view, kept, cx)
    }

    fn quiet() -> Kept {
        Kept {
            starting: false,
            error: None,
            proposals: Vec::new(),
        }
    }

    /// What a press asked, as a word.
    fn said(event: &CoordinatorEvent) -> String {
        match event {
            CoordinatorEvent::Send => "send".into(),
            CoordinatorEvent::Picks { picks, .. } => format!("picks {}", picks.len()),
            CoordinatorEvent::Accept(proposal) => format!("accept {proposal}"),
            CoordinatorEvent::Dismiss(proposal) => format!("dismiss {proposal}"),
            CoordinatorEvent::OpenTask(task) => format!("open {task}"),
        }
    }

    /// Before it runs, the surface is an empty conversation whose field
    /// takes what is typed, and Send asks for it to start; why it could not
    /// start is said.
    #[gpui::test]
    fn before_it_runs_its_field_and_send_start_it(cx: &mut TestAppContext) {
        let (view, kept, cx) = open(quiet(), cx);
        assert!(shows(cx, "coordinator-surface") && shows(cx, "coordinator-empty"));
        assert!(!shows(cx, "coordinator-pane"), "no Pane before it runs");
        assert!(!shows(cx, "coordinator-proposals"), "no proposals, no column");
        let heard = record(cx, &view, said);
        click(cx, "coordinator-field");
        cx.simulate_input("plan the week");
        cx.run_until_parked();
        let typed = view.read_with(cx, |view, cx| view.field().read(cx).text().to_string());
        assert_eq!(typed, "plan the week");
        click(cx, "coordinator-send");
        assert_eq!(heard.take(), ["send"]);

        assert!(!shows(cx, "coordinator-error"));
        kept.update(cx, |kept, cx| {
            kept.error = Some("no claude CLI".into());
            cx.notify();
        });
        cx.run_until_parked();
        assert!(shows(cx, "coordinator-error"));
    }

    /// A waiting proposal is accepted or dismissed; an accepted one opens
    /// the Task it started; a dismissed one offers nothing.
    #[gpui::test]
    fn a_proposal_is_accepted_dismissed_or_opens_its_task(cx: &mut TestAppContext) {
        let kept = Kept {
            proposals: vec![
                proposal("p-1", ProposalStatus::Pending, None),
                proposal("p-2", ProposalStatus::Accepted, Some("t-3")),
                proposal("p-3", ProposalStatus::Dismissed, None),
            ],
            ..quiet()
        };
        let (view, _kept, cx) = open(kept, cx);
        let heard = record(cx, &view, said);
        assert!(shows(cx, "coordinator-proposals"));
        assert!(shows(cx, "proposal-p-1-line-0"));
        assert!(shows(cx, "proposal-p-2-accepted") && shows(cx, "proposal-p-3-dismissed"));
        assert!(!shows(cx, "proposal-p-2-accept") && !shows(cx, "proposal-p-3-accept"));
        click(cx, "proposal-p-1-accept");
        click(cx, "proposal-p-1-dismiss");
        click(cx, "proposal-p-2-open");
        assert_eq!(heard.take(), ["accept p-1", "dismiss p-1", "open t-3"]);
    }

    /// Each setting's chooser asks for its rows: the Providers, the models
    /// with the default, the efforts with the default.
    #[gpui::test]
    fn each_settings_chooser_asks_for_its_rows(cx: &mut TestAppContext) {
        let (view, _kept, cx) = open(quiet(), cx);
        let heard = record(cx, &view, said);
        click(cx, "coordinator-provider");
        click(cx, "coordinator-effort");
        assert_eq!(heard.take(), [format!("picks {}", Provider::ALL.len()), "picks 1".into()]);
    }
}
