use std::io;
use std::process::Command;
use std::sync::{Arc, Mutex};

use ferrite_core::doorbell::SyncSender;
use ferrite_core::spawn::{AgentEnvironment, NoConsoleWindow};
use ferrite_core::{ModelInfo, RateLimitWindow, SessionEvent};
use serde_json::{json, Value};

use super::acp::activity::Router;
use super::acp::{AcpConfig, Dialect, SubagentWatcher, WatchFrom};

pub(crate) mod subagents;

impl SubagentWatcher for subagents::WatcherHandle {
    fn wake(&self) {
        subagents::WatcherHandle::wake(self);
    }

    fn park(self: Box<Self>) -> Option<Value> {
        serde_json::to_value((*self).park()?).ok()
    }
}

fn start_subagent_watcher(
    from: WatchFrom<'_>,
    router: Arc<Mutex<Router>>,
    events: SyncSender<SessionEvent>,
) -> Option<Box<dyn SubagentWatcher>> {
    let scanner = match from {
        WatchFrom::Start { config, session_id } => subagents::BrainScanner::new(
            subagents::resolve_brain_dir(config)?,
            session_id.to_string(),
            config.resume.is_some(),
        ),
        WatchFrom::Parked(state) => serde_json::from_value(state).ok()?,
    };
    let handle = subagents::spawn_watcher(scanner, move |ext| {
        let translated: Vec<SessionEvent> = {
            let mut router = router.lock().unwrap_or_else(|p| p.into_inner());
            ext.into_iter()
                .flat_map(|item| router.reconcile_external(item))
                .collect()
        };
        for event in translated {
            if events.send(event).is_err() {
                return;
            }
        }
    })?;
    Some(Box::new(handle))
}

pub(crate) const DIALECT: Dialect = Dialect {
    args: agent_args,
    // `session/new`'s `modes` on 1.5.23, then the mode only a flag sets.
    permission_modes: &[
        ("default", "Default"),
        ("accept-edits", "Accept edits"),
        ("auto", "Auto"),
        ("plan", "Plan"),
        (SKIP_PERMISSIONS, "Skip permissions"),
    ],
    set_mode: true,
    effort_config: Some("thought_level"),
    instructions: |rules| json!({"antigravity": {"systemPrompt": {"append": rules}}}),
    model_rows,
    list_models,
    tunes_session: true,
    fetch_limits: Some(fetch_limits),
    deferred_subagent_watcher: true,
    start_subagent_watcher: Some(start_subagent_watcher),
    watcher_trigger_tools: &["invoke_subagent", "manage_subagents", "send_message"],
    steers: true,
};

const SKIP_PERMISSIONS: &str = "dangerously-skip-permissions";

/// `agy acp` on 1.5.23 takes no model, effort or mode flag: those are set
/// on the new session.
fn agent_args(config: &AcpConfig) -> Vec<String> {
    let mut args = vec!["acp".into()];
    for directory in &config.additional_directories {
        args.extend(["--add-dir".into(), directory.display().to_string()]);
    }
    if config.permission_mode.as_deref() == Some(SKIP_PERMISSIONS) {
        args.push(format!("--{SKIP_PERMISSIONS}"));
    }
    args.extend(config.args.iter().cloned());
    args
}

/// The thinking levels agy suffixes a model id with (`gemini-4-neon-xhigh`).
const LEVELS: [&str; 4] = ["low", "medium", "high", "xhigh"];

/// agy's `{modelId, name}` rows as one model per family, its levels the
/// family's effort ladder: `gemini-4-neon-high` "Gemini 4 Neon (High)" is
/// `gemini-4-neon` at `high`. A family's first row is its default level.
fn families<'a>(rows: impl IntoIterator<Item = (&'a str, &'a str)>) -> Vec<ModelInfo> {
    let mut models: Vec<ModelInfo> = Vec::new();
    for (id, name) in rows {
        let leveled = LEVELS.iter().find_map(|level| {
            let family = id.strip_suffix(level)?.strip_suffix('-')?;
            let display = name.rsplit_once(" (").map_or(name, |(display, _)| display);
            Some((family, display, *level))
        });
        let Some((family, display, level)) = leveled else {
            models.push(ModelInfo {
                value: id.into(),
                display: name.into(),
                detail: String::new(),
                resolved: None,
                efforts: Vec::new(),
                default_effort: None,
                endpoint: None,
            });
            continue;
        };
        match models.iter_mut().find(|model| model.value == family) {
            Some(model) => model.efforts.push(level.into()),
            None => models.push(ModelInfo {
                value: family.into(),
                display: display.into(),
                detail: String::new(),
                resolved: None,
                efforts: vec![level.into()],
                default_effort: Some(level.into()),
                endpoint: None,
            }),
        }
    }
    for model in &mut models {
        model.efforts.sort_by_key(|effort| LEVELS.iter().position(|level| level == effort));
    }
    models
}

fn model_rows(rows: &[Value]) -> Vec<ModelInfo> {
    families(rows.iter().filter_map(|row| {
        let id = row.get("modelId")?.as_str()?;
        Some((id, row.get("name").and_then(Value::as_str).unwrap_or(id)))
    }))
}

/// `agy models` on 1.5.23: `id<TAB>name` per line under a "Fetching" line,
/// or an error asking to sign in.
fn parse_models(text: &str) -> Vec<ModelInfo> {
    families(text.lines().filter_map(|line| line.trim().split_once('\t')))
}

fn list_models(program: &str) -> io::Result<Vec<ModelInfo>> {
    let output = Command::new(ferrite_core::spawn::spawnable_program(program))
        .arg("models")
        .current_dir(std::env::temp_dir())
        .no_console_window()
        .agent_environment()
        .output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let models = parse_models(&text);
    if models.is_empty() {
        let said = [text.trim(), String::from_utf8_lossy(&output.stderr).trim()].join(" ");
        return Err(io::Error::other(format!("agy models listed nothing: {}", said.trim())));
    }
    Ok(models)
}

/// `agy usage --json` on 1.5.23: quota groups with `5h` and `weekly` buckets
/// reporting `remaining_fraction` and RFC3339 `reset_time`.
fn parse_usage(text: &str) -> Option<(Option<RateLimitWindow>, Option<RateLimitWindow>)> {
    let value: Value = serde_json::from_str(text).ok()?;
    let groups = value.pointer("/command/data/groups")?.as_array()?;
    let group = groups
        .iter()
        .find(|group| {
            group
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| name.to_ascii_lowercase().contains("gemini"))
        })
        .or_else(|| groups.first())?;
    let buckets = group.get("buckets")?.as_array()?;
    let mut five_hour = None;
    let mut weekly = None;
    for bucket in buckets {
        let Some(remaining) = bucket.get("remaining_fraction").and_then(Value::as_f64) else {
            continue;
        };
        let used_fraction = (1.0 - remaining as f32).clamp(0.0, 1.0);
        let resets_at = bucket
            .get("reset_time")
            .and_then(Value::as_str)
            .and_then(|ts| chrono::DateTime::parse_from_rfc3339(ts).ok())
            .map(|dt| dt.timestamp())
            .filter(|ts| *ts > 0)
            .map(|ts| ts as u64);
        let window = RateLimitWindow {
            used_fraction,
            resets_at,
        };
        match bucket.get("window").and_then(Value::as_str) {
            Some("5h") => five_hour = Some(window),
            Some("weekly") => weekly = Some(window),
            _ => {}
        }
    }
    (five_hour.is_some() || weekly.is_some()).then_some((five_hour, weekly))
}

fn fetch_limits(program: &str) -> Option<(Option<RateLimitWindow>, Option<RateLimitWindow>)> {
    let output = Command::new(ferrite_core::spawn::spawnable_program(program))
        .args(["usage", "--json"])
        .current_dir(std::env::temp_dir())
        .no_console_window()
        .agent_environment()
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_usage(&String::from_utf8_lossy(&output.stdout))
}

/// A title turn is one throwaway `agy -p`, not the Session. Flags checked
/// against `agy --help` 1.5.23.
pub mod title {
    use crate::providers::oneshot::Form as TitleForm;

    pub const MODEL: &str = "gemini-4-carbon";
    pub const EFFORT: &str = "low";

    pub fn fill(program: &str, prompt: &str) -> TitleForm {
        TitleForm {
            program: program.to_string(),
            args: ["-p", prompt, "--model", MODEL, "--effort", EFFORT, "--output-format", "text"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            model: MODEL,
            effort: EFFORT,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ferrite_core::provider::Provider;

    use super::*;

    #[test]
    fn the_session_is_agy_acp_with_only_directories_and_the_skip_flag() {
        let args = agent_args(&AcpConfig {
            model: Some("gemini-4-neon".into()),
            effort: Some("xhigh".into()),
            permission_mode: Some(SKIP_PERMISSIONS.into()),
            additional_directories: vec![PathBuf::from("/other")],
            args: vec!["--disable-telemetry".into()],
            ..AcpConfig::new(Provider::Gemini)
        });
        assert_eq!(
            args,
            ["acp", "--add-dir", "/other", "--dangerously-skip-permissions", "--disable-telemetry"]
        );
        let args = agent_args(&AcpConfig {
            permission_mode: Some("auto".into()),
            ..AcpConfig::new(Provider::Gemini)
        });
        assert_eq!(args, ["acp"], "an ACP mode is set on the session");
    }

    /// `agy models` on 1.5.23, signed in.
    const MODELS: &str = "Fetching available models...\ngemini-4-neon-high\tGemini 4 Neon (High)\ngemini-4-neon-xhigh\tGemini 4 Neon (XHigh)\ngemini-4-neon-medium\tGemini 4 Neon (Medium)\ngemini-4-neon-low\tGemini 4 Neon (Low)\ngemini-4-carbon-medium\tGemini 4 Carbon (Medium)\ngemini-4-carbon-high\tGemini 4 Carbon (High)\ngemini-4-carbon-low\tGemini 4 Carbon (Low)\ngemini-pro-orchestrator-neon\tOrchestrator (Neon)\ngemini-pro-orchestrator\tOrchestrator (Carbon)\nclaude-opus-5-5-low\tClaude Opus 5.5 (Low)\nclaude-opus-5-5-medium\tClaude Opus 5.5 (Medium)\nclaude-opus-5-5-high\tClaude Opus 5.5 (High)\n";

    #[test]
    fn each_family_is_one_model_with_its_levels_as_its_effort_ladder() {
        let models = parse_models(MODELS);
        let rows: Vec<_> = models
            .iter()
            .map(|model| (model.value.as_str(), model.display.as_str(), model.default_effort.as_deref()))
            .collect();
        assert_eq!(
            rows,
            [
                ("gemini-4-neon", "Gemini 4 Neon", Some("high")),
                ("gemini-4-carbon", "Gemini 4 Carbon", Some("medium")),
                ("gemini-pro-orchestrator-neon", "Orchestrator (Neon)", None),
                ("gemini-pro-orchestrator", "Orchestrator (Carbon)", None),
                ("claude-opus-5-5", "Claude Opus 5.5", Some("low")),
            ]
        );
        assert_eq!(models[0].efforts, ["low", "medium", "high", "xhigh"]);
        assert_eq!(models[1].efforts, ["low", "medium", "high"]);
        assert!(models[2].efforts.is_empty());
    }

    /// `session/new`'s `models.availableModels` names the same rows.
    #[test]
    fn the_session_s_rows_group_as_the_list_s_do() {
        let rows = json!([
            {"modelId": "gemini-4-hydrogen-high", "name": "Gemini 4 Hydrogen (High)"},
            {"modelId": "gemini-4-hydrogen-low", "name": "Gemini 4 Hydrogen (Low)"},
            {"modelId": "gemini-pro-orchestrator-argon", "name": "Orchestrator (Argon)"},
        ]);
        let models = model_rows(rows.as_array().unwrap());
        assert_eq!(models[0].value, "gemini-4-hydrogen");
        assert_eq!(models[0].efforts, ["low", "high"]);
        assert_eq!(models[1].value, "gemini-pro-orchestrator-argon");
    }

    /// `agy models` on 1.5.23 with no sign-in, all on stderr.
    #[test]
    fn a_signed_out_list_names_no_model() {
        let said = "Fetching available models...\n\x1b[KError: Please sign in to view available models. Launch the CLI without arguments to sign in.\n";
        assert!(parse_models(said).is_empty());
    }

    /// `agy usage --json` on 1.5.23, signed in.
    #[test]
    fn usage_json_reads_gemini_5h_and_weekly_quota_windows() {
        let text = r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.937677,"reset_time":"2026-12-11T03:10:35Z"},{"id":"gemini-5h","window":"5h","remaining_fraction":0.750708,"reset_time":"2026-12-04T08:10:35Z"}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"}]}]}}}"#;
        let (five_hour, weekly) = parse_usage(text).expect("usage windows");
        let five_hour = five_hour.expect("5h window");
        let weekly = weekly.expect("weekly window");
        assert!((five_hour.used_fraction - 0.249292).abs() < 0.001);
        assert!(five_hour.resets_at.is_some());
        assert!((weekly.used_fraction - 0.062323).abs() < 0.001);
        assert!(weekly.resets_at.is_some());
        assert!(parse_usage("").is_none());
    }
}
