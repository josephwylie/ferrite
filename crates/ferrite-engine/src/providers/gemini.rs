//! Gemini CLI's facts for an ACP Session ([`super::acp`]): how `gemini
//! --acp` is started, its approval modes, its model list, its one-shot
//! form, and whether it is signed in.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use ferrite_core::spawn::{AgentEnvironment, NoConsoleWindow};
use ferrite_core::ModelInfo;
use serde_json::Value;

use super::acp::{update, AcpConfig, Dialect, Instructions};

pub(crate) const DIALECT: Dialect = Dialect {
    args: agent_args,
    // The ACP mode ids `session/new` offers on 0.72.0.
    permission_modes: &[
        ("default", "Ask"),
        ("autoEdit", "Auto edit"),
        ("yolo", "YOLO"),
        ("plan", "Plan"),
    ],
    set_mode: true,
    effort_config: None,
    // `session/new` takes no `_meta` on 0.72.0.
    instructions: Instructions::FirstPrompt,
    list_models,
};

/// `gemini --acp`, its approval mode in the flag's own spelling.
fn agent_args(config: &AcpConfig) -> Vec<String> {
    let mut args = vec!["--acp".into()];
    if let Some(model) = &config.model {
        args.extend(["-m".into(), model.clone()]);
    }
    if let Some(mode) = &config.permission_mode {
        let flag = if mode == "autoEdit" { "auto_edit" } else { mode };
        args.extend(["--approval-mode".into(), flag.into()]);
    }
    for directory in &config.additional_directories {
        args.extend(["--include-directories".into(), directory.display().to_string()]);
    }
    args.extend(config.args.iter().cloned());
    args
}

/// `gemini models -o json`: the rows `session/new` offers, without a
/// session or a sign-in.
fn list_models(program: &str) -> io::Result<Vec<ModelInfo>> {
    let output = Command::new(ferrite_core::spawn::spawnable_program(program))
        .args(["models", "-o", "json"])
        .current_dir(std::env::temp_dir())
        .no_console_window()
        .agent_environment()
        .output()?;
    let rows: Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| io::Error::other(format!("gemini models said no JSON: {error}")))?;
    let models = update::model_rows(rows.as_array().map(Vec::as_slice).unwrap_or_default());
    if models.is_empty() {
        return Err(io::Error::other("gemini models listed nothing"));
    }
    Ok(models)
}

/// Whether the Gemini CLI whose home is `home` (`~/.gemini`) is signed in
/// with Google, as 0.72.0 keeps it: `security.auth.selectedType` in its
/// settings, and a refresh token in `oauth_creds.json`. `None` for a
/// sign-in of another kind, which Ferrite does not offer.
pub fn signed_in(home: &Path) -> Option<bool> {
    let settings: Value = std::fs::read(home.join("settings.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    match settings.pointer("/security/auth/selectedType").and_then(Value::as_str) {
        Some("oauth-personal") => {}
        // With none chosen, 0.72.0 asks for an API key.
        None => return Some(false),
        Some(_) => return None,
    }
    let creds: Value = std::fs::read(home.join("oauth_creds.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    Some(creds.get("refresh_token").and_then(Value::as_str).is_some_and(|token| !token.is_empty()))
}

/// `~/.gemini`, or under `GEMINI_CLI_HOME` where that is set.
pub fn home() -> Option<PathBuf> {
    std::env::var_os("GEMINI_CLI_HOME")
        .or_else(|| std::env::var_os("HOME"))
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(|home| PathBuf::from(home).join(".gemini"))
}

/// A title turn is one throwaway headless `gemini -p`, not the Session.
/// Flags checked against `gemini --help` 0.72.0.
pub mod title {
    use crate::providers::oneshot::Form as TitleForm;

    pub const MODEL: &str = "gemini-3.1-flash-lite";

    pub fn fill(program: &str, prompt: &str) -> TitleForm {
        TitleForm {
            program: program.to_string(),
            args: ["-p", prompt, "-m", MODEL, "-o", "text"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            model: MODEL,
            effort: "",
        }
    }
}

#[cfg(test)]
mod tests {
    use ferrite_core::provider::Provider;

    use super::*;

    #[test]
    fn the_session_is_one_acp_process_in_the_flags_own_words() {
        let args = agent_args(&AcpConfig {
            model: Some("gemini-2.5-pro".into()),
            effort: Some("high".into()),
            permission_mode: Some("autoEdit".into()),
            additional_directories: vec![PathBuf::from("/other")],
            args: vec!["--debug".into()],
            ..AcpConfig::new(Provider::Gemini)
        });
        assert_eq!(
            args,
            [
                "--acp",
                "-m",
                "gemini-2.5-pro",
                "--approval-mode",
                "auto_edit",
                "--include-directories",
                "/other",
                "--debug",
            ]
        );
    }

    fn home(files: &[(&str, &str)]) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ferrite-gemini-home-{}-{}",
            std::process::id(),
            files.iter().map(|(name, body)| name.len() + body.len()).sum::<usize>()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, body) in files {
            std::fs::write(dir.join(name), body).unwrap();
        }
        dir
    }

    /// The files 0.72.0 leaves after `Log in with Google`, and before it.
    #[test]
    fn a_google_sign_in_reads_as_signed_in_and_none_as_signed_out() {
        let creds = r#"{"access_token":"a","refresh_token":"r","scope":"s","token_type":"Bearer","expiry_date":1}"#;
        let settings = r#"{"security":{"auth":{"selectedType":"oauth-personal"}}}"#;
        assert_eq!(signed_in(&home(&[("settings.json", settings), ("oauth_creds.json", creds)])), Some(true));
        assert_eq!(signed_in(&home(&[("settings.json", r#"{"mcpServers":{}}"#)])), Some(false));
        assert_eq!(signed_in(&home(&[("settings.json", settings)])), Some(false));
        assert_eq!(signed_in(&home(&[("oauth_creds.json", creds)])), Some(false));
        let key = r#"{"security":{"auth":{"selectedType":"gemini-api-key"}}}"#;
        assert_eq!(signed_in(&home(&[("settings.json", key), ("oauth_creds.json", creds)])), None);
    }

    /// `gemini models -o json` on 0.72.0.
    #[test]
    fn the_model_list_is_the_cli_s_rows() {
        let said = r#"[{"modelId":"auto","id":"auto","name":"Auto","displayName":"Auto","description":"Let Gemini CLI decide the best model for the task: gemini-2.5-pro, gemini-3.5-flash","contextLimits":{"inputTokens":1048576,"outputTokens":65536}},{"modelId":"gemini-2.5-pro","id":"gemini-2.5-pro","name":"gemini-2.5-pro","displayName":"gemini-2.5-pro","description":"","contextLimits":{"inputTokens":1048576,"outputTokens":65536}}]"#;
        let rows: Value = serde_json::from_str(said).unwrap();
        let models = update::model_rows(rows.as_array().unwrap());
        assert_eq!(models.iter().map(|model| model.value.as_str()).collect::<Vec<_>>(), ["auto", "gemini-2.5-pro"]);
        assert_eq!(models[0].display, "Auto");
        assert!(models.iter().all(|model| model.efforts.is_empty()));
    }
}
