//! Background work at the transcript's foot (T3's `ThreadNowLine`, ADR
//! 0038): while a Thread has work running in the background, the last row
//! of its Main transcript says so (`Waiting on 2 subagents`), with
//! `Details`, which lists the work under the line as a tree, and `Stop`.
//! The work itself lives in the rail's Background tasks section and the
//! Background Surface (`panel::background`); the line and its tree read
//! the same calls (`Transcript::background_calls`).
//!
//! Its state is its own view's (ADR 0041), `BackgroundView`: the stops
//! sent and where each stands, the lines opened on their tree and the
//! cards turned from how they start. It has no render of its own: the root
//! draws it wherever it shows (the line, the Overview's section, the
//! Surface), each with `BackgroundInputs`, which the root reads off the
//! Thread. What the operator asks of it it says as a
//! `BackgroundEvent`. Sending a stop is a Server call, so the root sends
//! it and tells the view; the view keeps the count of sends and the timer
//! that offers `Retry`.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use gpui::{App, WeakEntity};

use super::panel::background::{label, output_block};
use super::*;

use ferrite_core::activity::{AgentKey, Subject, ToolTiming};
use crate::facts::ThreadFacts;
use ferrite_core::transcript::tools::{policy, ToolKind};
use ferrite_core::transcript::{Block, BlockId, Body, Ended, HandedBack, ToolBlock, ToolState};
use ferrite_core::ThreadKey;
use ferrite_pane::pane::{BackgroundTask, WorkKind};
use ferrite_pane::transcript::TranscriptTail;

/// How long a `Stop` may go unanswered while the task still runs before the
/// line offers `Retry`.
pub(super) const STOP_SETTLES_WITHIN: std::time::Duration = std::time::Duration::from_secs(10);

const STOP_NOT_SETTLED: &str = "the provider did not stop it";

/// What a `Stop` ends: a provider task by its id, or a subagent by its key.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum StopTarget {
    Command(String),
    Agent(AgentKey),
}

/// Where a `Stop` on one target stands. `answered` is how many refusals of
/// the target's task were already accounted for when the stop was sent (a
/// count above it is this stop's own).
#[derive(Clone, PartialEq, Eq)]
pub(super) enum StopState {
    /// Sent, the provider not yet heard from. `nonce` names this send, so
    /// the timer of an earlier one cannot settle it.
    Stopping { nonce: u64, answered: u32 },
    /// The provider said no, or the send failed, with the reason.
    Refused(String),
    /// Unanswered past `STOP_SETTLES_WITHIN`: `Retry` is offered, and an
    /// answer that still comes is read as this stop's.
    Unsettled { answered: u32 },
}

/// One piece of work still running. A command is the provider's task
/// (`call` is the call that launched it, which holds its output); a
/// subagent is an agent launched into the background, or any still working
/// after Main's turn; a Delegate is one open on another machine; a monitor
/// is a PR the Server watches.
#[derive(Clone)]
pub(super) struct Work {
    pub(super) task: BackgroundTask,
    pub(super) stop: Option<StopTarget>,
    pub(super) call: Option<String>,
    /// It holds the Thread working, so the line waits on it (T3's
    /// `awaited`): every command and subagent, and a watch while it holds.
    pub(super) holds: bool,
}

impl Work {
    /// What names the work in a control or a list: its call, else its task.
    pub(super) fn handle(&self) -> String {
        match (&self.call, &self.stop) {
            (Some(call), _) => call.clone(),
            (None, Some(StopTarget::Command(id))) => id.clone(),
            _ => self.task.label.clone(),
        }
    }
}

/// Every piece of background work the Thread knows of, whichever view asks:
/// the provider's tasks, the agents still working, the calls that launched
/// work into the background that nothing else accounts for, and what the
/// Server holds of it as the Facts hold it, which the details card reads
/// too: the PRs it watches and its open Delegates.
///
/// In the order every view lists it: by kind, then as the calls were made.
fn running_work(open: &ferrite_client::cockpit::ThreadView<'_>, facts: Option<&ThreadFacts>) -> Vec<Work> {
    use ferrite_core::activity::AgentStatus;
    use ferrite_core::progress::TaskStatus;
    let transcript = open.transcript();
    let timings = open.activity().main().timings();
    // Since when a call's work runs, where Ferrite heard it start.
    let since = |call: &str| match timings.get(call) {
        Some(ToolTiming::Running(since)) => Some(*since),
        _ => None,
    };
    let mut work: Vec<Work> = transcript
        .progress()
        .background()
        .iter()
        .filter(|task| task.status == TaskStatus::Working)
        .map(|task| {
            let call = transcript.background_calls().find(|call| {
                call.background
                    .as_ref()
                    .is_some_and(|background| background.task == task.id)
            });
            let named = task.label.trim();
            Work {
                task: BackgroundTask {
                    kind: WorkKind::Command,
                    label: if named.is_empty() {
                        call.map(|call| label(call).to_string()).unwrap_or_default()
                    } else {
                        named.to_owned()
                    },
                    launched: call.and_then(|call| since(&call.call)),
                    activity: None,
                },
                stop: Some(StopTarget::Command(task.id.clone())),
                call: call.map(|call| call.call.clone()),
                holds: true,
            }
        })
        .collect();
    for (names, agent) in open.activity().running_agents() {
        let stoppable = agent.status() != AgentStatus::Unknown;
        // The name the transcript holds a call by, for the label and the
        // drill-in.
        let known = names.iter().find_map(|name| transcript.tool(name));
        // While its call is open Main's turn waits on it: not background work.
        if known.is_some_and(|call| call.state == ToolState::Running && !call.in_background()) {
            continue;
        }
        let call = known.map(|call| &call.call).or(names.first()).cloned();
        work.push(Work {
            task: BackgroundTask {
                kind: WorkKind::Subagent,
                label: known.map(|call| label(call).to_string()).unwrap_or_default(),
                launched: agent.transcript().turn_started(),
                activity: Some(
                    agent.transcript().progress().detail.split_whitespace().collect::<Vec<_>>().join(" "),
                ),
            },
            stop: stoppable.then(|| StopTarget::Agent(agent.key().clone())),
            call,
            holds: true,
        });
    }
    let known: Vec<String> = work.iter().filter_map(|work| work.call.clone()).collect();
    for call in transcript.background_calls() {
        let Some(background) = call.background.as_ref().filter(|_| call.in_background()) else {
            continue;
        };
        if known.contains(&call.call) {
            continue;
        }
        let agent = policy(&call.name).kind == ToolKind::Agent;
        work.push(Work {
            task: BackgroundTask {
                kind: if agent { WorkKind::Subagent } else { WorkKind::Command },
                label: label(call).to_string(),
                launched: since(&call.call),
                activity: None,
            },
            stop: (!agent).then(|| StopTarget::Command(background.task.clone())),
            call: Some(call.call.clone()),
            holds: true,
        });
    }
    let (watched, delegates) = facts.map_or((&[][..], &[][..]), |facts| {
        (&facts.watching.prs[..], &facts.delegating.delegates[..])
    });
    // T3's PR watch task: one per watched PR, held or not.
    work.extend(watched.iter().map(|pr| Work {
        task: BackgroundTask {
            kind: WorkKind::Monitor,
            label: format!("Watching pull request #{}", pr.number),
            launched: None,
            activity: None,
        },
        stop: None,
        call: None,
        holds: pr.holds,
    }));
    // Each open Delegate, by its title and machine as its transcript row
    // names it in T3 (`on pc`), doing what holds it up there. Its stop is
    // its Lineage row's: the line's stops what runs here.
    work.extend(delegates.iter().filter(|delegate| !delegate.status.ended()).map(|delegate| Work {
        task: BackgroundTask {
            kind: WorkKind::Delegate,
            label: format!(
                "{} on {}",
                delegate.title.as_deref().unwrap_or("Delegate"),
                delegate.machine
            ),
            launched: None,
            activity: delegate.problem.clone(),
        },
        stop: None,
        call: None,
        holds: true,
    }));
    // As their calls stand in the transcript: the provider lists its tasks,
    // and acknowledges launches made together, in no order.
    let calls: HashMap<&str, usize> = transcript
        .blocks()
        .iter()
        .enumerate()
        .filter_map(|(at, block)| match &block.body {
            Body::Tool(call) => Some((call.call.as_str(), at)),
            _ => None,
        })
        .collect();
    work.sort_by_key(|work| {
        // One whose row was let go of was called before all that are here.
        let at = work.call.as_deref().map(|call| calls.get(call).map_or(0, |at| at + 1));
        (work.task.kind, at.unwrap_or(usize::MAX))
    });
    work
}

/// A sent stop: by Thread and Session generation (a provider reuses task
/// ids), and what it ends.
type Stop = (ThreadKey, u64, StopTarget);

/// The last line of `call`'s output, where its work did not end well; none for
/// a failure without a code, whose output is the reason.
pub(super) fn ended_line(call: &ToolBlock) -> Option<SharedString> {
    Some(match Ended::of(call)? {
        Ended::Done => return None,
        Ended::Failed => format!("[exited with code {}]", pane::shell(call).exit?).into(),
        Ended::Stopped => "[stopped]".into(),
        Ended::CutOff => "[cut off when the session ended]".into(),
    })
}

/// The output of finished work whose row this window does not hold.
pub(super) enum Output {
    /// Asked for, and on its way.
    Reading,
    Read(ToolBlock),
}

/// What the background work draws of one Thread, as the window has it this
/// frame.
pub(crate) struct BackgroundInputs {
    pub(super) thread: ThreadKey,
    pub(super) generation: u64,
    /// Main's turn runs.
    pub(super) busy: bool,
    /// The Session can stop a command.
    stops_tasks: bool,
    pub(super) running: Vec<Work>,
    /// What the provider said to the stops of each running command: how
    /// many times it refused, and the last reason.
    refusals: HashMap<String, (u32, String)>,
    /// Oldest first, each by the row of its call.
    pub(super) finished: Vec<(BlockId, HandedBack)>,
    /// The blocks of the calls above, by call, where they were asked for and
    /// this window holds them.
    pub(super) calls: HashMap<String, ToolBlock>,
}

impl BackgroundInputs {
    /// What the line under Main's transcript speaks for: the list under it
    /// while that is `open`, which is all that runs. Shut, while Main's turn
    /// runs its agents are rows of the transcript, so they are not counted.
    pub(super) fn line_work(&self, open: bool) -> Vec<Work> {
        let mut work = self.running.clone();
        if self.busy && !open {
            work.retain(|work| !matches!(work.task.kind, WorkKind::Subagent | WorkKind::Delegate));
        }
        work
    }

    /// Whether the line says `Waiting` on `work`: no turn of Main's runs,
    /// and some of it holds the Thread. A watch alone that holds nothing
    /// runs (T3's `backgroundWorkHoldsCompletion`).
    pub(super) fn waiting(&self, work: &[Work]) -> bool {
        !self.busy && work.iter().any(|work| work.holds)
    }

    /// What `Stop` can end among `work`: a command only where the Session
    /// can stop tasks, a subagent only once its status is known to be
    /// running.
    pub(super) fn targets(&self, work: &[Work]) -> Vec<StopTarget> {
        work.iter()
            .filter_map(|work| work.stop.clone())
            .filter(|target| self.stops_tasks || matches!(target, StopTarget::Agent(_)))
            .collect()
    }

    fn refusal(&self, target: &StopTarget) -> Option<(u32, &str)> {
        match target {
            StopTarget::Command(id) => self.refusals.get(id).map(|(count, why)| (*count, why.as_str())),
            StopTarget::Agent(_) => None,
        }
    }
}

/// What a `Stop` (T3's, one word whatever it ends) leaves running: work the
/// Session cannot stop, which the line names beside it.
fn stop_leaves(work: &[Work], targets: &[StopTarget]) -> Option<String> {
    let left = |kind| {
        work.iter()
            .filter(|work| work.task.kind == kind && !work.stop.as_ref().is_some_and(|stop| targets.contains(stop)))
            .count()
    };
    let (commands, agents, delegates) =
        (left(WorkKind::Command), left(WorkKind::Subagent), left(WorkKind::Delegate));
    let counted = |count: usize, noun: &str| {
        (count > 0).then(|| format!("{count} {noun}{}", if count == 1 { "" } else { "s" }))
    };
    let parts: Vec<String> = [counted(commands, "command"), counted(agents, "agent"), counted(delegates, "delegate")]
        .into_iter()
        .flatten()
        .collect();
    (!parts.is_empty()).then(|| format!("{} left running", parts.join(" and ")))
}

/// A `Stop` as it draws.
#[derive(Clone, Hash)]
pub(super) struct StopControl {
    pub(super) leaves: Option<String>,
    pub(super) stopping: bool,
    pub(super) refused: Option<String>,
}

/// The line's `Stop`: the refusal, the button itself and what stays running.
fn stop_elements(
    control: &StopControl,
    thread: ThreadKey,
    on_stop: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> Vec<AnyElement> {
    let mut elements: Vec<AnyElement> = Vec::new();
    if let Some(why) = &control.refused {
        elements.push(
            div()
                .debug_selector(|| "background-stop-refused".into())
                .text_color(rgb(ferrite_ui::theme::DANGER))
                .child(SharedString::from(format!("Couldn\u{2019}t stop: {why}")))
                .into_any_element(),
        );
    }
    let label = if control.stopping {
        "Stopping..."
    } else if control.refused.is_some() {
        "Retry"
    } else {
        "Stop"
    };
    let button = pane::inline_button(("background-stop-all", thread.thread().get() as usize), label);
    let button = if control.stopping {
        button.debug_selector(|| "background-stopping".into())
    } else {
        button
            .debug_selector(|| "background-stop-all".into())
            .on_click(on_stop)
    };
    elements.push(
        div()
            .debug_selector(move || format!("background-stop-says-{label}"))
            .child(button)
            .into_any_element(),
    );
    if let Some(remains) = &control.leaves {
        let selector = format!("background-stop-remains-{remains}");
        elements.push(
            div()
                .debug_selector(move || selector.clone())
                .text_color(rgb(ferrite_ui::theme::TEXT_2))
                .child(SharedString::from(remains.clone()))
                .into_any_element(),
        );
    }
    elements
}

/// What the background work asks of the window.
#[derive(Clone)]
pub(crate) enum BackgroundEvent {
    /// A row of the Overview's section: the Background Surface.
    Open(ThreadKey),
    /// An agent's branch under the line, or its row in the Background
    /// Surface: the agent the call started.
    OpenAgent { thread: ThreadKey, call: String },
    /// The line's `Stop`, or `Retry`: every piece of work it lists that the
    /// Session can stop.
    StopLine(ThreadKey),
    /// A stop square: `target` of the Thread's Session `generation`.
    Stop { thread: ThreadKey, generation: u64, target: StopTarget },
    /// The output of the finished `call`, at `row` of the history.
    Read { thread: ThreadKey, call: String, row: BlockId },
}

/// Every Thread's background work as the window keeps it: the stops sent,
/// the lines opened and the cards turned.
pub(crate) struct BackgroundView {
    /// The work a `Stop` was pressed for: the line reads `Stopping...`
    /// until it ends, or `Retry` once one refused.
    stops: HashMap<Stop, StopState>,
    /// How many stops `stops` has taken, to tell one send's timer from
    /// another's.
    sends: u64,
    /// The lines opened on their tree, with where each is scrolled to: open
    /// until `Hide`, or until nothing runs.
    opened: HashMap<ThreadKey, gpui::ScrollHandle>,
    /// The Background Surface's cards turned from how they start (running
    /// open, finished closed), by call.
    turned: HashMap<ThreadKey, HashSet<String>>,
    /// What the open cards of finished work show that had to be read, by call.
    outputs: HashMap<(ThreadKey, String), Output>,
}

impl EventEmitter<BackgroundEvent> for BackgroundView {}

impl BackgroundView {
    pub(super) fn new() -> Self {
        Self {
            stops: HashMap::new(),
            sends: 0,
            opened: HashMap::new(),
            turned: HashMap::new(),
            outputs: HashMap::new(),
        }
    }

    /// The line under Main's transcript, over its tree while it is open;
    /// none while nothing runs in the background.
    pub(super) fn line(&self, this: WeakEntity<Self>, inputs: &BackgroundInputs) -> Option<TranscriptTail> {
        let thread = inputs.thread;
        let open = self.opened.get(&thread).cloned();
        let work = inputs.line_work(open.is_some());
        let waiting = inputs.waiting(&work);
        let tasks: Vec<BackgroundTask> = work.iter().map(|work| work.task.clone()).collect();
        let mut presented = pane::present_background_work(&tasks, waiting)?;
        let stop = self.stop_control(inputs, &work);
        // The tree says what each piece is doing, and for how long.
        if open.is_some() {
            presented.description = None;
        }
        let single = match work.as_slice() {
            [only] if open.is_none() => only.task.launched,
            _ => None,
        };
        let branches = if open.is_some() { branches(inputs, &work) } else { Vec::new() };
        let clock_widths: Vec<usize> = clocks(&work, open.is_some())
            .map(|launched| clock_reading(launched).len())
            .collect();
        let key = {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            (
                "background-work",
                thread,
                &presented.title,
                &presented.description,
                &stop,
                work.iter().map(|work| (&work.stop, &work.call)).collect::<Vec<_>>(),
                clock_widths,
                open.is_some(),
                branches.iter().map(BranchFace::drawn).collect::<Vec<_>>(),
            )
                .hash(&mut hasher);
            hasher.finish()
        };
        Some(TranscriptTail {
            key,
            render: std::rc::Rc::new(move |_: &mut Window, cx: &mut gpui::App| {
                let emit = |event: BackgroundEvent| {
                    let this = this.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                        let event = event.clone();
                        let _ = this.update(cx, |_, cx| cx.emit(event));
                    }
                };
                let mut actions: Vec<AnyElement> = Vec::new();
                if let Some(launched) = single {
                    actions.push(
                        pane::background_clock(launched)
                            .debug_selector(|| "background-line-clock".into())
                            .into_any_element(),
                    );
                }
                actions.push(
                    pane::inline_button(
                        ("background-details", thread.thread().get() as usize),
                        if open.is_some() { "Hide" } else { "Details" },
                    )
                    .debug_selector(|| "background-details".into())
                    // Down, not click: work that starts or ends moves the
                    // line, and a click needs it still under the pointer.
                    .on_mouse_down(gpui::MouseButton::Left, {
                        let this = this.clone();
                        move |_, _, cx| {
                            let _ = this.update(cx, |view, cx| view.toggle(thread, cx));
                        }
                    })
                    .into_any_element(),
                );
                if let Some(control) = &stop {
                    actions.extend(stop_elements(
                        control,
                        thread,
                        emit(BackgroundEvent::StopLine(thread)),
                    ));
                }
                let line = thread.thread().get();
                let tree = open.as_ref().map(|scroll| {
                    let branches = branches
                        .iter()
                        .map(|branch| {
                            branch.draw(|call| Box::new(emit(BackgroundEvent::OpenAgent { thread, call })))
                        })
                        .collect();
                    pane::background_tree(line, scroll, branches, cx)
                });
                pane::background_work_line(line, presented.clone(), actions, tree).into_any_element()
            }),
        })
    }

    /// The `Stop` of `work`: what it says, and where the stops it sent stand.
    pub(super) fn stop_control(&self, inputs: &BackgroundInputs, work: &[Work]) -> Option<StopControl> {
        let targets = inputs.targets(work);
        if targets.is_empty() {
            return None;
        }
        let stops: Vec<Option<StopState>> = targets
            .iter()
            .map(|target| self.stop_state(inputs, target))
            .collect();
        Some(StopControl {
            leaves: stop_leaves(work, &targets),
            stopping: stops.iter().all(|stop| matches!(stop, Some(StopState::Stopping { .. }))),
            refused: stops.iter().find_map(|stop| match stop {
                Some(StopState::Refused(why)) => Some(why.clone()),
                _ => None,
            }),
        })
    }

    /// Where the stop of `target` stands: what was sent, read with what the
    /// provider has since said of it.
    fn stop_state(&self, inputs: &BackgroundInputs, target: &StopTarget) -> Option<StopState> {
        let sent = self
            .stops
            .get(&(inputs.thread, inputs.generation, target.clone()))?;
        match (sent, inputs.refusal(target)) {
            (
                StopState::Stopping { answered, .. } | StopState::Unsettled { answered },
                Some((count, why)),
            ) if count > *answered => Some(StopState::Refused(why.to_owned())),
            (StopState::Unsettled { .. }, _) => Some(StopState::Refused(STOP_NOT_SETTLED.into())),
            _ => Some(sent.clone()),
        }
    }

    /// `stop` was sent, when the provider had refused its task `refused`
    /// times: it reads `Stopping...` until it is answered or the timer
    /// offers `Retry`.
    fn sent(&mut self, stop: Stop, refused: u32, cx: &mut Context<Self>) {
        let answered = match self.stops.get(&stop) {
            Some(StopState::Unsettled { answered }) if refused <= *answered => answered + 1,
            _ => refused,
        };
        self.sends += 1;
        let nonce = self.sends;
        self.stops.insert(stop.clone(), StopState::Stopping { nonce, answered });
        self.offer_retry_unless_settled(stop, nonce, cx);
        cx.notify();
    }

    /// The send of `stop` failed, with the reason.
    fn refused(&mut self, stop: Stop, why: String, cx: &mut Context<Self>) {
        self.stops.insert(stop, StopState::Refused(why));
        cx.notify();
    }

    /// A provider that never answers a stop leaves the work running: after
    /// `STOP_SETTLES_WITHIN` the line says so and offers `Retry`.
    fn offer_retry_unless_settled(&self, stop: Stop, nonce: u64, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(STOP_SETTLES_WITHIN).await;
            this.update(cx, |view, cx| {
                if let Some(state) = view.stops.get_mut(&stop) {
                    if let StopState::Stopping { nonce: sent, answered } = *state {
                        if sent == nonce {
                            *state = StopState::Unsettled { answered };
                            cx.notify();
                        }
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Forget the stops of work that has ended, or of a Session that has,
    /// and shut the tree once nothing runs. `inputs` is none for a
    /// Thread not open.
    fn prune(&mut self, inputs: impl Fn(ThreadKey) -> Option<BackgroundInputs>) {
        let threads: HashSet<ThreadKey> =
            self.stops.keys().map(|(thread, _, _)| *thread).chain(self.opened.keys().copied()).collect();
        for thread in threads {
            let inputs = inputs(thread);
            let targets = inputs.as_ref().map(|inputs| (inputs.generation, inputs.targets(&inputs.running)));
            self.stops.retain(|(of, generation, target), _| {
                *of != thread
                    || targets
                        .as_ref()
                        .is_some_and(|(current, targets)| current == generation && targets.contains(target))
            });
            if inputs.is_none_or(|inputs| inputs.running.is_empty()) {
                self.opened.remove(&thread);
            }
        }
    }

    /// `Details` or `Hide` on `thread`'s line.
    fn toggle(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        if self.opened.remove(&thread).is_none() {
            self.opened.insert(thread, gpui::ScrollHandle::new());
        }
        cx.notify();
    }

    /// `thread`'s line opens on its tree, or stays open.
    pub(super) fn open_line(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        self.opened.entry(thread).or_default();
        cx.notify();
    }

    /// Whether `thread`'s line is open on its tree.
    fn is_open(&self, thread: ThreadKey) -> bool {
        self.opened.contains_key(&thread)
    }

    /// A card's head pressed: it turns from how it starts, or back.
    pub(super) fn turn(&mut self, thread: ThreadKey, call: String, cx: &mut Context<Self>) {
        let turned = self.turned.entry(thread).or_default();
        if !turned.remove(&call) {
            turned.insert(call);
        }
        cx.notify();
    }

    /// Whether `thread`'s card on `call` is turned from how it starts.
    pub(super) fn is_turned(&self, thread: ThreadKey, call: &str) -> bool {
        self.turned.get(&thread).is_some_and(|turned| turned.contains(call))
    }

    /// Open the card of finished `call`, at `row`, on its output, which is read
    /// first unless this window `holds` it; or shut it.
    pub(super) fn turn_finished(
        &mut self,
        thread: ThreadKey,
        call: String,
        row: BlockId,
        holds: bool,
        cx: &mut Context<Self>,
    ) {
        let key = (thread, call.clone());
        let shows = holds || self.outputs.contains_key(&key);
        self.outputs.remove(&key);
        if !(self.is_turned(thread, &call) && shows) {
            self.turned.entry(thread).or_default().insert(call.clone());
            if !holds {
                self.outputs.insert(key, Output::Reading);
                cx.emit(BackgroundEvent::Read { thread, call, row });
            }
            return cx.notify();
        }
        self.turn(thread, call, cx);
    }

    /// `output` of the finished `call` came, or cannot be had: its card shuts.
    pub(super) fn read(&mut self, thread: ThreadKey, call: String, output: Option<ToolBlock>, cx: &mut Context<Self>) {
        let key = (thread, call);
        if self.outputs.remove(&key).is_none() {
            return;
        }
        match output {
            Some(output) => drop(self.outputs.insert(key, Output::Read(output))),
            None => self.turn(thread, key.1, cx),
        }
        cx.notify();
    }

    /// What was read of `call`'s output, if its card asked for it.
    pub(super) fn output(&self, thread: ThreadKey, call: &str) -> Option<&Output> {
        self.outputs.get(&(thread, call.to_owned()))
    }

    /// Everything of a Thread `keep` refuses goes.
    pub(super) fn retain_threads(&mut self, keep: impl Fn(ThreadKey) -> bool) {
        self.stops.retain(|(thread, _, _), _| keep(*thread));
        self.opened.retain(|thread, _| keep(*thread));
        self.turned.retain(|thread, _| keep(*thread));
        self.outputs.retain(|(thread, _), _| keep(*thread));
    }
}

#[cfg(test)]
impl BackgroundView {
    /// How many stops are remembered.
    pub(super) fn stops_held(&self) -> usize {
        self.stops.len()
    }

    /// How much of `thread`'s background work is held.
    pub(super) fn held_for_test(&self, thread: ThreadKey) -> usize {
        self.stops.keys().filter(|(held, _, _)| *held == thread).count()
            + usize::from(self.is_open(thread))
            + self.turned.get(&thread).map_or(0, HashSet::len)
    }
}

impl CockpitView {
    /// What the background work draws of `thread`, none once it is not
    /// open. `outputs`: with the blocks of its calls, for their output.
    pub(super) fn background_inputs(&self, thread: ThreadKey, outputs: bool, cx: &App) -> Option<BackgroundInputs> {
        let open = self.cockpit.read(cx).thread(thread)?;
        let transcript = open.transcript();
        let running = running_work(&open, self.facts.get(thread));
        let refusals = running
            .iter()
            .filter_map(|work| match &work.stop {
                Some(StopTarget::Command(id)) => transcript
                    .stop_refusal(id)
                    .map(|(count, why)| (id.clone(), (count, why.to_owned()))),
                _ => None,
            })
            .collect();
        let finished = open.activity().main().handed_back();
        let calls = if outputs {
            let running = running.iter().filter_map(|work| work.call.as_deref());
            let calls = running.chain(finished.iter().map(|(_, work)| work.call.as_str()));
            calls.filter_map(|call| Some((call.to_owned(), transcript.tool(call)?.clone()))).collect()
        } else {
            HashMap::new()
        };
        Some(BackgroundInputs {
            thread,
            generation: open.generation(),
            busy: open.busy(),
            stops_tasks: open.supports_control(ferrite_core::ControlKind::StopTask),
            running,
            refusals,
            finished,
            calls,
        })
    }

    /// The background work line's title for Pane `index`, as it draws.
    #[cfg(test)]
    pub(super) fn background_work_title(&self, index: usize, cx: &App) -> Option<String> {
        let inputs = self.background_inputs(self.panes.get(index)?.thread()?, false, cx)?;
        let work = inputs.line_work(self.background.read(cx).is_open(inputs.thread));
        let tasks: Vec<BackgroundTask> = work.iter().map(|work| work.task.clone()).collect();
        pane::present_background_work(&tasks, inputs.waiting(&work)).map(|presented| presented.title)
    }

    /// Why the line says the stop of task `id` of Pane `index` failed.
    #[cfg(test)]
    pub(super) fn background_stop_reason(&self, index: usize, id: &str, cx: &App) -> Option<String> {
        let inputs = self.background_inputs(self.panes.get(index)?.thread()?, false, cx)?;
        match self.background.read(cx).stop_state(&inputs, &StopTarget::Command(id.into()))? {
            StopState::Refused(why) => Some(why),
            _ => None,
        }
    }

    /// The line under Pane `index`'s transcript, if it is a Main's.
    pub(super) fn background_work_tail(&self, index: usize, cx: &App) -> Option<TranscriptTail> {
        let pane = self.panes.get(index).filter(|pane| pane.read(cx).is_main())?;
        let thread = pane.thread()?;
        let background = self.background.read(cx);
        let inputs = self.background_inputs(thread, background.is_open(thread), cx)?;
        background.line(self.background.downgrade(), &inputs)
    }

    /// Lay the line out again when a clock of it or its tree next changes
    /// width (`9s` to `10s`, `59s` to `1m`): the overlay redraws the clock
    /// each second in the box the last layout gave it, so a wider reading
    /// would run into `Details`.
    pub(super) fn wake_for_background_clock(&self, index: usize, cx: &mut Context<Self>) {
        if ferrite_ui::motion::reduced_motion(cx) {
            return;
        }
        let Some(inputs) = self
            .panes
            .get(index)
            .filter(|pane| pane.read(cx).is_main())
            .and_then(|pane| pane.thread())
            .and_then(|thread| self.background_inputs(thread, false, cx))
        else {
            return;
        };
        let open = self.background.read(cx).is_open(inputs.thread);
        let widens = |launched: std::time::Instant| {
            let elapsed = ferrite_core::clock::instant().saturating_duration_since(launched);
            let width = clock_reading(launched).len();
            (elapsed.as_secs() + 1..=elapsed.as_secs() + 61)
                .map(Duration::from_secs)
                .find(|at| ferrite_core::progress::live_seconds(*at).len() != width)
                .map(|at| at.saturating_sub(elapsed))
        };
        let Some(since) = clocks(&inputs.line_work(open), open).filter_map(widens).min() else {
            return;
        };
        let at = cx.background_executor().now() + since;
        ferrite_ui::motion::wake_at(cx.entity_id(), at, cx);
    }

    pub(super) fn on_background_event(
        &mut self,
        _: Entity<BackgroundView>,
        event: &BackgroundEvent,
        cx: &mut Context<Self>,
    ) {
        match event.clone() {
            BackgroundEvent::Open(thread) => self.open_background(thread, cx),
            BackgroundEvent::OpenAgent { thread, call } => self.open_background_agent(thread, &call, cx),
            BackgroundEvent::StopLine(thread) => self.stop_line(thread, cx),
            BackgroundEvent::Stop { thread, generation, target } => {
                self.send_stop(thread, generation, target, cx)
            }
            BackgroundEvent::Read { thread, call, row } => self.read_output(thread, call, row, cx),
        }
    }

    /// Have the output of the finished `call`, at `row` of `thread`'s Main. The
    /// Thread is told where it cannot be read.
    fn read_output(&mut self, thread: ThreadKey, call: String, row: BlockId, cx: &mut Context<Self>) {
        let then = move |view: &mut Self, rows: std::io::Result<Vec<Block>>, cx: &mut Context<Self>| {
            if let Err(why) = &rows {
                view.refuse(thread, "reading that output", &why.to_string(), cx);
            }
            let output = rows.ok().and_then(|rows| {
                let mut bodies = rows.into_iter().map(|row| row.body);
                bodies.find_map(|body| match body {
                    Body::Tool(tool) if tool.call == call => Some(tool),
                    _ => None,
                })
            });
            view.background.update(cx, |background, cx| background.read(thread, call, output, cx));
        };
        self.read_rows(thread, Subject::Main, row..=row, then, cx);
    }

    /// `Stop` on the line: the work it lists that this Session can stop.
    fn stop_line(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        let Some(inputs) = self.background_inputs(thread, false, cx) else {
            return;
        };
        let work = inputs.line_work(self.background.read(cx).is_open(thread));
        for target in inputs.targets(&work) {
            self.send_stop(inputs.thread, inputs.generation, target, cx);
        }
        cx.notify();
    }

    /// Stop `target` of `thread`'s Session `generation`, if that very
    /// Session still runs it: a press that lands as the work is handed back
    /// stops nothing else.
    fn send_stop(&mut self, thread: ThreadKey, generation: u64, target: StopTarget, cx: &mut Context<Self>) {
        let Some(inputs) = self
            .background_inputs(thread, false, cx)
            .filter(|inputs| inputs.generation == generation)
        else {
            return;
        };
        if !inputs.targets(&inputs.running).contains(&target) {
            return;
        }
        let stop = (thread, generation, target.clone());
        let refused = inputs.refusal(&target).map_or(0, |(count, _)| count);
        self.background
            .update(cx, |background, cx| background.sent(stop.clone(), refused, cx));
        match target {
            StopTarget::Command(id) => {
                self.run_session_control(
                    thread,
                    generation,
                    ferrite_core::SessionControl::StopTask { id },
                    cx,
                );
                if let Some(why) = self.session_control_error.of(thread, generation) {
                    let why = why.to_string();
                    self.background
                        .update(cx, |background, cx| background.refused(stop, why, cx));
                }
            }
            StopTarget::Agent(key) => {
                self.stop_subagent(thread, &key, cx);
            }
        }
        cx.notify();
    }

    /// Forget the stops and the open trees of work that has ended.
    pub(super) fn prune_background_work(&mut self, cx: &mut Context<Self>) {
        self.background
            .update(cx, |background, cx| background.prune(|thread| self.background_inputs(thread, false, cx)));
    }

    /// An agent's branch under the line, or its row in the Background
    /// Surface: the agent the call started, its full chat in the Pane.
    fn open_background_agent(&mut self, thread: ThreadKey, call: &str, cx: &mut Context<Self>) {
        if let Some(subject) = self.agent_of_call(thread, call, cx) {
            self.open_subagent(thread, subject, cx);
        }
        cx.notify();
    }
}

/// One piece of the line's work, as the tree under it lists it.
struct BranchFace {
    work: Work,
    waiting: bool,
    /// The call that launched it, where the transcript holds one.
    call: Option<ToolBlock>,
}

/// The branches of `work`, in its order.
fn branches(inputs: &BackgroundInputs, work: &[Work]) -> Vec<BranchFace> {
    work
        .iter()
        .map(|work| BranchFace {
            waiting: !inputs.busy && work.holds,
            call: work.call.as_ref().and_then(|call| inputs.calls.get(call)).cloned(),
            work: work.clone(),
        })
        .collect()
}

impl BranchFace {
    /// What it ran: a command's, where the transcript holds its call.
    fn command(&self) -> Option<&str> {
        let call = self.call.as_ref().filter(|_| self.work.task.kind == WorkKind::Command)?;
        Some(call.summary.trim()).filter(|command| !command.is_empty())
    }

    /// The provider's name for it, unless that is only what it ran.
    fn title(&self) -> &str {
        let label = self.work.task.label.trim();
        if label.is_empty() || self.command() == Some(label) {
            self.work.task.kind.title()
        } else {
            label
        }
    }

    /// Everything of it that is drawn, for the row's key.
    fn drawn(&self) -> impl Hash + '_ {
        let output = self.call.as_ref().and_then(|call| call.output.as_ref());
        (
            self.work.handle(),
            self.title(),
            &self.work.task.activity,
            self.work.task.launched.is_some(),
            self.waiting,
            self.command(),
            output.map(|output| &output.text),
        )
    }

    fn draw(&self, open: impl Fn(String) -> pane::BranchPress) -> pane::Branch {
        use ferrite_ui::theme::*;
        let task = &self.work.task;
        let body = self.command().zip(self.call.as_ref()).map(|(command, call)| {
            div()
                .debug_selector(|| "background-tree-command".into())
                .flex()
                .flex_col()
                .gap(px(S2))
                .p(px(S4))
                .rounded(px(R_CTL))
                .bg(CODE_FILL)
                .child(
                    div()
                        .font_family(FONT_CODE)
                        .font_weight(W_CODE)
                        .text_size(px(T_SM))
                        .text_color(rgb(TEXT))
                        .child(SharedString::from(command.to_owned())),
                )
                .child(output_block(call, false))
                .into_any_element()
        });
        pane::Branch {
            handle: self.work.handle(),
            title: self.title().to_owned().into(),
            activity: task.activity.clone().filter(|doing| !doing.is_empty()).map(Into::into),
            launched: task.launched,
            waiting: self.waiting,
            press: self.work.call.clone().filter(|_| task.kind == WorkKind::Subagent).map(open),
            body,
        }
    }
}

/// When the work whose clocks the line and its tree show launched: the
/// line's for its one piece of work, the tree's for each.
fn clocks(work: &[Work], open: bool) -> impl Iterator<Item = std::time::Instant> + '_ {
    work.iter()
        .filter(move |_| open || work.len() == 1)
        .filter_map(|work| work.task.launched)
}

/// The line's clock as it reads now.
fn clock_reading(launched: std::time::Instant) -> String {
    ferrite_core::progress::live_seconds(
        ferrite_core::clock::instant().saturating_duration_since(launched),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Thread 3 here and Thread 3 on a machine are two Threads: a stop sent
    /// or a card turned in one is not the other's, and forgetting one keeps
    /// the other's.
    #[test]
    fn a_background_stop_keeps_two_machines_threads_apart() {
        let (here, there) = (ThreadKey::fixture(0, 3), ThreadKey::fixture(1, 3));
        let mut view = BackgroundView::new();
        view.turned.entry(here).or_default().insert("call-1".into());
        view.stops.insert(
            (here, 1, StopTarget::Command("task-1".into())),
            StopState::Refused("no".into()),
        );
        assert!(view.is_turned(here, "call-1"));
        assert!(!view.is_turned(there, "call-1"));
        assert_eq!((view.held_for_test(here), view.held_for_test(there)), (2, 0));
        view.retain_threads(|thread| thread != there);
        assert_eq!(view.held_for_test(here), 2, "forgetting the machine's keeps this one's");
    }
}
