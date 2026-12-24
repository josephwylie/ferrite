//! Background work (Claude's, `claude/parity/bg-tasks-panel.png`): the
//! calls a Thread launched into the background (`ToolBlock::background`,
//! HD64), read off its transcript's rows, the one source of truth.
//!
//! - **The Overview's group**: each piece of work still running, its title
//!   over what it runs and its clock from the launch, its stop at its end.
//!   A row opens the Surface.
//! - **The Surface**: a tab of the Thread's Panel (ADR 0039),
//!   `Background`. `Running N`, a row per piece of work, its stop under
//!   the pointer, a command's opening on its output in mono (`$ command`,
//!   the lines so far, or `No output yet`); then `Finished N`, a row each
//!   with how long it took, opening on its output and, where it did not end
//!   well, how (`[exited with code 3]`, `[cut off when the session ended]`).
//!
//! There is no shelf over the Composer: running work lives here, in the
//! line under the transcript, and a command's own row (`pane::background_link`,
//! `View live output ▸`). A subagent's row has no such link: it opens the
//! agent, as T3 Code's does.

use super::*;
use ferrite_ui::group::{group, group_row, groups};
use ferrite_ui::status_mark::Mark;
use ferrite_ui::theme::*;
use crate::cockpit::background_work::{
    ended_line, BackgroundEvent, BackgroundInputs, BackgroundView, Output, StopControl, StopTarget, Work,
};
use crate::cockpit::surfaces::SurfaceId;
use ferrite_core::ThreadKey;
use ferrite_pane::pane::WorkKind;
use ferrite_core::transcript::{Ended, ToolBlock};
use ferrite_core::transcript::tools::{policy, ToolKind};

/// How many of a running command's last output lines its card shows.
const TAIL_LINES: usize = 12;

impl CockpitView {
    /// Open `thread`'s Background Surface.
    pub(crate) fn open_background(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        self.upsert_surface(thread, SurfaceId::Background, cx);
    }
}

impl BackgroundView {
    /// The Overview's `Background tasks` group: each piece of work still
    /// running, a press on it opening the Background Surface; none while
    /// nothing runs.
    pub(in crate::cockpit) fn section(&self, inputs: &BackgroundInputs, cx: &mut Context<Self>) -> Option<Div> {
        let thread = inputs.thread;
        if inputs.running.is_empty() {
            return None;
        }
        let count = Some(inputs.running.len().to_string());
        Some(group("panel-background", "Background tasks", count).children(
            inputs.running.iter().enumerate().map(|(index, work)| {
                let id = SharedString::from(format!("panel-background-{index}"));
                let stop = stop_square(inputs, work, cx);
                let row = self
                    .running_row(id, inputs, work, cx)
                    // Its words end before the stop laid over its end.
                    .when(stop.is_some(), |row| row.pr(px(S4 + CTL_XS + S4)))
                    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                        cx.emit(BackgroundEvent::Open(thread));
                    }));
                div().relative().child(row).children(stop.map(|stop| {
                    div().absolute().top_0().bottom_0().right(px(S4)).flex().items_center().child(stop)
                }))
            }),
        ))
    }

    /// The Background Surface's body: `Running N` and `Finished N`, a row
    /// each. A command's row opens on its output and shuts again; an
    /// agent's opens the agent. Under the pointer a running row shows its
    /// stop where the Session can stop it.
    pub(in crate::cockpit) fn pane(&self, inputs: &BackgroundInputs, cx: &mut Context<Self>) -> Div {
        let thread = inputs.thread;
        let mut list = groups().debug_selector(|| "background-pane".into());
        if !inputs.running.is_empty() {
            let count = Some(inputs.running.len().to_string());
            list = list.child(group("background-running", "Running", count).children(
                inputs.running.iter().enumerate().map(|(index, work)| {
                    let id = SharedString::from(format!("background-running-{index}"));
                    let call = work.call.clone();
                    let agent = work.task.kind == WorkKind::Subagent;
                    let open = call.as_ref().is_some_and(|call| !agent && self.is_turned(thread, call));
                    let row = self.running_row(id.clone(), inputs, work, cx).on_click(cx.listener(
                        move |view, _: &ClickEvent, _, cx| match (&call, agent) {
                            (Some(call), true) => cx.emit(BackgroundEvent::OpenAgent { thread, call: call.clone() }),
                            (Some(call), false) => view.turn(thread, call.clone(), cx),
                            (None, _) => {}
                        },
                    ));
                    let output = work
                        .call
                        .as_ref()
                        .and_then(|call| inputs.calls.get(call))
                        .filter(|_| open)
                        .map(|call| output_block(call, true));
                    with_stop(id, row, stop_square(inputs, work, cx), output)
                }),
            ));
        }
        if !inputs.finished.is_empty() {
            let count = Some(inputs.finished.len().to_string());
            list = list.child(group("background-finished", "Finished", count).children(
                inputs.finished.iter().rev().enumerate().map(|(index, (row, finished))| {
                    let held = inputs.calls.get(&finished.call);
                    let (hue, sub) = match finished.ended {
                        Ended::Done => (OK, None),
                        Ended::Failed => (DANGER, Some("Failed".into())),
                        Ended::Stopped => (TEXT_3, Some("Stopped".into())),
                        Ended::CutOff => (TEXT_3, Some("Cut off".into())),
                    };
                    let mark = Mark::Dot(hue);
                    let took = finished.took.map(ferrite_core::progress::settled_duration_label);
                    let sub: String = sub.or(took).unwrap_or_default();
                    let id = SharedString::from(format!("background-finished-{index}"));
                    let key = finished.call.clone();
                    let open = self.is_turned(thread, &key);
                    let output = match self.output(thread, &key).filter(|_| open) {
                        Some(Output::Read(call)) => Some(output_block(call, true)),
                        Some(Output::Reading) => Some(reading_block()),
                        None => held.filter(|_| open).map(|call| output_block(call, true)),
                    };
                    let (at, holds) = (*row, held.is_some());
                    let title = SharedString::from(finished.title.clone());
                    let row = group_row(id.clone(), Some(mark), title, sub, cx).on_click(cx.listener(
                        move |view, _: &ClickEvent, _, cx| {
                            view.turn_finished(thread, key.clone(), at, holds, cx)
                        },
                    ));
                    with_stop(id, row, None, output)
                }),
            ));
        }
        list
    }

    /// A running piece of work's row: the working ring, its title, and
    /// under it what it runs and how long it has (`npm run dev · 14m`), or
    /// where its stop stands once one is sent.
    fn running_row(
        &self,
        id: SharedString,
        inputs: &BackgroundInputs,
        work: &Work,
        cx: &mut Context<Self>,
    ) -> gpui::component::button::Button {
        let stop = self.stop_control(inputs, std::slice::from_ref(work));
        let sub = match stop {
            Some(StopControl { refused: Some(why), .. }) => div()
                .debug_selector(|| "background-row-refused".into())
                .truncate()
                .text_color(rgb(DANGER))
                .child(SharedString::from(format!("Couldn\u{2019}t stop: {why}"))),
            Some(StopControl { stopping: true, .. }) => {
                div().debug_selector(|| "background-row-stopping".into()).child("Stopping...")
            }
            _ => running_sub(inputs, work),
        };
        group_row(id, Some(Mark::Working), work_title(work), sub, cx)
    }
}

/// What a piece of work runs and how long it has.
fn running_sub(inputs: &BackgroundInputs, work: &Work) -> Div {
    let title = work_title(work);
    let what = work
        .call
        .as_ref()
        .and_then(|call| inputs.calls.get(call))
        .map(|call| SharedString::from(call.summary.clone()))
        .filter(|what| !what.is_empty() && *what != title);
    let between = what.is_some();
    div()
        .flex()
        .min_w_0()
        .children(what.map(|what| div().min_w_0().truncate().child(what)))
        .children(work.task.launched.map(|launched| {
            div()
                .flex()
                .flex_shrink_0()
                .when(between, |clock| clock.child(" \u{b7} "))
                .child(ferrite_pane::pane::background_clock(launched).text_color(rgb(TEXT_3)))
        }))
}

/// A row with what it holds: its stop laid over its end under the pointer,
/// and its output under it while it is open.
fn with_stop(id: SharedString, row: gpui::component::button::Button, stop: Option<AnyElement>, output: Option<Div>) -> Div {
    let hover = SharedString::from(format!("{id}-hover"));
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .relative()
                .group(hover.clone())
                .child(row)
                .children(stop.map(|stop| {
                    div()
                        .absolute()
                        .top(px(S3))
                        .right(px(S3))
                        .invisible()
                        .group_hover(hover, |style| style.visible())
                        .child(stop)
                })),
        )
        .children(output.map(|output| output.pl(px(S4 + ICON + S4)).pr(px(S4)).pb(px(S4))))
}

/// The white square that stops a piece of work, where the Session can.
fn stop_square(
    inputs: &BackgroundInputs,
    work: &Work,
    cx: &mut Context<BackgroundView>,
) -> Option<AnyElement> {
    let target: StopTarget = inputs.targets(std::slice::from_ref(work)).pop()?;
    let (thread, generation) = (inputs.thread, inputs.generation);
    Some(
        ferrite_ui::components::icon_button(
            SharedString::from(format!("background-stop-{}", work.handle())),
            icons::STOP,
            ferrite_ui::components::IconSize::Inline,
            "Stop",
            cx,
        )
        .tip("Stop")
        .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            cx.emit(BackgroundEvent::Stop { thread, generation, target: target.clone() });
        }))
        .into_any_element(),
    )
}

fn work_title(work: &Work) -> SharedString {
    let label = work.task.label.trim();
    if !label.is_empty() {
        label.to_owned().into()
    } else if work.task.kind == WorkKind::Subagent {
        "Subagent".into()
    } else {
        "Command".into()
    }
}

/// What a piece of work is called: its provider-authored title, else what
/// the call ran.
pub(in crate::cockpit) fn label(call: &ToolBlock) -> SharedString {
    call.work_title().to_owned().into()
}

/// A command's output in mono, as Claude's pane has it: `$ command`, its
/// last lines (`No output yet` while it has printed nothing), and how it
/// ended where that was not well. An agent's block is its report.
pub(in crate::cockpit) fn output_block(call: &ToolBlock, command: bool) -> Div {
    let agent = policy(&call.name).kind == ToolKind::Agent;
    let ended = Ended::of(call);
    let mut lines: Vec<SharedString> = Vec::new();
    if command && !agent && !call.summary.is_empty() {
        lines.push(format!("$ {}", call.summary).into());
    }
    let text = match ended {
        // Less the code, which the last line says.
        Some(Ended::Failed) => pane::shell(call).output,
        _ => call.output.as_ref().map(|output| output.text.as_str()),
    }
    .unwrap_or("");
    let shown: Vec<&str> = text.lines().collect();
    let tail = &shown[shown.len().saturating_sub(TAIL_LINES)..];
    if tail.is_empty() {
        match ended {
            None => lines.push("No output yet".into()),
            Some(Ended::Done) => lines.push("No output".into()),
            Some(_) => {}
        }
    }
    lines.extend(tail.iter().map(|line| SharedString::from(line.to_string())));
    lines.extend(Some(call).filter(|_| !agent).and_then(ended_line));
    output_lines(lines)
}

/// Where an output will stand once it is read.
fn reading_block() -> Div {
    output_lines(vec!["Reading\u{2026}".into()])
}

fn output_lines(lines: Vec<SharedString>) -> Div {
    div()
        .debug_selector(|| "background-output".into())
        .flex()
        .flex_col()
        .min_w_0()
        .font_family(FONT_CODE)
        .font_weight(W_CODE)
        .text_size(px(T_SM))
        .text_color(rgb(TEXT_2))
        .children(
            lines
                .into_iter()
                .map(|line| div().min_w_0().truncate().child(line)),
        )
}
