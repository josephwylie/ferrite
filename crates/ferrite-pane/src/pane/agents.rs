//! Subagents in the transcript that started them: one step row per call,
//! each the way into that agent's own transcript, under one group row when
//! two or more started together (the prototype's `.arow2` and its group). A Delegate's start (`delegate_task`,
//! ADR 0047) is one of these rows too, as T3 draws a task in a linked
//! environment, saying the machine it runs `on`.
//!
//! A call's row says how its agent stands, not how its call does: a
//! background agent's call returns at once (`Async agent launched`) while
//! the agent works on. So the cockpit hands the transcript each agent's
//! standing ([`AgentFaces`]), and the calls take it on before they are
//! grouped and drawn ([`AgentFaces::apply`]): the group's tense, its failure
//! count and the shut group's live rows then read as any group's do.
use super::*;
use super::block::RowCx;
use super::tools::{Disclosure, DISCLOSURE_ROW};
use std::collections::BTreeMap;

/// How a subagent stands, for its call's row (T3's subagent statuses).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentRun {
    /// Starting or working.
    Running,
    /// Held on the operator: a question or an approval.
    Waiting,
    Done,
    Failed,
    /// Stopped before it finished.
    Stopped,
}

/// One subagent as its call's row shows it: how it stands, what it is
/// doing (its latest progress summary, Claude's `task_progress.summary`),
/// what it answered once its turn ended, and how long it has run. A
/// Delegate's also names the machine it runs `on` (T3's `on {environment}`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentFace {
    pub run: AgentRun,
    pub summary: Option<String>,
    pub result: Option<String>,
    pub clock: Option<AgentClock>,
    pub on: Option<Elsewhere>,
}

impl AgentFace {
    /// Whether its row opens it: a subagent always, a Delegate while this
    /// window reaches its machine (T3's row has no opener without one).
    pub fn opens(&self) -> bool {
        self.on.as_ref().is_none_or(|on| on.reached)
    }
}

/// The machine a Delegate runs on, by the name it was sent to, and whether
/// this window reaches it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Elsewhere {
    pub machine: String,
    pub reached: bool,
}

/// How long a subagent has run: since its turn began while it runs (read
/// as the row draws), else between the wall times it started and ended,
/// else (an older log, a launch that failed) only how long it took.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentClock {
    Since(std::time::Instant),
    Ran {
        from: std::time::SystemTime,
        to: std::time::SystemTime,
    },
    Took(std::time::Duration),
}

impl AgentClock {
    pub fn elapsed(self) -> std::time::Duration {
        match self {
            Self::Since(at) => ferrite_core::clock::instant().saturating_duration_since(at),
            Self::Ran { from, to } => to.duration_since(from).unwrap_or_default(),
            Self::Took(took) => took,
        }
    }

    /// How the clock reads: while it runs, counting on its own (the pulse
    /// clock wakes it each second, `working::counting_clock`), not only
    /// when something else redraws the transcript.
    fn face(self) -> AnyElement {
        match self {
            Self::Since(at) => {
                super::working::counting_clock(at, "agent-elapsed-live", agent_elapsed)
            }
            settled => SharedString::from(agent_elapsed(settled.elapsed())).into_any_element(),
        }
    }

    /// The steps' clock, T3's `subagentGroupTiming`: from its agents' earliest
    /// start, counting while any runs, else to their latest end. An agent
    /// known only by how long it took has no place on that line, so the steps'
    /// reads at least its time.
    pub(crate) fn across(clocks: impl Iterator<Item = Self>) -> Option<Self> {
        let clocks: Vec<Self> = clocks.collect();
        if clocks.iter().any(|clock| matches!(clock, Self::Since(_))) {
            return clocks
                .iter()
                .filter_map(|clock| match *clock {
                    Self::Since(at) => Some(at),
                    Self::Ran { from, .. } => Some(ferrite_core::clock::instant_at(from)),
                    Self::Took(_) => None,
                })
                .min()
                .map(Self::Since);
        }
        let ran = clocks
            .iter()
            .filter_map(|clock| match *clock {
                Self::Ran { from, to } => Some((from, to)),
                _ => None,
            })
            .reduce(|(from, to), (next_from, next_to)| (from.min(next_from), to.max(next_to)))
            .map(|(from, to)| Self::Ran { from, to });
        clocks
            .into_iter()
            .filter(|clock| matches!(clock, Self::Took(_)))
            .chain(ran)
            .max_by_key(|clock| clock.elapsed())
    }
}

/// The subagents a transcript's calls started, by call id. Only a call
/// with a face opens its agent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgentFaces(BTreeMap<String, AgentFace>);

impl AgentFaces {
    pub fn insert(&mut self, call: String, face: AgentFace) {
        self.0.insert(call, face);
    }

    pub fn get(&self, call: &str) -> Option<&AgentFace> {
        self.0.get(call)
    }

    /// Whether `tool` draws as an agent's row ([`is_agent`]).
    pub(crate) fn draws(&self, tool: &ToolBlock) -> bool {
        is_agent(tool, |call| self.0.contains_key(call))
    }

    /// The `delegate_task` calls a Delegate answers for.
    pub(crate) fn delegate_calls(&self) -> std::collections::BTreeSet<String> {
        self.0
            .iter()
            .filter(|(_, face)| face.on.is_some())
            .map(|(call, _)| call.clone())
            .collect()
    }

    /// The agent calls in `blocks` take on their agents' standing, so a
    /// group's tense and counts read them: running while the agent runs or
    /// waits; failed or stopped as it ended; settled once it is done.
    pub fn apply(&self, blocks: &mut [Block]) {
        if self.0.is_empty() {
            return;
        }
        for block in blocks {
            let Body::Tool(tool) = &mut block.body else {
                continue;
            };
            let Some(face) = self.0.get(&tool.call) else {
                continue;
            };
            match face.run {
                AgentRun::Running | AgentRun::Waiting => {
                    tool.state = ToolState::Running;
                    tool.result_line = face.summary.clone();
                }
                AgentRun::Failed if !matches!(tool.state, ToolState::Failed(_)) => {
                    tool.state = ToolState::Failed(String::new());
                }
                // T3 reads the agent's own status: the error result its
                // stop left on the call is not a failure.
                AgentRun::Stopped => tool.state = ToolState::Stopped,
                AgentRun::Done if tool.state == ToolState::Running => {
                    tool.state = ToolState::Ok;
                }
                AgentRun::Failed | AgentRun::Done => {}
            }
        }
    }
}

/// Whether a call draws as [`render_agent`]: a subagent's, or a
/// `delegate_task` call that `started` a Delegate. One still out or refused
/// keeps its ordinary tool row with its error (T3's
/// `withoutSubagentDelegationRows`).
pub(crate) fn is_agent(tool: &ToolBlock, started: impl Fn(&str) -> bool) -> bool {
    use ferrite_core::transcript::tools::{policy, ToolKind};
    match policy(&tool.name).kind {
        ToolKind::Agent => true,
        ToolKind::Delegate => started(&tool.call),
        _ => false,
    }
}

/// What an agent's row says (T3's `SubagentTimelineLink`), before it is
/// drawn: its task and its detail (progress while it runs, its result once
/// settled, else its status word).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentRow {
    pub standing: Standing,
    pub title: String,
    /// `on pc`: the machine a Delegate runs on.
    pub on: Option<String>,
    pub detail: String,
}

/// The row of the agent `tool` started, as `face` says it stands; with no
/// face (no agent answers for the call), as the call reads.
pub(crate) fn agent_row(tool: &ToolBlock, face: Option<&AgentFace>) -> AgentRow {
    let standing = face.map_or_else(|| Standing::of(tool), |face| Standing::from(face.run));
    let (progress, result) = match face {
        Some(face) => (face.summary.as_deref(), face.result.as_deref()),
        None if standing.settled() => (None, tool.result_line.as_deref()),
        None => (tool.result_line.as_deref(), None),
    };
    let progress = progress.and_then(flat);
    let result = result.and_then(flat);
    let detail = if standing.settled() {
        result.or(progress)
    } else {
        progress.or(result)
    };
    AgentRow {
        standing,
        title: text::agent_title(tool),
        on: face.and_then(|face| face.on.as_ref()).map(|on| format!("on {}", on.machine)),
        detail: detail.unwrap_or_else(|| standing.word().to_owned()),
    }
}

/// A progress or result as one line (T3's `subagentCardDetail`): links to
/// their words, no backticks or list marks, whitespace collapsed.
fn flat(text: &str) -> Option<String> {
    let lines: Vec<&str> = text
        .lines()
        .map(|line| {
            let line = line.trim_start();
            line.strip_prefix("- ")
                .or_else(|| line.strip_prefix("* "))
                .unwrap_or(line)
        })
        .collect();
    let joined = unlink(&lines.join(" ")).replace('`', "");
    let words: Vec<&str> = joined.split_whitespace().collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// `[words](target)` and `![words](target)` as their words.
fn unlink(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let link = rest[open + 1..]
            .split_once("](")
            .filter(|(words, _)| !words.contains('['))
            .and_then(|(words, after)| after.find(')').map(|close| (words, &after[close + 1..])));
        let Some((words, after)) = link else {
            out.push_str(&rest[..=open]);
            rest = &rest[open + 1..];
            continue;
        };
        out.push_str(rest[..open].strip_suffix('!').unwrap_or(&rest[..open]));
        out.push_str(words);
        rest = after;
    }
    out.push_str(rest);
    out
}

/// An agent call's row, alone or in its group: a step row (the prototype's
/// `.arow2`): an `ICON`-wide mark (the working mark while it works or
/// waits, a check in `TEXT_3` once done, an x in `DANGER` failed or
/// `TEXT_3` stopped), its task in `TEXT` while it works and `TEXT_2` after,
/// at most `AGENT_TITLE_MAX` of the row (and a Delegate's `on pc` beside
/// it), what it does in `T_SM` `TEXT_3` (its progress while it runs, else
/// its result or standing), how long it has run, and a `›` ([`agent_row`]
/// says which words). It says nothing of which provider runs it. `open`,
/// laid over the whole row, opens the agent's own transcript. `targeted`:
/// the keyboard's walk has landed on the row (its focus, whose keys open
/// the agent and stop it); it wears `SEL`, as a targeted disclosure does.
pub(crate) fn render_agent(
    block: BlockId,
    tool: &ToolBlock,
    row_cx: &RowCx,
    face: AgentRowCx,
) -> AnyElement {
    let AgentRowCx { face, open, targeted } = face;
    let selection = row_cx.selection;
    let AgentRow {
        standing,
        title,
        on,
        detail,
    } = agent_row(tool, face);
    let title = div()
        .debug_selector(|| "agent-call".into())
        .flex_shrink_0()
        .max_w(gpui::relative(theme::AGENT_TITLE_MAX))
        .truncate()
        .text_color(rgb(if standing == Standing::Running { TEXT } else { TEXT_2 }))
        .group_hover(work_row::WORK_ROW, |style| style.text_color(rgb(TEXT)))
        .child(selection.line(block, title, Vec::new()));
    let words = div()
        .flex()
        .items_center()
        .gap(px(theme::S4))
        .min_w_0()
        .w_full()
        .child(title)
        .children(on.map(|on| {
            div()
                .debug_selector(|| "agent-on".into())
                .flex_shrink_0()
                .text_size(px(theme::T_SM))
                .text_color(rgb(TEXT_3))
                .child(on)
        }))
        .child(
            div()
                .debug_selector(|| "agent-detail".into())
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(theme::T_SM))
                .text_color(rgb(TEXT_3))
                .child(selection.line(block, detail, Vec::new())),
        );
    let row = work_row::work_row(work_row::WorkRow {
        key: SharedString::from(format!("agent-row-{}", tool.call)),
        icon: ferrite_core::transcript::tools::ToolIcon::Bot,
        mark: Some(standing_mark(standing)),
        failed: false,
        error: false,
        label: words.into_any_element(),
        tail: face
            .and_then(|face| face.clock)
            .map(|clock| elapsed("agent-elapsed", clock).into_any_element()),
        at: None,
        open: open.is_some().then_some(false),
        press: open,
    });
    match targeted {
        Some(focus) => row
            .bg(theme::SEL)
            .child(
                div()
                    .debug_selector(|| "tool-disclosure-keyboard-target".into())
                    .absolute()
                    .inset_0(),
            )
            .track_focus(focus)
            .key_context("ToolDisclosure")
            .into_any_element(),
        None => row.into_any_element(),
    }
}

/// An agent's mark in its row's `ICON`-wide slot.
fn standing_mark(standing: Standing) -> AnyElement {
    let mark = match standing {
        Standing::Running | Standing::Waiting => div()
            .debug_selector(|| "agent-running".into())
            .child(ferrite_ui::components::working_mark(theme::LIVE_MARK, TEXT))
            .into_any_element(),
        Standing::Done => icons::icon(icons::CHECK_CIRCLE, theme::ICON_SM, TEXT_3).into_any_element(),
        Standing::Failed => icons::icon(icons::CLOSE, theme::ICON_SM, theme::DANGER).into_any_element(),
        Standing::Stopped => icons::icon(icons::CLOSE, theme::ICON_SM, TEXT_3).into_any_element(),
    };
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .w(px(theme::ICON))
        .child(mark)
        .into_any_element()
}

/// What an agent row draws besides its call: how its agent stands (none
/// when no agent answers for the call), its opener and the keyboard's
/// target.
pub(crate) struct AgentRowCx<'a> {
    pub face: Option<&'a AgentFace>,
    pub open: Option<AnyElement>,
    pub targeted: Option<&'a gpui::FocusHandle>,
}

/// Two or more agents started together: a step row (the bot, `3
/// subagents`, how they stand in `T_SM` `TEXT_3`, how long they have run,
/// a chevron that turns when it opens), and open, their rows in a step
/// list (`tools::step_list`) that snaps open.
pub(crate) fn render_agent_steps(
    members: &[Block],
    row_cx: &RowCx,
    steps: AgentStepsCx,
) -> AnyElement {
    let AgentStepsCx {
        disclosure,
        open,
        clock,
        rows,
    } = steps;
    let Some(leader) = members.first() else {
        return div().into_any_element();
    };
    let tools: Vec<&ToolBlock> = text::group_tools(members).collect();
    let (overlay, targeted, focus) = match disclosure {
        Some(Disclosure {
            overlay,
            targeted,
            focus,
            ..
        }) => (overlay, targeted, focus),
        None => (None, false, None),
    };
    let key = tools
        .first()
        .map_or_else(|| format!("{:?}", leader.id), |tool| tool.call.clone());
    let words = div()
        .flex()
        .items_center()
        .gap(px(theme::S4))
        .min_w_0()
        .w_full()
        .child(
            div()
                .debug_selector(|| "agent-step-title".into())
                .flex_shrink_0()
                .child(row_cx.selection.line(leader.id, text::agent_steps_title(&tools), Vec::new())),
        )
        .child(
            div()
                .debug_selector(|| "agent-step-status".into())
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(theme::T_SM))
                .text_color(rgb(TEXT_3))
                .child(row_cx.selection.line(leader.id, text::agent_steps_status(&tools), Vec::new())),
        );
    let mut trigger = work_row::work_row(work_row::WorkRow {
        key: SharedString::from(format!("agent-step-{key}")),
        icon: ferrite_core::transcript::tools::ToolIcon::Bot,
        mark: None,
        failed: false,
        error: false,
        label: words.into_any_element(),
        tail: clock.map(|clock| elapsed("agent-step-elapsed", clock).into_any_element()),
        at: None,
        open: Some(open),
        press: overlay,
    })
    .group(DISCLOSURE_ROW);
    if targeted {
        trigger = trigger.bg(theme::SEL).child(
            div()
                .debug_selector(|| "tool-disclosure-keyboard-target".into())
                .absolute()
                .inset_0(),
        );
        if let Some(focus) = &focus {
            trigger = trigger.track_focus(focus).key_context("ToolDisclosure");
        }
    }
    let panel = open.then(|| {
        super::tools::step_list()
            .debug_selector(|| "agent-step-panel".into())
            .flex()
            .flex_col()
            .children(rows)
    });
    div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .child(trigger)
        .children(panel)
        .into_any_element()
}

/// What a subagent group draws besides its calls: its disclosure, whether
/// it is open, how long its agents have run, and their rows (open).
pub(crate) struct AgentStepsCx {
    pub disclosure: Option<Disclosure>,
    pub open: bool,
    pub clock: Option<AgentClock>,
    pub rows: Vec<AnyElement>,
}

/// An agent's standing as its row and the steps' row count it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Standing {
    Running,
    Waiting,
    Done,
    Failed,
    Stopped,
}

impl From<AgentRun> for Standing {
    fn from(run: AgentRun) -> Self {
        match run {
            AgentRun::Running => Self::Running,
            AgentRun::Waiting => Self::Waiting,
            AgentRun::Done => Self::Done,
            AgentRun::Failed => Self::Failed,
            AgentRun::Stopped => Self::Stopped,
        }
    }
}

impl Standing {
    /// Ended: its result, not its progress, is what it says.
    fn settled(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Stopped)
    }

    pub(crate) fn of(tool: &ToolBlock) -> Self {
        match tool.state {
            ToolState::Running => Self::Running,
            ToolState::Failed(_) => Self::Failed,
            ToolState::Stopped | ToolState::Unavailable => Self::Stopped,
            ToolState::Ok => Self::Done,
        }
    }

    /// Its word on the row (T3's status labels).
    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Waiting => "Waiting",
            Self::Done => "Completed",
            Self::Failed => "Failed",
            Self::Stopped => "Stopped",
        }
    }
}

/// How long it has run, in its row's tail in `TEXT_3`.
fn elapsed(selector: &'static str, clock: AgentClock) -> Div {
    div()
        .debug_selector(move || selector.into())
        .text_color(rgb(TEXT_3))
        .child(clock.face())
}

/// How long an agent has run, as T3's `AgentElapsed` reads: `45s`, `2m 05s`,
/// `1h 03m`.
pub(crate) fn agent_elapsed(elapsed: std::time::Duration) -> String {
    let seconds = elapsed.as_secs();
    match seconds {
        s if s < 60 => format!("{s}s"),
        s if s < 3_600 => format!("{}m {:02}s", s / 60, s % 60),
        s => format!("{}h {:02}m", s / 3_600, s % 3_600 / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ferrite_core::transcript::{Input, Transcript};
    use ferrite_core::SessionEvent;

    fn agents(calls: &[(&str, &str)]) -> Vec<Block> {
        let mut transcript = Transcript::default();
        for (id, name) in calls {
            transcript.apply(Input::Event(SessionEvent::ToolStarted {
                id: (*id).into(),
                name: (*name).into(),
                input: serde_json::json!({ "description": "Count files" }),
            }));
        }
        transcript.blocks().to_vec()
    }

    fn tool(block: &Block) -> &ToolBlock {
        match &block.body {
            Body::Tool(tool) => tool,
            _ => panic!("a call"),
        }
    }

    /// A background agent's call settles at once; its row runs on with the
    /// agent, saying what it does, and fails when the agent does.
    #[test]
    fn a_call_takes_on_its_agents_standing() {
        let mut blocks = agents(&[
            ("a", "Agent"),
            ("b", "Agent"),
            ("c", "Agent"),
            ("r", "Read"),
        ]);
        for block in &mut blocks {
            if let Body::Tool(tool) = &mut block.body {
                tool.state = ToolState::Ok;
            }
        }
        let mut faces = AgentFaces::default();
        faces.insert(
            "a".into(),
            face(AgentRun::Running, Some("Reading nav.rs"), None),
        );
        faces.insert(
            "b".into(),
            face(AgentRun::Failed, None, None),
        );
        faces.insert(
            "c".into(),
            face(AgentRun::Done, None, None),
        );
        faces.apply(&mut blocks);
        assert_eq!(tool(&blocks[0]).state, ToolState::Running);
        assert_eq!(
            tool(&blocks[0]).result_line.as_deref(),
            Some("Reading nav.rs")
        );
        assert!(matches!(tool(&blocks[1]).state, ToolState::Failed(_)));
        assert_eq!(tool(&blocks[2]).state, ToolState::Ok);
        assert_eq!(tool(&blocks[3]).state, ToolState::Ok);
    }

    /// T3 reads the agent's status: a stop's error result is no failure.
    #[test]
    fn a_stopped_agent_reads_stopped_though_its_call_ended_in_an_error() {
        let mut blocks = agents(&[("a", "Agent")]);
        if let Body::Tool(tool) = &mut blocks[0].body {
            tool.state = ToolState::Failed("Stop me".into());
        }
        let mut faces = AgentFaces::default();
        faces.insert("a".into(), face(AgentRun::Stopped, None, None));
        faces.apply(&mut blocks);
        assert_eq!(tool(&blocks[0]).state, ToolState::Stopped);
    }

    /// The steps' clock is T3's `subagentGroupTiming`: earliest start to latest
    /// end, not its longest agent, and it counts while any agent runs.
    #[test]
    fn the_steps_clock_runs_from_the_earliest_start_to_the_latest_end() {
        use std::time::{Duration, SystemTime};
        let at = |s: u64| SystemTime::UNIX_EPOCH + Duration::from_secs(1_000 + s);
        let ran = |from, to| AgentClock::Ran { from: at(from), to: at(to) };
        let steps = |clocks: &[AgentClock]| AgentClock::across(clocks.iter().copied());

        assert_eq!(steps(&[]), None);
        assert_eq!(
            steps(&[ran(0, 10), ran(5, 20)]).map(AgentClock::elapsed),
            Some(Duration::from_secs(20)),
            "overlapping agents: neither one's own 10s or 15s"
        );
        assert_eq!(
            steps(&[ran(0, 84), AgentClock::Took(Duration::ZERO)]).map(AgentClock::elapsed),
            Some(Duration::from_secs(84)),
            "a launch that failed at once does not stand for the steps"
        );
        assert_eq!(
            steps(&[AgentClock::Took(Duration::from_secs(9)), ran(0, 4)]).map(AgentClock::elapsed),
            Some(Duration::from_secs(9)),
            "an agent known only by its length still counts"
        );
        let started = ferrite_core::clock::instant();
        assert!(
            matches!(
                steps(&[AgentClock::Since(started), AgentClock::Took(Duration::ZERO)]),
                Some(AgentClock::Since(at)) if at == started
            ),
            "it counts while any agent runs"
        );
    }

    /// The steps' row counts its agents by how they stand.
    #[test]
    fn an_agent_row_and_its_steps_count_their_agents() {
        let blocks = agents(&[("a", "Agent"), ("b", "Agent"), ("c", "Agent")]);
        let mut running = tool(&blocks[0]).clone();
        running.result_line = Some("Reading nav.rs".into());
        assert_eq!(text::agent_title(&running), "Count files");
        let mut done = running.clone();
        done.state = ToolState::Ok;
        let mut failed = running.clone();
        failed.state = ToolState::Failed(String::new());
        let tools = [&running, &done, &done];
        assert_eq!(text::agent_steps_title(&tools), "3 subagents");
        assert_eq!(text::agent_steps_status(&tools), "1 working \u{b7} 2 done");
        let tools = [&done, &failed];
        assert_eq!(text::agent_steps_status(&tools), "1 done \u{b7} 1 failed");
        let elapsed = |s| agent_elapsed(std::time::Duration::from_secs(s));
        assert_eq!(
            [elapsed(45), elapsed(125), elapsed(3_780)],
            ["45s", "2m 05s", "1h 03m"]
        );
    }

    fn face(run: AgentRun, summary: Option<&str>, result: Option<&str>) -> AgentFace {
        AgentFace {
            run,
            summary: summary.map(Into::into),
            result: result.map(Into::into),
            clock: None,
            on: None,
        }
    }

    /// A subagent's row in each state reads as T3's `SubagentTimelineLink`:
    /// its task over its progress while it runs (its result once settled),
    /// else its status word.
    #[test]
    fn an_agent_row_reads_as_t3s_in_every_state() {
        let blocks = agents(&[("a", "Agent")]);
        let call = tool(&blocks[0]);
        let row = |run, summary, result| agent_row(call, Some(&face(run, summary, result)));
        let read = |row: AgentRow| (row.standing, row.detail);
        use Standing::*;
        assert_eq!(row(AgentRun::Running, None, None).title, "Count files");
        assert_eq!(
            read(row(AgentRun::Running, Some("Reading nav.rs"), None)),
            (Running, "Reading nav.rs".into())
        );
        assert_eq!(read(row(AgentRun::Running, None, None)), (Running, "Running".into()));
        assert_eq!(
            read(row(AgentRun::Waiting, Some("Asks to run cargo"), None)),
            (Waiting, "Asks to run cargo".into())
        );
        assert_eq!(read(row(AgentRun::Waiting, None, None)), (Waiting, "Waiting".into()));
        assert_eq!(
            read(row(AgentRun::Done, Some("Reading"), Some("Found `3` in [the docs](https://x.y/z)\n- a.rs\n- b.rs"))),
            (Done, "Found 3 in the docs a.rs b.rs".into()),
            "settled, its result, flat"
        );
        assert_eq!(read(row(AgentRun::Done, None, None)), (Done, "Completed".into()));
        assert_eq!(
            read(row(AgentRun::Failed, None, Some("No such file"))),
            (Failed, "No such file".into())
        );
        assert_eq!(read(row(AgentRun::Failed, None, None)), (Failed, "Failed".into()));
        assert_eq!(
            read(row(AgentRun::Stopped, Some("Reading nav.rs"), None)),
            (Stopped, "Reading nav.rs".into())
        );
        assert_eq!(read(row(AgentRun::Stopped, None, None)), (Stopped, "Stopped".into()));
    }

    /// A Delegate's start is T3's row for a task in a linked environment:
    /// its task title, `on pc` beside it, and how the Delegate stands.
    #[test]
    fn a_delegate_call_reads_as_t3s_remote_task_row() {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Event(SessionEvent::ToolStarted {
            id: "d".into(),
            name: "mcp__ferrite__delegate_task".into(),
            input: serde_json::json!({ "task": "Run the login test", "target": { "machineId": "s-pc" } }),
        }));
        let call = tool(&transcript.blocks()[0]).clone();
        let mut faces = AgentFaces::default();
        assert!(!faces.draws(&call), "an ordinary call until its Delegate answers");
        let face = AgentFace {
            on: Some(Elsewhere {
                machine: "pc".into(),
                reached: false,
            }),
            ..face(AgentRun::Done, None, Some("All green."))
        };
        faces.insert("d".into(), face.clone());
        assert!(faces.draws(&call), "its Delegate's row");
        assert!(!face.opens(), "a machine this window does not reach opens nothing");
        let row = agent_row(&call, Some(&face));
        assert_eq!(
            (row.title.as_str(), row.on.as_deref(), row.detail.as_str()),
            ("Run the login test", Some("on pc"), "All green.")
        );
    }

    /// The steps' row counts its agents by kind, a Delegate under Ferrite's noun.
    #[test]
    fn steps_of_delegates_say_delegates() {
        let mut transcript = Transcript::default();
        for (id, name) in [("a", "mcp__ferrite__delegate_task"), ("b", "delegate_task"), ("c", "Agent")] {
            transcript.apply(Input::Event(SessionEvent::ToolStarted {
                id: id.into(),
                name: name.into(),
                input: serde_json::json!({ "task": "x" }),
            }));
        }
        let calls: Vec<&ToolBlock> = transcript.blocks().iter().map(tool).collect();
        assert_eq!(text::agent_steps_title(&calls[..2]), "2 delegates");
        assert_eq!(text::agent_steps_title(&calls[1..]), "1 subagent and 1 delegate");
    }

    /// A refused call has no Delegate: it stays a tool row, its error kept.
    #[test]
    fn a_refused_delegate_call_is_no_agent_row() {
        let mut transcript = Transcript::default();
        transcript.apply(Input::Event(SessionEvent::ToolStarted {
            id: "d".into(),
            name: "mcp__ferrite__delegate_task".into(),
            input: serde_json::json!({ "task": "Run the login test" }),
        }));
        transcript.apply(Input::Event(SessionEvent::ToolCompleted {
            id: "d".into(),
            output: "target_required: Pass target.projectId".into(),
            is_error: true,
            result: ferrite_core::ToolResult::Opaque,
        }));
        let refused = tool(&transcript.blocks()[0]).clone();
        assert!(!AgentFaces::default().draws(&refused));
        assert!(matches!(&refused.state, ToolState::Failed(why) if why.contains("target_required")));
        assert_eq!(text::call_line(&refused).verb, "Failed to delegate ", "T3's sentence");
    }

    /// A call no agent answers for (a foreground call the activity has not
    /// seen) reads from the call alone: its result line, else its state.
    #[test]
    fn an_agent_row_without_its_agent_reads_its_call() {
        let blocks = agents(&[("a", "Agent")]);
        let mut call = tool(&blocks[0]).clone();
        assert_eq!(agent_row(&call, None).detail, "Running");
        call.state = ToolState::Ok;
        call.result_line = Some("All 12 files read".into());
        let row = agent_row(&call, None);
        assert_eq!(
            (row.standing, row.detail),
            (Standing::Done, "All 12 files read".into())
        );
    }
}
