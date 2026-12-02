//! Drawing one transcript row: a message, a turn's work, a call, a
//! group of calls and a settled turn's fold.

use std::rc::Rc;

use ferrite_core::transcript::Body;
use gpui::{div, prelude::*, px, AnyElement, App, Context, Entity, MouseButton, SharedString, Window};

use super::actions::{actions_listener, answer_first, message_actions, message_time, MESSAGE_GROUP};
use super::divider::{compaction_divider, date_divider, earlier_boundary, note_line, parent_divider};
use super::rows::{live_anchor, RowKind, TranscriptRow};
use super::{message_menu, turns, LineDisclosure, TranscriptEvent, TranscriptView};
use crate::pane::{self, DisclosureId, DisclosureState};
use crate::select::TextRuns;
use ferrite_ui::theme;

/// The press target over an agent call's whole row: it asks the cockpit to
/// open the agent (`TranscriptEvent::OpenAgent`), whose transcript then
/// takes the Pane's body; a Delegate's opens its Thread on its machine,
/// and says so (T3's `Open on pc`).
fn agent_opener(call: &str, on: Option<&str>, view: Entity<TranscriptView>) -> AnyElement {
    let opened = call.to_owned();
    let tip = on.map_or_else(|| "Open agent".to_owned(), |machine| format!("Open on {machine}"));
    div()
        .id(SharedString::from(format!("agent-open-{call}")))
        .debug_selector({
            let call = call.to_owned();
            move || format!("agent-open-{call}")
        })
        .absolute()
        .inset_0()
        .cursor_pointer()
        .tooltip(ferrite_ui::menu::tooltip(tip))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            gpui::base::TextSelection::clear(window, cx);
            let opened = opened.clone();
            view.update(cx, |_, cx| cx.emit(TranscriptEvent::OpenAgent(opened)));
        })
        .into_any_element()
}

/// A background call's `View live output ▸`, live while its work runs:
/// pressed, it asks the cockpit for the Background tasks pane.
fn background_opener(tool: &ferrite_core::transcript::ToolBlock, view: Option<&Entity<TranscriptView>>) -> Option<AnyElement> {
    let view = view.filter(|_| tool.in_background())?.clone();
    Some(
        pane::background_link()
            .id(SharedString::from(format!("background-open-{}", tool.call)))
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                gpui::base::TextSelection::clear(window, cx);
                view.update(cx, |_, cx| cx.emit(TranscriptEvent::OpenBackground));
            })
            .into_any_element(),
    )
}

/// A wrap-up's next steps as buttons, the recommended one first and
/// primary (Claude's), with the keys that press it from an empty line: a
/// press sends its words once (`TranscriptView::press_step`).
fn wrap_up_steps(
    wrap: &ferrite_core::wrap_up::WrapUp,
    view: &Entity<TranscriptView>,
    cx: &App,
) -> Vec<AnyElement> {
    wrap.next
        .iter()
        .enumerate()
        .map(|(index, step)| {
            let id = SharedString::from(format!("wrap-up-step-{}-{index}", wrap.call));
            let button = if index == 0 {
                let keys = crate::decision::chord_keys(
                    "cockpit::SendNextStep",
                    ferrite_ui::keymap::WRAP_UP_EMPTY,
                );
                crate::decision::primary_action(id.clone(), step.clone(), keys, cx)
            } else {
                crate::decision::secondary_action(
                    id.clone(),
                    step.clone(),
                    Vec::new(),
                    false,
                    false,
                    cx,
                )
            };
            let view = view.clone();
            let (call, words) = (wrap.call.clone(), step.clone());
            div()
                .debug_selector(move || id.to_string())
                .child(button.on_click(move |_, _, cx| {
                    view.update(cx, |view, cx| view.press_step(&call, words.clone(), cx));
                }))
                .into_any_element()
        })
        .collect()
}

impl TranscriptView {
    /// What a row reads besides its block.
    fn row_cx<'a>(&'a self, selection: &'a TextRuns) -> pane::block::RowCx<'a> {
        pane::block::RowCx {
            selection,
            preview: &self.input.body.preview,
            grid: self.grid(),
            skills: &self.input.presentation.skills,
        }
    }

    /// A prompt's and an answer's foot: the `S7` between it and the next
    /// block (`rows::gap_before`), at the reading size, where its actions
    /// hang under the pointer.
    fn foot(&self) -> f32 {
        theme::tx_scaled(theme::S7, self.grid().size)
    }

    /// The live row's press, when the running turn has trailing work: it
    /// opens that work's rows above it (`rows::live_anchor`).
    fn line_disclosure(&self, view: Entity<Self>) -> Option<LineDisclosure> {
        let call = live_anchor(&self.input.body.blocks, &self.input.shape())?;
        Some(LineDisclosure {
            open: self.tool_state(&call) == DisclosureState::Expanded,
            toggle: Rc::new(move |_, cx| {
                view.update(cx, |view, cx| view.toggle_disclosure(call.clone(), cx))
            }),
        })
    }

    /// A settled turn's fold (`pane::turn_fold`): a press toggles it
    /// (`DisclosureId::Turn`), opening the turn's work in place under it.
    fn render_fold(&self, fold: &turns::Fold, view: Option<Entity<Self>>) -> AnyElement {
        let id = DisclosureId::Turn(fold.prompt);
        let open = self.tool_state(&id) == DisclosureState::Expanded;
        let targeted = self
            .tool_targeted(&id)
            .then_some(&self.input.presentation.disclosure_focus);
        let toggle = view.map(|view| -> Rc<dyn Fn(&mut Window, &mut App)> {
            let id = id.clone();
            Rc::new(move |_, cx| {
                view.update(cx, |view, cx| {
                    view.clear_output_selection(cx);
                    view.toggle_disclosure(id.clone(), cx);
                })
            })
        });
        pane::turn_fold(
            pane::FoldFace {
                key: SharedString::from(format!(
                    "turn-fold-{}-{id:?}",
                    self.input.presentation.namespace
                )),
                label: &fold.label,
                started: fold.started.as_deref(),
                open,
                targeted,
            },
            toggle,
        )
    }

    pub(super) fn render_row(
        &self,
        row: &TranscriptRow,
        selection: &TextRuns,
        view: Option<Entity<Self>>,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if row.kind() == RowKind::Working {
            return match &self.input.presentation.working {
                Some(working) => working.header(),
                None => div().into_any_element(),
            };
        }
        if row.kind() == RowKind::Boundary {
            return earlier_boundary(self.input.presentation.earlier, view);
        }
        if row.kind() == RowKind::Parent {
            return match &self.input.presentation.parent {
                Some(parent) => parent_divider(parent, view),
                None => div().into_any_element(),
            };
        }
        if row.kind() == RowKind::LiveTail {
            return match &self.input.presentation.working {
                Some(working) => {
                    let disclosure = view.and_then(|view| self.line_disclosure(view));
                    working.live(row.blocks(), disclosure)
                }
                None => div().into_any_element(),
            };
        }
        if let Some(fold) = row.fold() {
            return self.render_fold(fold, view);
        }
        if row.kind() == RowKind::Tail {
            return match (&self.input.presentation.tail, window) {
                (Some(tail), Some(window)) => div()
                    .debug_selector(|| "transcript-tail".into())
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .child((tail.render)(window, cx))
                    .into_any_element(),
                _ => div().into_any_element(),
            };
        }
        let blocks = row.blocks();
        if row.kind() == RowKind::Divider {
            return date_divider(&blocks[0]).into_any_element();
        }
        if let Some(Body::Compaction(compaction)) = blocks.first().map(|block| &block.body) {
            return compaction_divider(compaction).into_any_element();
        }
        if row.kind() == RowKind::Note {
            return note_line(row.source().unwrap_or_default()).into_any_element();
        }
        if let Some(source) = row.source() {
            let first = answer_first(blocks);
            // Prose on the column's edge, narration (more work follows it
            // in its turn) at the answer's full ink, as both reference apps
            // draw it: it is the content, not a footnote to the work. A
            // turn's answer carries its actions under it (narration is the
            // work's, and copies with it) once it is written: the answer
            // still streaming above the working row has none, so the
            // working line stands right under its words.
            let narration = row.kind() == RowKind::Answer { narration: true };
            let newest = self
                .newest_content()
                .is_some_and(|last| last.id() == row.id());
            let streaming = self.input.presentation.working.is_some() && newest;
            let landing = self.answer_landing(cx).filter(|_| newest);
            let id = self.answer_id(first);
            let shown = self.actions_shown(&id);
            let time = blocks
                .iter()
                .find_map(|block| self.answer_times.get(&block.id))
                .map(|at| {
                    message_time(SharedString::from(format!("{id}-time")), "answer-time", at)
                });
            let last = blocks.last().map_or(first, |block| block.id);
            // Its finish time, `⋯` (the message menu) and, pinned, its
            // chapter mark, hung in its foot under the pointer on the
            // prose's left edge.
            let actions = (!narration && !streaming).then(|| {
                message_actions(shown, theme::ACTIONS_H_ANSWER)
                    .debug_selector(|| "answer-actions".into())
                    .absolute()
                    .top_0()
                    .left_0()
                    .children(time)
                    .children(view.as_ref().map(|view| {
                        let text = source.to_owned();
                        let row_id = row.id().clone();
                        self.message_door(
                            row.id(),
                            (
                                "answer-more",
                                ferrite_ui::icons::ELLIPSIS,
                                message_menu::MORE_LABEL,
                            ),
                            &Ok(()),
                            view.clone(),
                            move |view, at, cx| {
                                let menu = view.answer_menu(&row_id, last, text.clone(), at);
                                view.open_message_menu(menu, cx)
                            },
                            cx,
                        )
                    }))
                    .children(self.pinned.contains(&last).then(|| {
                        div()
                            .debug_selector(|| "answer-chapter".into())
                            .flex_shrink_0()
                            .text_size(px(theme::T_XS))
                            .text_color(gpui::rgb(theme::TEXT_3))
                            .child("Chapter")
                    }))
            });
            let foot = (!narration).then(|| {
                div()
                    .relative()
                    .w_full()
                    .h(px(self.foot()))
                    .children(actions)
            });
            let right_id = row.id().clone();
            let right_source = source.to_owned();
            return div()
                .id(id.clone())
                .flex()
                .items_start()
                .min_w_0()
                .w_full()
                .flex_shrink_0()
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let menu = view.answer_menu(&right_id, last, right_source.clone(), event.position);
                        view.right_click_message(menu, window, cx);
                    }),
                )
                .when(!narration, |row| {
                    row.flex_col()
                        .group(MESSAGE_GROUP)
                        .on_hover(actions_listener(&id))
                })
                .child(
                    // The prose alone, its actions under it apart.
                    div()
                        .debug_selector(|| "transcript-answer".into())
                        .w_full()
                        .flex_1()
                        .min_w_0()
                        .child(
                            selection
                                .answer(first, self.linked.answer(first, source))
                                .streaming(streaming && !ferrite_ui::motion::reduced_motion(cx))
                                .landing(landing),
                        ),
                )
                .children(foot)
                .into_any_element();
        }
        let Some(block) = blocks.first() else {
            return div().into_any_element();
        };
        if matches!(&block.body, Body::Thinking(text) if text.trim().is_empty()) {
            return div().into_any_element();
        }
        if let Some(visual) = crate::visual::visual_of(block) {
            return self.visuals.row(
                block.id,
                visual,
                self.content_width(),
                self.input.presentation.reading_size,
                selection,
                cx,
            );
        }
        let row_cx = self.row_cx(selection);
        if row.kind() == RowKind::Group {
            return self.render_group(row, &row_cx, view, window);
        }
        if let (Body::Prompt(line), None) = (&block.body, &block.wake) {
            // Its send time and Edit, hung in its foot under the bubble's
            // right edge. Edit needs the id it was sent as and an agent that
            // can rewind.
            let edit = block
                .prompt_id
                .as_ref()
                .zip(self.input.presentation.rewind.as_ref())
                .zip(view.as_ref());
            let id = SharedString::from(format!(
                "prompt-{}-{:?}",
                self.input.presentation.namespace, block.id
            ));
            let time = block.sent_at.as_deref().map(|at| {
                message_time(
                    SharedString::from(format!("{id}-time")),
                    "prompt-sent-at",
                    at,
                )
            });
            let actions = message_actions(self.actions_shown(&id), theme::ACTIONS_H)
                .children(time)
                .children(edit.map(|((_, allowed), view)| {
                    let prompt = block.id;
                    self.message_door(
                        row.id(),
                        ("message-edit", ferrite_ui::icons::PENCIL, "Edit"),
                        allowed,
                        view.clone(),
                        move |_, _, cx| cx.emit(TranscriptEvent::Edit(prompt)),
                        cx,
                    )
                }));
            let words = ferrite_core::prompt_files::split(line.clone()).0;
            let prompt_block = block.id;
            let face = pane::prompt::PromptFace {
                sources: self.quote_sources(line, view.as_ref()),
                foot: self.foot(),
                clamp: pane::prompt::prompt_clamps(line).then(|| {
                    let clamp = DisclosureId::Prompt(block.id);
                    let open = self.tool_state(&clamp) == DisclosureState::Expanded;
                    pane::prompt::PromptClamp {
                        open,
                        toggle: self.clamp_toggle(clamp, open, view.clone()),
                    }
                }),
            };
            return div()
                .id(id.clone())
                .group(MESSAGE_GROUP)
                .on_hover(actions_listener(&id))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |view, event: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let menu = message_menu::MessageMenu {
                            target: message_menu::Target::Prompt {
                                block: prompt_block,
                            },
                            plain: words.clone(),
                            markdown: words.clone(),
                            at: event.position,
                        };
                        view.right_click_message(menu, window, cx);
                    }),
                )
                .w_full()
                .min_w_0()
                .child(pane::prompt::prompt_row(
                    block,
                    line,
                    &row_cx,
                    face,
                    Some(actions.into_any_element()),
                ))
                .into_any_element();
        }
        match &block.body {
            // A step pressed is on its way as the next prompt: the box is spent.
            Body::WrapUp(wrap) if self.used_steps.contains(&wrap.call) => div().into_any_element(),
            Body::WrapUp(wrap) => pane::render_wrap_up(
                view.as_ref()
                    .map_or_else(Vec::new, |view| wrap_up_steps(wrap, view, cx)),
            ),
            _ => self.render_work(block, &row_cx, view.as_ref(), false),
        }
    }

    /// One block on its own row or in a group's list: a call
    /// (`render_call`), or any other block, a thought opening and shutting
    /// under the pointer and the keys.
    fn render_work(
        &self,
        block: &ferrite_core::transcript::Block,
        row_cx: &pane::block::RowCx,
        view: Option<&Entity<Self>>,
        grouped: bool,
    ) -> AnyElement {
        if let Body::Tool(tool) = &block.body {
            return self.render_call(block, tool, row_cx, view, grouped);
        }
        let call = match &block.body {
            Body::Thinking(text) if !text.trim().is_empty() => Some(DisclosureId::Reasoning(block.id)),
            Body::Prompt(_) if block.wake.is_some() => Some(DisclosureId::Prompt(block.id)),
            _ => None,
        };
        // Still being thought: the running turn's last block.
        let live = self.input.presentation.working.is_some()
            && self
                .input
                .body
                .blocks
                .last()
                .is_some_and(|last| last.id == block.id);
        pane::block::render_block(
            block,
            row_cx,
            call.as_ref()
                .is_some_and(|call| self.tool_state(call) == DisclosureState::Expanded),
            live,
            call.as_ref().and_then(|call| {
                view.map(|view| self.disclosure_control(call, false, view.clone()))
            }),
        )
    }

    /// A row's width (the list's, less the row insets), once laid out.
    fn content_width(&self) -> Option<f32> {
        let width = self.list_w.get();
        (width > 0.).then_some((width - 2. * theme::S6).min(theme::TX_TEXT_W))
    }

    /// One call as its row draws it, alone or in a group: its disclosure
    /// (the whole line the pointer's toggle, its `›`, the keyboard's
    /// target, its folds) when it has details to open. `grouped`: it stands
    /// in a group's card, so its open body takes no card of its own.
    fn render_call(
        &self,
        stamped: &ferrite_core::transcript::Block,
        tool: &ferrite_core::transcript::ToolBlock,
        row_cx: &pane::block::RowCx,
        view: Option<&Entity<Self>>,
        grouped: bool,
    ) -> AnyElement {
        let block = stamped.id;
        if self.input.presentation.agents.draws(tool) {
            let face = self.input.presentation.agents.get(&tool.call);
            let open = view
                .filter(|_| face.is_some_and(pane::AgentFace::opens))
                .map(|view| {
                    let on = face.and_then(|face| face.on.as_ref()).map(|on| on.machine.as_str());
                    agent_opener(&tool.call, on, view.clone())
                });
            let targeted = self
                .tool_targeted(DisclosureId::Tool(tool.call.clone()))
                .then_some(&self.input.presentation.disclosure_focus);
            return pane::render_agent(
                block,
                tool,
                row_cx,
                pane::AgentRowCx {
                    face,
                    open,
                    targeted,
                    ground: theme::GROUND,
                },
            );
        }
        let call = DisclosureId::Tool(tool.call.clone());
        let expanded = self.tool_state(&call) == DisclosureState::Expanded;
        let disclosure = view
            .filter(|_| pane::tools::tool_has_details(tool))
            .map(|view| self.disclosure_control(&call, true, view.clone()));
        pane::tools::render_tool(
            block,
            tool,
            row_cx,
            pane::block::ToolCx {
                expanded,
                grouped,
                disclosure,
                live: background_opener(tool, view),
                at: stamped.at.clone(),
            },
        )
    }

    /// The disclosure naming a group row: its first call's (what the live
    /// row opens, `rows::live_anchor`), or a group of thoughts alone, its
    /// first thought's.
    pub(super) fn group_id(row: &TranscriptRow) -> Option<DisclosureId> {
        let blocks = row.blocks();
        blocks
            .iter()
            .find_map(|block| match &block.body {
                Body::Tool(tool) => Some(tool.call.clone()),
                _ => None,
            })
            .or_else(|| blocks.first().map(|block| format!("thoughts-{:?}", block.id)))
            .map(DisclosureId::Group)
    }

    pub(super) fn group_expanded(&self, row: &TranscriptRow) -> bool {
        Self::group_id(row).is_some_and(|id| self.tool_state(id) == DisclosureState::Expanded)
    }

    /// A group row (`pane::render_tool_group`): its summary is the
    /// disclosure — the whole line under the pointer, its chevron always
    /// shown — and its calls, open, are each the row they would be alone.
    fn render_group(
        &self,
        row: &TranscriptRow,
        row_cx: &pane::block::RowCx,
        view: Option<Entity<Self>>,
        window: Option<&mut Window>,
    ) -> AnyElement {
        let Some(id) = Self::group_id(row) else {
            return div().into_any_element();
        };
        let expanded = self.group_expanded(row);
        let disclosure = view
            .clone()
            .map(|view| self.disclosure_control(&id, true, view));
        if pane::is_agent_card(row.blocks(), &self.input.presentation.agents) {
            let clock = pane::AgentClock::across(
                pane::group_tools(row.blocks())
                    .filter_map(|tool| self.input.presentation.agents.get(&tool.call)?.clock),
            );
            let rows = if expanded {
                row.blocks()
                    .iter()
                    .map(|block| self.render_work(block, row_cx, view.as_ref(), true))
                    .collect()
            } else {
                Vec::new()
            };
            return pane::render_agent_card(
                row.blocks(),
                row_cx,
                pane::AgentCardCx {
                    disclosure,
                    open: expanded,
                    clock,
                    providers: pane::group_tools(row.blocks())
                        .map(|tool| Some(self.input.presentation.agents.get(&tool.call)?.provider))
                        .collect(),
                    rows,
                    ground: theme::GROUND,
                },
            );
        }
        let opened = expanded
            && row
                .blocks()
                .iter()
                .any(|block| self.tool_state(self.member_id(block)) == DisclosureState::Expanded);
        let list = expanded.then(|| {
            let mut lists = self.group_lists.borrow_mut();
            lists.entry(id.clone()).or_default().clone()
        });
        let members = move || {
            let drawn: Vec<&ferrite_core::transcript::Block> = if expanded {
                row.blocks().iter().collect()
            } else {
                pane::group_live(row.blocks(), &self.input.presentation.agents)
            };
            drawn
                .into_iter()
                .map(|block| self.render_work(block, row_cx, view.as_ref(), true))
                .collect()
        };
        let group = pane::tools::render_tool_group(
            row.blocks(),
            row_cx,
            pane::tools::GroupCx {
                disclosure,
                members: Box::new(members),
                list: list.as_deref().map(|list| (list, opened)),
                view_h: self.list_h.get(),
                ground: theme::GROUND,
            },
        );
        if let (Some(list), Some(window)) = (list.as_deref(), window) {
            if !list.settled() {
                window.request_animation_frame();
            }
        }
        group
    }

    /// The disclosure a group member opens by: a call's, a thought's.
    pub(super) fn member_id(&self, block: &ferrite_core::transcript::Block) -> DisclosureId {
        match &block.body {
            Body::Tool(tool) => DisclosureId::Tool(tool.call.clone()),
            _ => DisclosureId::Reasoning(block.id),
        }
    }

    /// A header's disclosure: the whole header toggles under the pointer,
    /// its chevron turning; `shown` keeps the chevron in view (a group's,
    /// whose line is only ever a disclosure) where a reasoning row's shows
    /// under the pointer.
    fn disclosure_control(
        &self,
        call: &DisclosureId,
        shown: bool,
        view: Entity<Self>,
    ) -> pane::tools::Disclosure {
        let call = call.clone();
        let clicked = call.clone();
        let expanded = self.tool_state(&call) == DisclosureState::Expanded;
        let targeted = self.tool_targeted(&call);
        let control = pane::tools::tool_disclosure_control(
            &call,
            expanded,
            targeted,
            &self.input.presentation.disclosure_focus,
            self.grid().gutter(),
        )
        // The disclosure overlay fills the rendered header. Keep the handler
        // on it so the chevron, label, and trailing row text share one target.
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            gpui::base::TextSelection::clear(window, cx);
            view.update(cx, |view, cx| {
                view.clear_output_selection(cx);
                view.toggle_disclosure(clicked.clone(), cx);
            });
        });
        #[cfg(any(test, feature = "test-support"))]
        let control = {
            let sink = self.disclosure_bounds.clone();
            let measured = call.clone();
            control.on_children_prepainted(move |bounds, _, _| {
                // The hit box is the overlay's last child; a keyboard ring
                // may precede it.
                if let Some(bounds) = bounds.last() {
                    sink.borrow_mut().insert(measured.clone(), *bounds);
                }
            })
        };
        pane::tools::Disclosure {
            overlay: Some(control.into_any_element()),
            chevron: Some(pane::tools::disclosure_chevron(
                SharedString::from(format!("chevron-{call:?}")),
                expanded,
                targeted || shown,
            )),
            targeted,
            focus: None,
        }
    }
}
