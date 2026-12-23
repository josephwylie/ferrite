//! What a Thread hears, as it crosses (`WireInput`).

use super::*;

/// One `ActivityInput` the Server applied, as it crosses the wire.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireInput {
    /// A live input the log keeps, as its line: applied live.
    Record(WireRecord),
    /// A line replayed from the log (a revive, a Subagent's history).
    Replay(WireRecord),
    /// A live input the log never keeps.
    Live(Live),
}

/// A log line, or one from a schema this client does not know: skipped,
/// and the window says it is older than its Server.
#[derive(Debug, Clone, PartialEq)]
pub enum WireRecord {
    Known(Box<LogRecord>),
    Unknown,
}

impl Serialize for WireRecord {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Known(record) => record.serialize(serializer),
            Self::Unknown => serializer.serialize_unit(),
        }
    }
}

impl<'de> Deserialize<'de> for WireRecord {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = serde_json::Value::deserialize(deserializer)?;
        Ok(serde_json::from_value(value)
            .map_or(Self::Unknown, |record| Self::Known(Box::new(record))))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Live {
    /// Something Ferrite itself says in the transcript. `replayed`: read
    /// back from the log (a provider switch's line says it this way).
    Notice {
        text: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        replayed: bool,
    },
    /// The Thread's history was replayed from the log: it reopened.
    Revived,
    Connect {
        generation: u64,
    },
    Disconnect,
    /// The turn that runs in `subject` has its prompt.
    Prompted {
        subject: WireSubject,
    },
    AnswerSubmitted {
        handle: WireHandle,
    },
    Answered {
        handle: WireHandle,
        allowed: bool,
    },
    /// Main's Session asks for the operator.
    DecisionRequested {
        decision: WireDecision,
    },
    /// An attributed Decision: a Subagent's, or the connection's own.
    Decision {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        subject: Option<WireSubject>,
        decision: WireDecision,
        /// It waited before the client came, and the history before this has
        /// what was said of it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        pending: bool,
    },
    DecisionReply {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    DecisionCancelled {
        id: String,
    },
    Commands {
        commands: Vec<WireCommand>,
    },
    PermissionMode {
        mode: String,
    },
    Models {
        models: Vec<crate::ModelInfo>,
    },
    RateLimits {
        limits: crate::RateLimits,
    },
    McpServers {
        servers: Vec<WireMcpServer>,
    },
    McpAuthorization {
        server: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        url: Option<String>,
    },
    ThinkingTokens {
        estimated: u64,
    },
    AccountPlan {
        name: String,
    },
    Handshake {
        version: String,
        tools: Vec<String>,
    },
    HookRan {
        id: String,
        name: String,
        outcome: Option<String>,
    },
    ControlRefused {
        control: WireControl,
        message: String,
    },
    /// Tool clocks a replay restores, in milliseconds by call id.
    RestoreTimings {
        subject: WireSubject,
        timings: BTreeMap<String, u64>,
    },
    /// For how long the turn that runs now has run, and its open calls by
    /// call id, in milliseconds: what the log a watch replayed leaves open.
    Running {
        subject: WireSubject,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        turn: Option<u64>,
        calls: BTreeMap<String, u64>,
    },
    Retain {
        subject: WireSubject,
    },
    Evict {
        subject: WireSubject,
    },
    #[serde(other)]
    Unknown,
}

/// How an `ActivityInput` crosses: an input, the latest-wins tool draft,
/// or nothing (the highlighter's work is each side's own).
#[derive(Debug, Clone, PartialEq)]
pub enum Outgoing {
    Input(WireInput),
    ToolDraft {
        id: String,
        name: String,
        input: serde_json::Value,
    },
    Local,
}

/// Encode one [`SessionEvent`] onto Ferrite's existing [`WireInput`] wire
/// format (reused for remote subagent streaming across linked machines).
pub fn encode_session_event(event: &SessionEvent) -> Option<WireInput> {
    let at = std::time::Instant::now();
    let input = match event {
        SessionEvent::Activity(activity) => ActivityInput::Observe {
            generation: 0,
            event: activity.clone(),
            at,
        },
        other => ActivityInput::Main {
            input: Input::Event(other.clone()),
            at,
        },
    };
    match outgoing(&input, None) {
        Outgoing::Input(wire) => Some(wire),
        Outgoing::Local | Outgoing::ToolDraft { .. } => None,
    }
}

/// Decode a [`WireInput`] produced by [`encode_session_event`] back into a
/// [`SessionEvent`].
pub fn decode_session_event(wire: &WireInput) -> Option<SessionEvent> {
    match incoming(wire, 0, std::time::Instant::now())? {
        ActivityInput::Main {
            input: Input::Event(event),
            ..
        } => Some(event),
        ActivityInput::Observe { event, .. } => Some(SessionEvent::Activity(event)),
        _ => None,
    }
}

/// Encode one applied input. `duration` is the tool clock the Server
/// measured, as the log records it.
pub fn outgoing(input: &ActivityInput, duration: Option<Duration>) -> Outgoing {
    let live = |live| Outgoing::Input(WireInput::Live(live));
    match input {
        ActivityInput::Main { input, .. } => main_outgoing(input, duration),
        ActivityInput::Observe { event, .. } => {
            match LogRecord::of(
                &Input::Event(SessionEvent::Activity(event.clone())),
                duration,
            ) {
                Some(record) => {
                    Outgoing::Input(WireInput::Record(WireRecord::Known(Box::new(record))))
                }
                None => live_activity(event).map_or(Outgoing::Local, live),
            }
        }
        // A replay is of the log: a line of it, or what a line said.
        ActivityInput::Replay(Input::Notice(text)) => live(Live::Notice {
            text: text.clone(),
            replayed: true,
        }),
        ActivityInput::Replay(input) => LogRecord::of(input, None)
            .map_or(Outgoing::Local, |record| {
                Outgoing::Input(WireInput::Replay(WireRecord::Known(Box::new(record))))
            }),
        ActivityInput::ReplayEvent(event) => LogRecord::of(
            &Input::Event(SessionEvent::Activity(event.clone())),
            duration,
        )
        .map_or(Outgoing::Local, |record| {
            Outgoing::Input(WireInput::Replay(WireRecord::Known(Box::new(record))))
        }),
        ActivityInput::Connect { generation, .. } => live(Live::Connect {
            generation: *generation,
        }),
        ActivityInput::Disconnect { .. } => live(Live::Disconnect),
        ActivityInput::Pending { subject, decision } => live(Live::Decision {
            subject: subject.as_ref().map(Into::into),
            decision: decision.into(),
            pending: true,
        }),
        ActivityInput::Prompted(subject) => live(Live::Prompted {
            subject: subject.into(),
        }),
        ActivityInput::AnswerSubmitted { handle } => live(Live::AnswerSubmitted {
            handle: handle.into(),
        }),
        ActivityInput::Answered {
            handle, allowed, ..
        } => live(Live::Answered {
            handle: handle.into(),
            allowed: *allowed,
        }),
        ActivityInput::RestoreTimings { subject, timings } => live(Live::RestoreTimings {
            subject: subject.into(),
            timings: millis(timings),
        }),
        ActivityInput::Running { subject, turn, calls, .. } => live(Live::Running {
            subject: subject.into(),
            turn: turn.map(|turn| turn.as_millis() as u64),
            calls: millis(calls),
        }),
        ActivityInput::Retain(subject) => live(Live::Retain {
            subject: subject.into(),
        }),
        ActivityInput::Evict(subject) => live(Live::Evict {
            subject: subject.into(),
        }),
        ActivityInput::DrainHighlights => Outgoing::Local,
    }
}

fn millis(calls: &HashMap<String, Duration>) -> BTreeMap<String, u64> {
    calls.iter().map(|(id, time)| (id.clone(), time.as_millis() as u64)).collect()
}

fn durations(calls: &BTreeMap<String, u64>) -> HashMap<String, Duration> {
    calls.iter().map(|(id, ms)| (id.clone(), Duration::from_millis(*ms))).collect()
}

fn main_outgoing(input: &Input, duration: Option<Duration>) -> Outgoing {
    // The log keeps these in words an older Ferrite reads; live they have
    // their own.
    let live = match input {
        Input::Notice(text) => Some(Live::Notice {
            text: text.clone(),
            replayed: false,
        }),
        Input::Revived => Some(Live::Revived),
        _ => None,
    };
    if let Some(live) = live {
        return Outgoing::Input(WireInput::Live(live));
    }
    if let Some(record) = LogRecord::of(input, duration) {
        return Outgoing::Input(WireInput::Record(WireRecord::Known(Box::new(record))));
    }
    let live = match input {
        Input::Joined { .. } => return Outgoing::Local,
        Input::Event(SessionEvent::ToolDraft { id, name, input }) => {
            return Outgoing::ToolDraft {
                id: id.clone(),
                name: name.clone(),
                input: input.clone(),
            }
        }
        Input::Event(SessionEvent::DecisionRequested { decision }) => Live::DecisionRequested {
            decision: decision.into(),
        },
        Input::Event(SessionEvent::Commands { commands }) => Live::Commands {
            commands: commands.iter().map(Into::into).collect(),
        },
        Input::Event(SessionEvent::PermissionMode { mode }) => {
            Live::PermissionMode { mode: mode.clone() }
        }
        Input::Event(SessionEvent::Models { models }) => Live::Models {
            models: models.clone(),
        },
        Input::Event(SessionEvent::RateLimits(limits)) => Live::RateLimits {
            limits: limits.clone(),
        },
        Input::Event(SessionEvent::McpServers { servers }) => Live::McpServers {
            servers: servers.iter().map(Into::into).collect(),
        },
        Input::Event(SessionEvent::McpAuthorization { server, url }) => Live::McpAuthorization {
            server: server.clone(),
            url: url.clone(),
        },
        Input::Event(SessionEvent::ThinkingTokens { estimated }) => Live::ThinkingTokens {
            estimated: *estimated,
        },
        // A window's transcript reads the plan alone: who the account is
        // reaches it with the account (`ProviderState::accounts`).
        Input::Event(SessionEvent::AccountLabel(label)) => match &label.plan {
            Some(plan) => Live::AccountPlan { name: plan.clone() },
            None => return Outgoing::Local,
        },
        Input::Event(SessionEvent::Handshake { version, tools }) => Live::Handshake {
            version: version.clone(),
            tools: tools.clone(),
        },
        Input::Event(SessionEvent::HookRan { id, name, outcome }) => Live::HookRan {
            id: id.clone(),
            name: name.clone(),
            outcome: outcome.clone(),
        },
        Input::Event(SessionEvent::ControlRefused { control, message }) => Live::ControlRefused {
            control: control.into(),
            message: message.clone(),
        },
        // Queue acknowledgements and scheduled work are the Thread's state,
        // not its Activity's; the highlighter is each side's own.
        Input::Event(SessionEvent::Queue(_) | SessionEvent::ScheduledWork { .. })
        | Input::Highlighted { .. } => return Outgoing::Local,
        // Named, not caught: an event added to `SessionEvent` must be
        // placed here, kept by the log, live or local, before it builds.
        Input::Event(
            SessionEvent::Activity(_)
            | SessionEvent::Init { .. }
            | SessionEvent::ModelChanged { .. }
            | SessionEvent::ConversationReset { .. }
            | SessionEvent::TextDelta { .. }
            | SessionEvent::ThinkingDelta { .. }
            | SessionEvent::ToolStarted { .. }
            | SessionEvent::ToolCompleted { .. }
            | SessionEvent::ToolSummary { .. }
            | SessionEvent::ToolDenied { .. }
            | SessionEvent::ReasoningSummaryPart { .. }
            | SessionEvent::ReasoningSummaryDelta { .. }
            | SessionEvent::Progress { .. }
            | SessionEvent::ToolOutputDelta { .. }
            | SessionEvent::FileChanges { .. }
            | SessionEvent::TurnDiff { .. }
            | SessionEvent::ContentBoundary { .. }
            | SessionEvent::TurnEnded { .. }
            | SessionEvent::RunState { .. }
            | SessionEvent::TokenUsage { .. }
            | SessionEvent::ContextUsage { .. }
            | SessionEvent::UsageDetails { .. }
            | SessionEvent::ContextDetails { .. }
            | SessionEvent::Closed { .. },
        )
        | Input::Notice(_)
        | Input::Answered { .. }
        | Input::Retired
        | Input::Revived
        | Input::Prompt(_)
        | Input::Wake(_)
        | Input::PromptObservation { .. }
        | Input::ClockObservation { .. }
        | Input::Rewind { .. }
        | Input::CompletionObservation { .. } => unreachable!("the log keeps {input:?}"),
    };
    Outgoing::Input(WireInput::Live(live))
}

fn live_activity(event: &ActivityEvent) -> Option<Live> {
    Some(match event {
        ActivityEvent::Decision { subject, decision } => Live::Decision {
            subject: subject.as_ref().map(Into::into),
            decision: decision.into(),
            pending: false,
        },
        ActivityEvent::DecisionReply { id, error } => Live::DecisionReply {
            id: id.clone(),
            error: error.clone(),
        },
        ActivityEvent::DecisionCancelled { id } => Live::DecisionCancelled { id: id.clone() },
        _ => return None,
    })
}

/// Decode one input for a mirror. `generation` is the Session the input
/// belongs to; `at` is its instant on this side's clock. `None` means the
/// input names something this build does not know, and is skipped.
pub fn incoming(
    input: &WireInput,
    generation: u64,
    at: std::time::Instant,
) -> Option<ActivityInput> {
    Some(match input {
        WireInput::Record(WireRecord::Known(record)) => match record.input()? {
            Input::Event(SessionEvent::Activity(event)) => ActivityInput::Observe {
                generation,
                event,
                at,
            },
            input => ActivityInput::Main { input, at },
        },
        WireInput::Replay(WireRecord::Known(record)) => match record.input()? {
            Input::Event(SessionEvent::Activity(event)) => ActivityInput::ReplayEvent(event),
            input => ActivityInput::Replay(input),
        },
        WireInput::Record(WireRecord::Unknown) | WireInput::Replay(WireRecord::Unknown) => {
            return None
        }
        WireInput::Live(live) => {
            let main = |event| ActivityInput::Main {
                input: Input::Event(event),
                at,
            };
            let observe = |event| ActivityInput::Observe {
                generation,
                event,
                at,
            };
            match live {
                Live::Notice {
                    text,
                    replayed: true,
                } => ActivityInput::Replay(Input::Notice(text.clone())),
                Live::Notice { text, .. } => ActivityInput::Main {
                    input: Input::Notice(text.clone()),
                    at,
                },
                Live::Revived => ActivityInput::Main {
                    input: Input::Revived,
                    at,
                },
                Live::Connect { generation } => ActivityInput::Connect {
                    generation: *generation,
                    at,
                },
                Live::Disconnect => ActivityInput::Disconnect { at },
                Live::Prompted { subject } => ActivityInput::Prompted(subject.try_into().ok()?),
                Live::AnswerSubmitted { handle } => ActivityInput::AnswerSubmitted {
                    handle: handle.into(),
                },
                Live::Answered { handle, allowed } => ActivityInput::Answered {
                    handle: handle.into(),
                    allowed: *allowed,
                    at,
                },
                Live::DecisionRequested { decision } => main(SessionEvent::DecisionRequested {
                    decision: decision.try_into().ok()?,
                }),
                Live::Decision {
                    subject,
                    decision,
                    pending,
                } => {
                    let subject = match subject {
                        Some(subject) => Some(subject.try_into().ok()?),
                        None => None,
                    };
                    let decision = decision.try_into().ok()?;
                    match pending {
                        true => ActivityInput::Pending { subject, decision },
                        false => observe(ActivityEvent::Decision { subject, decision }),
                    }
                }
                Live::DecisionReply { id, error } => observe(ActivityEvent::DecisionReply {
                    id: id.clone(),
                    error: error.clone(),
                }),
                Live::DecisionCancelled { id } => {
                    observe(ActivityEvent::DecisionCancelled { id: id.clone() })
                }
                Live::Commands { commands } => main(SessionEvent::Commands {
                    commands: commands.iter().map(Into::into).collect(),
                }),
                Live::PermissionMode { mode } => {
                    main(SessionEvent::PermissionMode { mode: mode.clone() })
                }
                Live::Models { models } => main(SessionEvent::Models {
                    models: models.clone(),
                }),
                Live::RateLimits { limits } => main(SessionEvent::RateLimits(limits.clone())),
                Live::McpServers { servers } => main(SessionEvent::McpServers {
                    servers: servers.iter().map(Into::into).collect(),
                }),
                Live::McpAuthorization { server, url } => main(SessionEvent::McpAuthorization {
                    server: server.clone(),
                    url: url.clone(),
                }),
                Live::ThinkingTokens { estimated } => main(SessionEvent::ThinkingTokens {
                    estimated: *estimated,
                }),
                Live::AccountPlan { name } => {
                    main(SessionEvent::AccountLabel(crate::account::AccountLabel {
                        name: None,
                        plan: Some(name.clone()),
                    }))
                }
                Live::Handshake { version, tools } => main(SessionEvent::Handshake {
                    version: version.clone(),
                    tools: tools.clone(),
                }),
                Live::HookRan { id, name, outcome } => main(SessionEvent::HookRan {
                    id: id.clone(),
                    name: name.clone(),
                    outcome: outcome.clone(),
                }),
                Live::ControlRefused { control, message } => main(SessionEvent::ControlRefused {
                    control: control.try_into().ok()?,
                    message: message.clone(),
                }),
                Live::RestoreTimings { subject, timings } => ActivityInput::RestoreTimings {
                    subject: subject.try_into().ok()?,
                    timings: durations(timings),
                },
                Live::Running { subject, turn, calls } => ActivityInput::Running {
                    subject: subject.try_into().ok()?,
                    turn: turn.map(Duration::from_millis),
                    calls: durations(calls),
                    at,
                },
                Live::Retain { subject } => ActivityInput::Retain(subject.try_into().ok()?),
                Live::Evict { subject } => ActivityInput::Evict(subject.try_into().ok()?),
                Live::Unknown => return None,
            }
        }
    })
}
