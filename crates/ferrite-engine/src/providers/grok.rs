use std::io;
use std::process::Command;

use ferrite_core::spawn::{AgentEnvironment, NoConsoleWindow};
use ferrite_core::ModelInfo;

use serde_json::json;

use super::acp::{update, AcpConfig, Dialect};

pub(crate) const DIALECT: Dialect = Dialect {
    args: agent_args,
    // `grok --permission-mode` on 1.0.100.
    permission_modes: &[
        ("default", "Ask"),
        ("acceptEdits", "Accept edits"),
        ("plan", "Plan"),
        ("dontAsk", "Don't ask"),
        ("auto", "Auto"),
        ("bypassPermissions", "Bypass permissions"),
    ],
    // 1.0.100 answers `session/set_mode` with `unknown mode id` for every
    // mode it starts with.
    set_mode: false,
    effort_config: Some("reasoning_effort"),
    instructions: |rules| json!({"rules": rules}),
    model_rows: update::model_rows,
    list_models,
    tunes_session: false,
    fetch_limits: None,
    deferred_subagent_watcher: false,
    start_subagent_watcher: None,
    watcher_trigger_tools: &[],
    steers: false,
};

/// `grok … agent … stdio`, every flag in the order `grok 1.0.100 --help`
/// accepts it.
fn agent_args(config: &AcpConfig) -> Vec<String> {
    let mut args = vec!["--no-auto-update".into()];
    if let Some(mode) = &config.permission_mode {
        args.extend(["--permission-mode".into(), mode.clone()]);
    }
    for directory in &config.additional_directories {
        args.extend(["--add-dir".into(), directory.display().to_string()]);
    }
    args.push("agent".into());
    if let Some(model) = &config.model {
        args.extend(["--model".into(), model.clone()]);
    }
    if let Some(effort) = &config.effort {
        args.extend(["--effort".into(), effort.clone()]);
    }
    if config.permission_mode.as_deref() == Some("bypassPermissions") {
        args.push("--always-approve".into());
    }
    args.push("--no-leader".into());
    args.extend(config.args.iter().cloned());
    args.push("stdio".into());
    args
}

/// `grok models` on 1.0.100, default first. It lists no efforts, so each
/// id carries the ladder `initialize`'s `modelState` gave it.
pub fn parse_models(text: &str) -> Vec<ModelInfo> {
    let mut named: Vec<(String, bool)> = Vec::new();
    let mut default_id = None;
    for line in text.lines().map(str::trim) {
        if let Some(id) = line.strip_prefix("Default model:").map(str::trim) {
            default_id = (!id.is_empty()).then(|| id.to_string());
            continue;
        }
        let Some(rest) = line.strip_prefix('*').or_else(|| line.strip_prefix('-')) else {
            continue;
        };
        if let Some(id) = rest.split_whitespace().next().filter(|id| !id.starts_with('(')) {
            named.push((id.into(), rest.contains("(default)")));
        }
    }
    if named.is_empty() {
        named.extend(default_id.clone().map(|id| (id, true)));
    }
    let first = named
        .iter()
        .position(|(_, default)| *default)
        .or_else(|| named.iter().position(|(id, _)| Some(id) == default_id.as_ref()));
    if let Some(first) = first {
        let row = named.remove(first);
        named.insert(0, row);
    }
    named
        .into_iter()
        .map(|(id, _)| {
            let (efforts, default_effort): (&[&str], _) = match id.as_str() {
                "grok-4.6" => (&["xhigh", "high", "medium", "low"], Some("high")),
                "grok-4.5" => (&["high", "medium", "low"], Some("high")),
                _ => (&[], None),
            };
            ModelInfo {
                display: ferrite_core::models::display_name(&id),
                detail: String::new(),
                resolved: None,
                efforts: efforts.iter().map(|effort| effort.to_string()).collect(),
                default_effort: default_effort.map(str::to_string),
                endpoint: None,
                value: id,
            }
        })
        .collect()
}

fn list_models(program: &str) -> io::Result<Vec<ModelInfo>> {
    ferrite_core::disk::pump::waits();
    let program = ferrite_core::spawn::spawnable_program(program);
    let output = Command::new(&program)
        .arg("models")
        .no_console_window()
        .agent_environment()
        .output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let models = parse_models(&text);
    if models.is_empty() {
        let said = [text.trim(), String::from_utf8_lossy(&output.stderr).trim()].join(" ");
        return Err(io::Error::other(format!("grok models listed nothing: {}", said.trim())));
    }
    Ok(models)
}

/// A title turn is one throwaway `grok -p`, not the Session. Flags checked
/// against `grok 1.0.100`.
pub mod title {
    use crate::providers::oneshot::Form as TitleForm;

    pub const MODEL: &str = "grok-4.6";
    pub const EFFORT: &str = "low";

    pub fn fill(program: &str, prompt: &str) -> TitleForm {
        TitleForm {
            program: program.to_string(),
            args: [
                "--no-auto-update",
                "--verbatim",
                "-p",
                prompt,
                "--model",
                MODEL,
                "--effort",
                EFFORT,
                "--output-format",
                "plain",
                "--tools",
                "",
                "--max-turns",
                "1",
            ]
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
    fn the_session_is_one_agent_stdio_process() {
        let args = agent_args(&AcpConfig {
            model: Some("grok-4.6".into()),
            effort: Some("low".into()),
            permission_mode: Some("bypassPermissions".into()),
            additional_directories: vec![PathBuf::from("/other")],
            args: vec!["--debug".into()],
            ..AcpConfig::new(Provider::Grok)
        });
        assert_eq!(
            args,
            [
                "--no-auto-update",
                "--permission-mode",
                "bypassPermissions",
                "--add-dir",
                "/other",
                "agent",
                "--model",
                "grok-4.6",
                "--effort",
                "low",
                "--always-approve",
                "--no-leader",
                "--debug",
                "stdio",
            ]
        );
    }

    /// `grok models` on 1.0.100 with no account.
    #[test]
    fn the_models_list_keeps_the_default_first() {
        let text = "You are not authenticated.\n\nDefault model: grok-4.6\n\nAvailable models:\n  - grok-4.5\n  * grok-4.6 (default)\n";
        let models = parse_models(text);
        assert_eq!(models[0].value, "grok-4.6");
        assert_eq!(models[0].display, "Grok 4.6");
        assert_eq!(models[0].efforts, ["xhigh", "high", "medium", "low"]);
        assert_eq!(models[0].default_effort.as_deref(), Some("high"));
        assert_eq!(models[1].value, "grok-4.5");
        assert_eq!(models[1].efforts, ["high", "medium", "low"]);
    }
}
