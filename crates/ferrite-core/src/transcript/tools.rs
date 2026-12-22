//! How each provider tool presents: what kind of work it is, where its row
//! goes among its neighbours, the name it shows, the one line its row
//! shows, and what its result summarizes to. One table ([`policy`]) for
//! every surface: a tool name is never matched anywhere else.

/// What kind of work a call is, for the words its row uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind<'a> {
    Command,
    Read,
    Edit,
    Write,
    Search,
    List,
    Fetch,
    WebSearch,
    /// A subagent: it has a transcript of its own.
    Agent,
    /// A Delegate's start (`delegate_task`, ADR 0047): an ordinary call
    /// until the window holds the Delegate it started.
    Delegate,
    /// A checklist tool. The plan it acknowledges is `Progress.plan`.
    Todo,
    /// A question or plan approval put to the operator.
    Question,
    /// Ferrite's own `show_visual`.
    Visual,
    /// Claude's structured review result (`ReportFindings`, HD70).
    Findings,
    /// An MCP call, by its server (`mcp__github__get_issue` → `github`).
    Mcp(&'a str),
    /// Anything else: shown by its name, state and details.
    Other,
}

/// Where a call's row goes among the rows beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grouping {
    /// Folds into a group with the routine calls beside it.
    RollsUp,
    /// Folds only with the agent calls beside it, into Claude's `Ran 2
    /// agents` card; a lone agent keeps a row of its own. Either way the
    /// routine group before it ends.
    Agents,
    /// Stands alone: the group before it ends, another starts after it.
    StandsAlone,
    /// Only state: something else draws what it did (the checklist), so it
    /// has no row unless it failed ([`super::ToolBlock::draws_row`]).
    StateOnly,
}

/// The glyph a work row draws in its gutter (T3 Code's Lucide set,
/// `TimelineToolActivityIcon`): one per kind of work, and the ones a row
/// that is no call wears (a thought, an error, an update).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolIcon {
    Terminal,
    SquarePen,
    Eye,
    /// A code search.
    Search,
    /// A web search or a fetch.
    Globe,
    Brain,
    /// A tool the provider names at run time (MCP), or a mixed group.
    Hammer,
    Wrench,
    Bot,
    /// A background task's tool.
    Zap,
    MessageCircle,
    ListTodo,
    PullRequest,
    /// Ferrite's own tools: the app's mark.
    App,
    Browser,
    Alert,
    Check,
}

/// How one tool presents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolPolicy<'a> {
    pub kind: ToolKind<'a>,
    pub grouping: Grouping,
    pub icon: ToolIcon,
    /// The name its row shows, the way Claude Code prints it: a file edit
    /// is `Update` (Claude's `Edit` and `MultiEdit`, Codex's `fileChange`),
    /// a Codex shell call is `Bash`; every other name stands as sent.
    pub display: &'a str,
}

/// The name every bridge gives a call that starts a subagent: Claude's own
/// (`Agent`, `Task` before it), and what the Codex bridge calls its spawns.
pub const AGENT: &str = "Agent";

/// Whether a call starts a subagent: native provider agent tools (`Agent`,
/// `Task`) or Ferrite's `spawn_subagent` tool (plain, Claude MCP, ACP MCP, or
/// Codex dynamic form).
pub fn starts_subagent(name: &str) -> bool {
    matches!(
        name,
        "Task"
            | AGENT
            | "spawn_subagent"
            | "mcp__ferrite__spawn_subagent"
            | "mcp_ferrite_spawn_subagent"
            | "ferrite.spawn_subagent"
    )
}

/// Whether a call keeps its caller standing still for a subagent while it
/// runs in the foreground: the one that started it, or Codex's `wait`.
pub fn awaits_subagent(name: &str) -> bool {
    starts_subagent(name) || name == "wait"
}

/// Whether a call is Ferrite's `delegate_task` (ADR 0047): Claude's MCP
/// name for it, or Codex's dynamic tool.
pub fn starts_delegate(name: &str) -> bool {
    matches!(
        name,
        "delegate_task" | "mcp__ferrite__delegate_task" | "mcp_ferrite_delegate_task"
    )
}

/// The tool presentation table. Decided by the name alone, never by a
/// result still to come; an unknown name is `Other`, rolling up.
pub fn policy(name: &str) -> ToolPolicy<'_> {
    use Grouping::*;
    use ToolKind::*;
    let (kind, grouping) = match name {
        // Before `mcp__`: Claude calls the visual `mcp__ferrite__show_visual`.
        name if crate::visual::is_tool(name) => (Visual, StandsAlone),
        name if crate::questions::is_question_tool(name) || name == "ExitPlanMode" => {
            (Question, StandsAlone)
        }
        "Bash" | "commandExecution" | "BashOutput" => (Command, RollsUp),
        "Read" | "NotebookRead" | "read_file" | "imageView" => (Read, RollsUp),
        "Edit" | "MultiEdit" | "NotebookEdit" | "fileChange" => (Edit, RollsUp),
        "Write" => (Write, RollsUp),
        "Grep" | "Glob" => (Search, RollsUp),
        "LS" => (List, RollsUp),
        "WebFetch" => (Fetch, RollsUp),
        "WebSearch" | "webSearch" => (WebSearch, RollsUp),
        name if starts_subagent(name) => (Agent, Agents),
        name if starts_delegate(name) => (Delegate, RollsUp),
        "ReportFindings" => (Findings, StandsAlone),
        // `TaskStop` and `TaskOutput` are background-task tools, not the
        // checklist's: they stay ordinary rows.
        "TodoWrite" | "TaskCreate" | "TaskUpdate" | "TaskGet" | "TaskList" => (Todo, StateOnly),
        // Ferrite's retired plan tool, as older logs hold its calls.
        "mcp__ferrite__update_plan" => (Todo, StateOnly),
        name => match name
            .strip_prefix("mcp__")
            .and_then(|rest| rest.split_once("__"))
        {
            Some((server, _)) if !server.is_empty() => (Mcp(server), RollsUp),
            _ => (Other, RollsUp),
        },
    };
    let icon = match (kind, name) {
        (_, crate::browser::tools::CLAUDE_NAME | crate::browser::tools::TOOL) => ToolIcon::Browser,
        (_, "TaskStop" | "TaskOutput" | "KillShell") => ToolIcon::Zap,
        (Command, _) => ToolIcon::Terminal,
        (Read | List, _) => ToolIcon::Eye,
        (Edit | Write, _) => ToolIcon::SquarePen,
        (Search, _) => ToolIcon::Search,
        (Fetch | WebSearch, _) => ToolIcon::Globe,
        (Agent | Delegate, _) => ToolIcon::Bot,
        (Todo, _) => ToolIcon::ListTodo,
        (Question, _) => ToolIcon::MessageCircle,
        (Visual | Mcp("ferrite"), _) => ToolIcon::App,
        (Mcp(_), name) if name.contains("pull_request") => ToolIcon::PullRequest,
        (Mcp(_), _) => ToolIcon::Hammer,
        (Findings | Other, _) => ToolIcon::Wrench,
    };
    let display = match name {
        "Edit" | "MultiEdit" | "fileChange" => "Update",
        "commandExecution" => "Bash",
        other => other,
    };
    ToolPolicy {
        kind,
        grouping,
        icon,
        display,
    }
}

/// [`ToolPolicy::display`] for `name`.
pub fn display_tool_name(name: &str) -> &str {
    policy(name).display
}

/// Whether a tool runs a command, so its summary is the command itself: the
/// transcript echoes it as `$ command` when the call is disclosed. Every
/// other tool's summary is a path, and a path is not a test result.
pub fn is_command_run(name: &str) -> bool {
    matches!(name, "Bash" | "commandExecution")
}

/// A call's subject cut to what a one-line status has room for (the
/// working line's `Reading main.rs`): a path to its file name, a command to
/// its head (`cargo build --release` → `cargo build`); anything else whole.
pub fn short_subject<'a>(kind: ToolKind, subject: &'a str) -> &'a str {
    match kind {
        ToolKind::Command => super::command_head(subject),
        ToolKind::Read | ToolKind::Edit | ToolKind::Write | ToolKind::List => {
            crate::attachment_transfer::file_name_any(std::path::Path::new(subject))
                .unwrap_or(subject)
        }
        _ => subject,
    }
}

/// `1 line` / `412 lines`.
fn counted(count: u64, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// What a read or a search found, as Claude Code's own rows summarize it:
/// a Read's `412 lines` (its result's `file.numLines`, else the lines it
/// printed); a Grep's `6 matches in 2 files` (content mode), `2 files`
/// (files-with-matches) or `6 matches` (count). `None` for any other tool,
/// which keeps its first output line.
pub(super) fn result_summary(
    name: &str,
    structured: Option<&serde_json::Value>,
    output: &str,
) -> Option<String> {
    let number = |value: &serde_json::Value, key: &str| value.get(key).and_then(|v| v.as_u64());
    match name {
        "Read" | "read_file" => {
            let lines = structured
                .and_then(|value| value.get("file"))
                .and_then(|file| number(file, "numLines"))
                .or_else(|| {
                    // Whitespace alone says nothing worth a row.
                    let count = output.lines().count() as u64;
                    (count > 0 && !output.trim().is_empty()).then_some(count)
                })?;
            Some(counted(lines, "line", "lines"))
        }
        "Grep" => {
            let value = structured?;
            let filenames = value
                .get("filenames")
                .and_then(|names| names.as_array())
                .map(|names| names.len() as u64);
            let content = value.get("content").and_then(|content| content.as_str());
            let files = number(value, "numFiles")
                .filter(|files| *files > 0)
                .or(filenames.filter(|files| *files > 0))
                .or_else(|| {
                    // Content lines are `path:line:text`; distinct paths
                    // are the files that matched.
                    let paths: std::collections::BTreeSet<&str> = content?
                        .lines()
                        .filter_map(|line| line.split_once(':').map(|(path, _)| path))
                        .collect();
                    (!paths.is_empty()).then_some(paths.len() as u64)
                })
                .unwrap_or(0);
            match value.get("mode").and_then(|mode| mode.as_str()) {
                Some("files_with_matches") => Some(counted(files, "file", "files")),
                Some("count") => {
                    let matches = number(value, "numMatches").or_else(|| {
                        content.map(|content| {
                            content
                                .lines()
                                .filter_map(|line| line.rsplit_once(':'))
                                .filter_map(|(_, count)| count.trim().parse::<u64>().ok())
                                .sum()
                        })
                    })?;
                    Some(counted(matches, "match", "matches"))
                }
                Some("content") | None => {
                    let matches = number(value, "numMatches")
                        .or_else(|| number(value, "numLines"))
                        .or_else(|| {
                            content.map(|content| {
                                content
                                    .lines()
                                    .filter(|line| !line.trim().is_empty())
                                    .count() as u64
                            })
                        })?;
                    Some(format!(
                        "{} in {}",
                        counted(matches, "match", "matches"),
                        counted(files.max(u64::from(matches > 0)), "file", "files")
                    ))
                }
                Some(_) => None,
            }
        }
        _ => None,
    }
}

/// The one line a collapsed tool row shows. Tool inputs are the vendor's own
/// schema, so this reads the few keys that name a subject and gives up
/// quietly on anything else rather than guessing. A search names what it
/// looks for, then where: `Grep(status_line, crates/ferrite/src)`.
pub(super) fn tool_summary(name: &str, input: &serde_json::Value) -> String {
    if starts_delegate(name) {
        return delegate_title(input);
    }
    if starts_subagent(name) {
        let title = subagent_title(input);
        if !title.is_empty() {
            return title;
        }
    }
    if matches!(name, "Grep" | "Glob") {
        if let Some(pattern) = input.get("pattern").and_then(|v| v.as_str()) {
            return match input.get("path").and_then(|v| v.as_str()) {
                Some(path) if !path.is_empty() => format!("{pattern}, {path}"),
                _ => pattern.to_string(),
            };
        }
    }
    tool_subject(input)
}

fn subagent_title(input: &serde_json::Value) -> String {
    let arguments = input.get("arguments").filter(|value| value.is_object()).unwrap_or(input);
    let named = |key| {
        arguments
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
    };
    let Some(detail) = named("title")
        .or_else(|| named("role"))
        .or_else(|| named("Role"))
        .or_else(|| named("description"))
        .or_else(|| named("task"))
        .or_else(|| named("prompt"))
        .or_else(|| named("Prompt"))
    else {
        return String::new();
    };
    match detail.char_indices().nth(72) {
        None => detail.to_owned(),
        Some(_) => {
            let end = detail.char_indices().nth(69).map_or(detail.len(), |(at, _)| at);
            format!("{}...", &detail[..end])
        }
    }
}

/// A `delegate_task` call's row title, as T3 names the task in its
/// parent's timeline (`subagentThreadTitle`): its `title`, else its
/// `task`, past 72 characters cut to 69 and `...`. Codex's call carries
/// them under `arguments`.
fn delegate_title(input: &serde_json::Value) -> String {
    let arguments = input.get("arguments").filter(|value| value.is_object()).unwrap_or(input);
    let named = |key| {
        arguments
            .get(key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
    };
    let Some(detail) = named("title").or_else(|| named("task")) else {
        return String::new();
    };
    match detail.char_indices().nth(72) {
        None => detail.to_owned(),
        Some(_) => {
            let end = detail.char_indices().nth(69).map_or(detail.len(), |(at, _)| at);
            format!("{}...", &detail[..end])
        }
    }
}

fn tool_subject(input: &serde_json::Value) -> String {
    // A patch (Codex's `fileChange`) names its files in `changes`: the
    // first, and how many more.
    if let Some(changes) = input.get("changes").and_then(|v| v.as_array()) {
        let paths: Vec<&str> = changes
            .iter()
            .filter_map(|change| change.get("path")?.as_str())
            .collect();
        match paths.as_slice() {
            [] => {}
            [one] => return (*one).to_string(),
            [first, rest @ ..] => return format!("{first} +{}", rest.len()),
        }
    }
    for key in [
        "command",
        "file_path",
        "path",
        "pattern",
        "url",
        "subject",
        "query",
        "description",
        "prompt",
    ] {
        if let Some(value) = input.get(key).and_then(|v| v.as_str()) {
            return value.to_string();
        }
    }
    if let Some(args) = input.get("arguments").filter(|value| value.is_object()) {
        return tool_subject(args);
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// T3's `subagentThreadTitle`: the title, else the task, cut past 72.
    #[test]
    fn a_delegate_call_is_titled_as_t3_titles_its_task() {
        let long = "x".repeat(73);
        for (input, title) in [
            (serde_json::json!({"title": " Fix the tests ", "task": "Run them"}), "Fix the tests".to_owned()),
            (serde_json::json!({"task": "Run the suite"}), "Run the suite".to_owned()),
            (serde_json::json!({"arguments": {"task": "Codex's"}}), "Codex's".to_owned()),
            (serde_json::json!({"task": "y".repeat(72)}), "y".repeat(72)),
            (serde_json::json!({"task": long}), format!("{}...", "x".repeat(69))),
            (serde_json::json!({}), String::new()),
        ] {
            assert_eq!(tool_summary("mcp__ferrite__delegate_task", &input), title, "{input}");
        }
    }

    #[test]
    fn a_short_subject_keeps_what_a_status_line_needs() {
        use ToolKind::*;
        assert_eq!(
            short_subject(Read, "/repo/crates/ui/src/main.rs"),
            "main.rs"
        );
        assert_eq!(short_subject(Read, r"C:\repo\src\main.rs"), "main.rs");
        assert_eq!(short_subject(List, "crates/ui/"), "ui");
        assert_eq!(
            short_subject(Command, "cargo build --release"),
            "cargo build"
        );
        assert_eq!(short_subject(Search, "fn main, src"), "fn main, src");
    }

    #[test]
    fn every_kind_of_work_draws_its_own_icon() {
        use ToolIcon::*;
        for (name, icon) in [
            ("Bash", Terminal),
            ("commandExecution", Terminal),
            ("Edit", SquarePen),
            ("fileChange", SquarePen),
            ("Write", SquarePen),
            ("Read", Eye),
            ("LS", Eye),
            ("Grep", Search),
            ("WebSearch", Globe),
            ("WebFetch", Globe),
            ("Agent", Bot),
            ("mcp__ferrite__delegate_task", Bot),
            ("TaskStop", Zap),
            ("AskUserQuestion", MessageCircle),
            ("ExitPlanMode", MessageCircle),
            ("TodoWrite", ListTodo),
            ("mcp__github__create_pull_request", PullRequest),
            ("mcp__ferrite__show_visual", App),
            ("mcp__ferrite__update_plan", ListTodo),
            ("mcp__ferrite__browser", Browser),
            ("mcp__linear__get_issue", Hammer),
            ("SomethingNew", Wrench),
        ] {
            assert_eq!(policy(name).icon, icon, "{name}");
        }
    }

    #[test]
    fn every_tool_has_one_policy() {
        use Grouping::*;
        use ToolKind::*;
        for (name, kind, grouping) in [
            ("Bash", Command, RollsUp),
            ("commandExecution", Command, RollsUp),
            ("BashOutput", Command, RollsUp),
            ("Read", Read, RollsUp),
            ("imageView", Read, RollsUp),
            ("MultiEdit", Edit, RollsUp),
            ("fileChange", Edit, RollsUp),
            ("Write", Write, RollsUp),
            ("Glob", Search, RollsUp),
            ("LS", List, RollsUp),
            ("WebFetch", Fetch, RollsUp),
            ("webSearch", WebSearch, RollsUp),
            ("Task", Agent, Agents),
            ("Agent", Agent, Agents),
            ("spawn_subagent", Agent, Agents),
            ("mcp__ferrite__spawn_subagent", Agent, Agents),
            ("mcp_ferrite_spawn_subagent", Agent, Agents),
            ("ferrite.spawn_subagent", Agent, Agents),
            ("mcp__ferrite__delegate_task", Delegate, RollsUp),
            ("delegate_task", Delegate, RollsUp),
            ("mcp__other__delegate_task", Mcp("other"), RollsUp),
            ("mcp__ferrite__show_visual", Visual, StandsAlone),
            ("ferrite.show_visual", Visual, StandsAlone),
            ("AskUserQuestion", Question, StandsAlone),
            ("ExitPlanMode", Question, StandsAlone),
            ("TodoWrite", Todo, StateOnly),
            ("TaskCreate", Todo, StateOnly),
            ("TaskUpdate", Todo, StateOnly),
            ("TaskList", Todo, StateOnly),
            ("mcp__ferrite__update_plan", Todo, StateOnly),
            ("TaskStop", Other, RollsUp),
            ("mcp__github__get_issue", Mcp("github"), RollsUp),
            ("mcp____odd", Other, RollsUp),
            ("SomethingNew", Other, RollsUp),
        ] {
            let policy = policy(name);
            assert_eq!((policy.kind, policy.grouping), (kind, grouping), "{name}");
        }
    }
}

/// One finding a review reported (`ReportFindings`' input, HD70).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// Repository-relative path.
    pub file: String,
    /// One-based line.
    pub line: Option<u32>,
    /// The short label (`short_summary`) when the model wrote one, else the
    /// summary.
    pub summary: String,
    pub failure_scenario: String,
    /// `CONFIRMED` or `PLAUSIBLE`, when the findings were verified.
    pub verdict: Option<String>,
}

/// The findings in a `ReportFindings` call's input; a malformed entry is
/// left out rather than failing the call.
pub fn findings_of(input: &serde_json::Value) -> Vec<Finding> {
    let text = |value: &serde_json::Value, key: &str| {
        value[key]
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    input["findings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|finding| {
            Some(Finding {
                file: text(finding, "file")?,
                line: finding["line"].as_u64().and_then(|line| u32::try_from(line).ok()),
                summary: text(finding, "short_summary").or_else(|| text(finding, "summary"))?,
                failure_scenario: text(finding, "failure_scenario").unwrap_or_default(),
                verdict: text(finding, "verdict"),
            })
        })
        .collect()
}

#[cfg(test)]
mod findings_tests {
    use super::*;

    #[test]
    fn findings_read_from_a_real_report_findings_input() {
        let line = include_str!("../../../ferrite-engine/tests/fixtures/claude-report-findings-2.1.318.jsonl")
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .find_map(|frame| {
                frame["message"]["content"]
                    .as_array()?
                    .iter()
                    .find(|block| block["name"] == "ReportFindings")
                    .map(|block| block["input"].clone())
            })
            .expect("the capture holds a ReportFindings call");
        let found = findings_of(&line);
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].file.as_str(), found[0].line), ("bad.rs", Some(2)));
        assert_eq!(found[0].verdict.as_deref(), Some("CONFIRMED"));
        assert!(found[1].summary.contains("Out-of-bounds"));
        assert_eq!(policy("ReportFindings").kind, ToolKind::Findings);
    }
}
