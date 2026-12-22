//! Drawing one transcript row: a message, a turn's work, a call, a
//! group of calls and a settled turn's fold.

use std::rc::Rc;

use ferrite_core::transcript::Body;
use gpui::{div, prelude::*, px, AnyElement, App, Context, Entity, MouseButton, SharedString, Window};

use super::actions::{actions_listener, answer_first, message_actions, message_time, MESSAGE_GROUP};
use super::divider::{compaction_divider, date_divider, earlier_boundary, note_line, parent_divider};
use super::rows::{live_anchor, Held, RowKind, TranscriptRow};
use super::{message_menu, turns, LineDisclosure, TranscriptEvent, TranscriptView, Unread};
use crate::pane::{self, DisclosureId, DisclosureState};
use crate::select::TextRuns;
use ferrite_ui::theme;

/// An agent call's press: it asks the cockpit to open the agent
/// (`TranscriptEvent::OpenAgent`), whose transcript then takes the Pane's
/// body; a Delegate's opens its Thread on its machine, and says so (T3's
/// `Open on pc`).
fn agent_opener(call: &str, on: Option<&str>, view: Entity<TranscriptView>) -> pane::StepPress {
    let opened = call.to_owned();
    let tip = on.map_or_else(|| "Open agent".to_owned(), |machine| format!("Open on {machine}"));
    pane::StepPress::new(move |_, cx| {
        let opened = opened.clone();
        view.update(cx, |_, cx| cx.emit(TranscriptEvent::OpenAgent(opened)));
    })
    .tip(tip)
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

/// A turn's next steps as buttons, the recommended one first and
/// primary (Claude's), with the keys that press it from an empty line: a
/// press sends its words once (`TranscriptView::press_step`).
fn next_step_buttons(
    steps: &ferrite_core::next_steps::NextSteps,
    view: &Entity<TranscriptView>,
    cx: &App,
) -> Vec<AnyElement> {
    steps.next
        .iter()
        .enumerate()
        .map(|(index, step)| {
            let id = SharedString::from(format!("next-step-{}-{index}", steps.call));
            let button = if index == 0 {
                let keys = crate::decision::chord_keys(
                    "cockpit::CommandEnter",
                    ferrite_ui::keymap::COCKPIT,
                );
                ferrite_ui::components::text_button_face(id.clone(), ferrite_ui::components::ButtonKind::Primary, false, cx)
                    .child(crate::decision::labelled(step.clone(), keys))
            } else {
                ferrite_ui::components::text_button(id.clone(), ferrite_ui::components::ButtonKind::Plain, step.clone(), false, cx)
            };
            let view = view.clone();
            let (call, words) = (steps.call.clone(), step.clone());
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
            names: &pane::LONE_FILE,
        }
    }

    /// A prompt's foot: the `S7` between it and the next block
    /// (`rows::gap_before`), at the reading size, where its actions hang
    /// under the pointer.
    fn foot(&self) -> f32 {
        theme::tx_scaled(theme::S7, self.grid().size)
    }

    /// An answer's foot: its actions row standing `S3` under its prose (the
    /// prototype's `.hact.left`, `S5` in less `S3`), then the `S7` to the
    /// next block.
    fn answer_foot(&self) -> f32 {
        theme::S3 + theme::ACTIONS_H_ANSWER + self.foot()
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

    /// A message its agent has not read yet: what it says of that, and its
    /// acts, stand under it.
    fn render_unread(
        &self,
        row: &TranscriptRow,
        unread: &Unread,
        view: Option<Entity<Self>>,
        cx: &App,
    ) -> AnyElement {
        use crate::cell::QueuedAct;
        let sources = self.quote_sources(&unread.text, view.as_ref());
        let clamp = self.prompt_clamp(&unread.text, DisclosureId::Unread(unread.id.clone()), view.clone());
        let acts = [
            (unread.sends_now, "unread-send-now", ferrite_ui::icons::ARROW_UP, "Send now", QueuedAct::SendNow),
            (unread.takes_back, "unread-edit", ferrite_ui::icons::PENCIL, "Edit", QueuedAct::Edit),
            (unread.takes_back, "unread-remove", ferrite_ui::icons::CLOSE, "Remove", QueuedAct::Remove),
        ];
        let acts = view.into_iter().flat_map(|view| {
            acts.into_iter()
                .filter(|(offered, ..)| *offered)
                .map(move |(_, selector, glyph, label, act)| {
                    let id = unread.id.to_string();
                    self.message_door(
                        row.id(),
                        (selector, glyph, label),
                        &Ok(()),
                        false,
                        view.clone(),
                        move |_, _, cx| cx.emit(TranscriptEvent::Unread(id.clone(), act)),
                        cx,
                    )
                })
        });
        let foot = div().w_full().h(px(self.foot())).flex().justify_end().child(
            message_actions(1., theme::ACTIONS_H)
                .text_size(px(theme::T_XS))
                .text_color(gpui::rgb(theme::TEXT_3))
                .child(
                    div()
                        .debug_selector(|| "unread-state".into())
                        .child(if unread.uploading { "Uploading" } else { "Not read yet" }),
                )
                .children(acts),
        );
        pane::prompt::unread_row(unread, sources, clamp, &self.input.body.preview, foot.into_any_element())
    }

    /// A settled turn's fold (`pane::turn_fold`): a press toggles it
    /// (`DisclosureId::Turn`), opening the turn's work in place under it.
    fn render_fold(&self, fold: &turns::Fold, view: Option<Entity<Self>>, cx: &App) -> AnyElement {
        let id = DisclosureId::Turn(fold.prompt);
        let open = self.tool_state(&id) == DisclosureState::Expanded;
        let control = pane::StepControl {
            press: view.map(|view| {
                let id = id.clone();
                pane::StepPress::new(move |_, cx| {
                    view.update(cx, |view, cx| {
                        view.clear_output_selection(cx);
                        view.toggle_disclosure(id.clone(), cx);
                    })
                })
            }),
            targeted: self.targeted(&id),
        };
        pane::turn_fold(
            pane::FoldFace {
                key: SharedString::from(format!(
                    "turn-fold-{}-{id:?}",
                    self.input.presentation.namespace
                )),
                label: &fold.label,
                started: fold.started.as_deref(),
                open,
            },
            control,
            cx,
        )
    }

    /// The focus a row the keyboard's walk is on holds.
    fn targeted(&self, id: &DisclosureId) -> Option<gpui::FocusHandle> {
        self.tool_targeted(id)
            .then(|| self.input.presentation.disclosure_focus.clone())
    }

    pub(super) fn render_row(
        &self,
        row: &TranscriptRow,
        selection: &TextRuns,
        view: Option<Entity<Self>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(held) = row.held() {
            return match held {
                Held::Heading(heading) => heading.render(),
                Held::Parent(parent) => parent_divider(parent, view),
                Held::Live(working) => {
                    let disclosure = view.and_then(|view| self.line_disclosure(view));
                    working.live(row.blocks(), disclosure, cx)
                }
                Held::Unread(unread) => self.render_unread(row, unread, view, cx),
                Held::Tail(tail) => div()
                    .debug_selector(|| "transcript-tail".into())
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .child((tail.render)(window, cx))
                    .into_any_element(),
            };
        }
        if row.kind() == RowKind::Boundary {
            return earlier_boundary(self.input.presentation.earlier, view);
        }
        if let Some(fold) = row.fold() {
            return self.render_fold(fold, view, cx);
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
            // in its turn) in the answer's ink. A turn's answer carries its
            // actions under it (narration is the work's, and copies with
            // it) once it is written: the answer still streaming above the
            // working row has none, so the working line stands right under
            // its words.
            let narration = row.kind() == RowKind::Answer { narration: true };
            let newest = self
                .newest_content()
                .is_some_and(|last| last.id() == row.id());
            let streaming = self.input.presentation.working.is_some() && newest;
            let landing = self.answer_landing(cx).filter(|_| newest);
            let id = self.answer_id(first);
            let last = blocks.last().map_or(first, |block| block.id);
            // Its menu up, its actions stay, as the prototype's `.hact.show`.
            let menu_open = self.message_menu.as_ref().is_some_and(|menu| {
                menu.target == message_menu::Target::Answer { last }
            });
            let shown = if menu_open { 1. } else { self.actions_shown(&id) };
            let time = blocks
                .iter()
                .find_map(|block| self.answer_times.get(&block.id))
                .map(|at| {
                    message_time(SharedString::from(format!("{id}-time")), "answer-time", at)
                });
            // Its finish time, `⋯` (the message menu) and, pinned, its
            // chapter mark, in its foot on the prose's left edge.
            let actions = (!narration && !streaming).then(|| {
                message_actions(shown, theme::ACTIONS_H_ANSWER)
                    .debug_selector(|| "answer-actions".into())
                    .absolute()
                    .top(px(theme::S3))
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
                            menu_open,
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
                    .h(px(self.answer_foot()))
                    .children(actions)
            });
            let prose = selection
                .answer(first, self.linked.answer(first, source))
                .streaming(streaming && !ferrite_ui::motion::reduced_motion(cx))
                .landing(landing)
                .pretty();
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
                        .child(prose),
                )
                .children(foot)
                .into_any_element();
        }
        let Some(block) = blocks.first() else {
            return div().into_any_element();
        };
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
        if matches!(row.kind(), RowKind::Group | RowKind::Agents) {
            return self.render_group(row, &row_cx, view, window, cx);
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
                        false,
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
                clamp: self.prompt_clamp(line, DisclosureId::Prompt(block.id), view.clone()),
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
            Body::NextSteps(steps) => pane::render_next_steps(
                view.as_ref()
                    .map_or_else(Vec::new, |view| next_step_buttons(steps, view, cx)),
            ),
            _ => self.render_work(block, &row_cx, view.as_ref(), cx),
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
        cx: &App,
    ) -> AnyElement {
        if let Body::Tool(tool) = &block.body {
            return self.render_call(block, tool, row_cx, view, cx);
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
            call.as_ref()
                .zip(view)
                .map(|(call, view)| self.disclosure_control(call, view.clone()))
                .unwrap_or_default(),
            cx,
        )
    }

    /// A row's width (the list's, less the row insets), once laid out.
    fn content_width(&self) -> Option<f32> {
        let width = self.list_w.get();
        (width > 0.).then_some((width - 2. * theme::S6).min(theme::TX_TEXT_W))
    }

    /// One call as its row draws it, alone or in a group: its disclosure
    /// (the whole line the pointer's toggle, its `›`, the keyboard's
    /// target, its folds) when it has details to open.
    fn render_call(
        &self,
        stamped: &ferrite_core::transcript::Block,
        tool: &ferrite_core::transcript::ToolBlock,
        row_cx: &pane::block::RowCx,
        view: Option<&Entity<Self>>,
        cx: &App,
    ) -> AnyElement {
        let block = stamped.id;
        let call = DisclosureId::Tool(tool.call.clone());
        if self.input.presentation.agents.draws(tool) {
            let face = self.input.presentation.agents.get(&tool.call);
            let control = pane::StepControl {
                press: view
                    .filter(|_| face.is_some_and(pane::AgentFace::opens))
                    .map(|view| {
                        let on = face.and_then(|face| face.on.as_ref());
                        agent_opener(&tool.call, on.map(|on| on.machine.as_str()), view.clone())
                    }),
                targeted: self.targeted(&call),
            };
            return pane::render_agent(block, tool, row_cx, pane::AgentRowCx { face, control }, cx);
        }
        let expanded = self.tool_state(&call) == DisclosureState::Expanded;
        let mut control = view
            .filter(|_| pane::tools::tool_has_details(tool))
            .map(|view| self.disclosure_control(&call, view.clone()))
            .unwrap_or_default();
        if let Some(path) = self.whole_path(tool) {
            control.press = control.press.map(|press| press.tip(path));
        }
        pane::tools::render_tool(
            block,
            tool,
            row_cx,
            pane::block::ToolCx {
                expanded,
                control,
                link: background_opener(tool, view),
                at: stamped.at.clone(),
            },
            cx,
        )
    }

    /// The path a call on a file names, whole, for its row's tip: the row
    /// itself shows the file's name.
    fn whole_path(&self, tool: &ferrite_core::transcript::ToolBlock) -> Option<String> {
        use ferrite_core::attachment_transfer::{has_any_root, join_remote};
        let (path, more) = pane::tools::named_file(tool)?;
        let root = self.input.presentation.workspace.as_deref();
        Some(match root.filter(|_| !has_any_root(std::path::Path::new(path))) {
            Some(root) => format!("{}{more}", join_remote(root, &[path]).display()),
            None => format!("{path}{more}"),
        })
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
        window: &mut Window,
        cx: &App,
    ) -> AnyElement {
        let (Some(id), Some(leader)) = (Self::group_id(row), row.blocks().first()) else {
            return div().into_any_element();
        };
        let expanded = self.group_expanded(row);
        let control = view
            .clone()
            .map(|view| self.disclosure_control(&id, view))
            .unwrap_or_default();
        if pane::is_agent_steps(row.blocks(), &self.input.presentation.agents) {
            let clock = pane::AgentClock::across(
                pane::group_tools(row.blocks())
                    .filter_map(|tool| self.input.presentation.agents.get(&tool.call)?.clock),
            );
            let rows = if expanded {
                row.blocks()
                    .iter()
                    .map(|block| self.render_work(block, row_cx, view.as_ref(), cx))
                    .collect()
            } else {
                Vec::new()
            };
            return pane::render_agent_steps(
                leader,
                row.blocks(),
                row_cx,
                pane::AgentStepsCx {
                    control,
                    open: expanded,
                    clock,
                    rows,
                },
                cx,
            );
        }
        let names = pane::FileNames::of(row.blocks());
        let row_cx = &pane::block::RowCx {
            names: &names,
            ..*row_cx
        };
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
                .map(|block| self.render_work(block, row_cx, view.as_ref(), cx))
                .collect()
        };
        let group = pane::tools::render_tool_group(
            leader,
            row.blocks(),
            row_cx,
            pane::tools::GroupCx {
                control,
                members: Box::new(members),
                list: list.as_deref().map(|list| (list, opened)),
                view_h: self.list_h.get(),
            },
            cx,
        );
        if list.as_deref().is_some_and(|list| !list.settled()) {
            window.request_animation_frame();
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

    /// A disclosure's control: the whole row toggles it, with the tip
    /// saying which way, and holds the keys while the walk is on it.
    fn disclosure_control(&self, call: &DisclosureId, view: Entity<Self>) -> pane::StepControl {
        let expanded = self.tool_state(call) == DisclosureState::Expanded;
        let tip = match (call, expanded) {
            (DisclosureId::Reasoning(_), false) => "Show reasoning",
            (DisclosureId::Reasoning(_), true) => "Hide reasoning",
            (DisclosureId::Group(_), false) => "Show tool calls",
            (DisclosureId::Group(_), true) => "Hide tool calls",
            (_, false) => "Show tool details",
            (_, true) => "Hide tool details",
        };
        let clicked = call.clone();
        let press = pane::StepPress::new(move |_, cx| {
            view.update(cx, |view, cx| {
                view.clear_output_selection(cx);
                view.toggle_disclosure(clicked.clone(), cx);
            })
        })
        .tip(tip);
        #[cfg(any(test, feature = "test-support"))]
        let press = {
            let sink = self.disclosure_bounds.clone();
            let drawn = call.clone();
            press.drawn(move |bounds| {
                sink.borrow_mut().insert(drawn.clone(), bounds);
            })
        };
        pane::StepControl {
            press: Some(press),
            targeted: self.targeted(call),
        }
    }
}
