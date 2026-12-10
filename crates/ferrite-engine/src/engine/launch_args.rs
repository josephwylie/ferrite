//! A Thread's launch arguments (`thread.start --args`, ADR 0030), saved
//! beside its log as its queue is: a revive, and so a Server's restart,
//! starts the Thread with them again.
//!
//! An `args.json` an earlier Ferrite saved may also hold `env` and
//! `launcher`, retired with `thread.start`'s (ADR 0027): read, they are
//! ignored, and the next save drops them.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::AgentLaunch;
use ferrite_core::provider::Provider;
use ferrite_core::ThreadId;

/// The arguments, and the Provider they were written for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct LaunchArgs {
    pub provider: Provider,
    pub args: Vec<String>,
}

impl LaunchArgs {
    /// What the first Session of a Thread of `provider` starts with of
    /// `launch`: nothing when it adds nothing to Ferrite's own.
    pub fn of(provider: Provider, launch: &super::Launch) -> Option<Self> {
        Self {
            provider,
            args: launch.args.clone(),
        }
        .adding()
    }

    /// What every later Session starts with, and so what is saved: the
    /// same, less the id of the conversation the first one began. Claude
    /// refuses `--session-id` once that conversation exists ("Session ID …
    /// is already in use"; beside `--resume`, "--session-id can only be
    /// used with --continue or --resume if --fork-session is also
    /// specified"), so a later Session carries it on by the Thread's own
    /// resume instead. Codex is never given one: herdr names a new Codex
    /// conversation by no flag.
    pub fn later(self) -> Option<Self> {
        let mut args = Vec::with_capacity(self.args.len());
        let mut words = self.args.into_iter();
        while let Some(word) = words.next() {
            if self.provider == Provider::Claude {
                if word == "--session-id" {
                    words.next();
                    continue;
                }
                if word.starts_with("--session-id=") {
                    continue;
                }
            }
            args.push(word);
        }
        Self { args, ..self }.adding()
    }

    /// The model and effort these name, taken out of them: they are the
    /// Thread's own choice from here on, in its header, so it names what it
    /// runs before its Session says, and a later pick in the window is not
    /// undone by what was saved. Claude's `--model`/`--effort`; Codex's
    /// `-m`/`--model` and `-c model_reasoning_effort=…`, a TOML value.
    pub fn take_choice(&mut self) -> Choice {
        let codex = self.provider == Provider::Codex;
        let mut choice = Choice::default();
        let mut kept = Vec::with_capacity(self.args.len());
        let mut words = std::mem::take(&mut self.args).into_iter().peekable();
        while let Some(word) = words.next() {
            let (flag, inline) = match word.split_once('=') {
                Some((flag, value)) if flag.starts_with("--") => (flag, Some(value.to_string())),
                _ => (word.as_str(), None),
            };
            let slot = match flag {
                "--model" => &mut choice.model,
                "-m" if codex => &mut choice.model,
                "--effort" if !codex => &mut choice.effort,
                "-c" | "--config"
                    if codex && words.peek().is_some_and(|next| next.starts_with(EFFORT)) =>
                {
                    let setting = words.next().expect("peeked");
                    choice.effort = Some(toml_string(&setting[EFFORT.len()..]));
                    continue;
                }
                _ => {
                    kept.push(word);
                    continue;
                }
            };
            match inline.or_else(|| words.next()) {
                Some(value) => *slot = Some(value),
                None => kept.push(word),
            }
        }
        self.args = kept;
        choice
    }

    /// These, when they add anything to Ferrite's own.
    fn adding(self) -> Option<Self> {
        (!self.args.is_empty()).then_some(self)
    }
}

/// The model and effort a launch names (`LaunchArgs::take_choice`).
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Choice {
    pub model: Option<String>,
    pub effort: Option<String>,
}

impl Choice {
    pub fn names_any(&self) -> bool {
        self.model.is_some() || self.effort.is_some()
    }
}

/// Codex's setting for the effort (`-c model_reasoning_effort="high"`).
const EFFORT: &str = "model_reasoning_effort=";

/// A `-c` value is TOML; a bare word is taken literally, as Codex does.
fn toml_string(value: &str) -> String {
    value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(value)
        .to_string()
}

/// What a Session of `provider` starts with: the saved launch, for its
/// Provider only.
pub(super) fn for_provider(saved: Option<&LaunchArgs>, provider: Provider) -> AgentLaunch<'_> {
    match saved {
        Some(saved) if saved.provider == provider => AgentLaunch { args: &saved.args },
        _ => AgentLaunch::default(),
    }
}

/// Where `thread`'s are saved, in the store at `dir`.
pub(super) fn path(dir: &Path, thread: ThreadId) -> PathBuf {
    dir.join(thread.to_string()).join("args.json")
}

/// Saved whole (`disk::replace_file`); nothing saved is no file.
pub(super) fn save(path: &Path, saved: Option<&LaunchArgs>) -> io::Result<()> {
    let Some(saved) = saved else {
        return match std::fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    };
    ferrite_core::disk::replace_file(path, &serde_json::to_vec(saved)?)
}

/// The saved arguments; `Ok(None)` for a Thread started without any, and
/// why they could not be read otherwise. Those an earlier Ferrite saved
/// whole are read as a later Session's (`LaunchArgs::later`).
pub(super) fn load(path: &Path) -> Result<Option<LaunchArgs>, String> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<LaunchArgs>(&bytes)
            .map(LaunchArgs::later)
            .map_err(|error| error.to_string()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(provider: Provider, args: &[&str]) -> LaunchArgs {
        LaunchArgs {
            provider,
            args: args.iter().map(|arg| arg.to_string()).collect(),
        }
    }

    /// The conversation's id is the first Session's alone; the rest stays.
    #[test]
    fn a_later_claude_session_does_not_name_the_conversation_again() {
        for args in [
            &["--session-id", "4a76", "--dangerously-skip-permissions"][..],
            &["--session-id=4a76", "--dangerously-skip-permissions"],
        ] {
            let later = launch(Provider::Claude, args).later().unwrap();
            assert_eq!(later.args, ["--dangerously-skip-permissions"], "{args:?}");
        }
    }

    #[test]
    fn a_claude_launch_of_only_a_session_id_leaves_nothing_for_later() {
        assert_eq!(
            launch(Provider::Claude, &["--session-id", "4a76"]).later(),
            None
        );
    }

    /// The model and effort leave the arguments for the Thread's header,
    /// written either way each CLI takes them; the rest stays in order.
    #[test]
    fn a_launchs_model_and_effort_become_the_threads_choice() {
        let haiku_high = Choice {
            model: Some("haiku".into()),
            effort: Some("high".into()),
        };
        for (provider, args) in [
            (Provider::Claude, &["--model", "haiku", "--yes", "--effort", "high"][..]),
            (Provider::Claude, &["--model=haiku", "--yes", "--effort=high"]),
            (Provider::Codex, &["-m", "haiku", "--yes", "-c", "model_reasoning_effort=\"high\""]),
            (Provider::Codex, &["--model=haiku", "--yes", "--config", "model_reasoning_effort=high"]),
        ] {
            let mut launch = launch(provider, args);
            assert_eq!(launch.take_choice(), haiku_high, "{args:?}");
            assert_eq!(launch.args, ["--yes"], "{args:?}");
        }
    }

    /// What is not a model or an effort for that CLI stays: Codex's other
    /// settings, Claude's `-m`, a flag left without its value.
    #[test]
    fn what_names_no_choice_stays_in_the_arguments() {
        let kept = ["-c", "sandbox_workspace_write.network_access=true", "-m"];
        let mut codex = launch(Provider::Codex, &kept);
        assert_eq!(codex.take_choice(), Choice::default());
        assert_eq!(codex.args, kept);
        let mut claude = launch(Provider::Claude, &["-m", "x", "--effort"]);
        assert_eq!(claude.take_choice(), Choice::default());
        assert_eq!(claude.args, ["-m", "x", "--effort"]);
    }

    /// Codex takes no such flag: its arguments are kept as they are.
    #[test]
    fn a_later_codex_session_starts_with_the_same_arguments() {
        let args = ["--dangerously-bypass-approvals-and-sandbox", "--no-daemon"];
        let later = launch(Provider::Codex, &args).later().unwrap();
        assert_eq!(later.args, args);
    }

    /// args.json from before: saved whole, so its `--session-id` would
    /// make every revive fail. Read, it no longer has it.
    #[test]
    fn arguments_saved_whole_are_loaded_as_a_later_session_s() {
        let dir = std::env::temp_dir().join(format!("ferrite-launch-args-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("args.json");
        std::fs::write(
            &path,
            r#"{"provider":"claude","args":["--session-id","4a76","--dangerously-skip-permissions"]}"#,
        )
        .unwrap();
        let loaded = load(&path).unwrap().unwrap();
        assert_eq!(loaded.args, ["--dangerously-skip-permissions"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// args.json from before `env` and `launcher` were retired: it still
    /// loads, its arguments kept and the rest ignored; one with nothing
    /// else is nothing to start with.
    #[test]
    fn a_saved_env_and_launcher_are_ignored() {
        let dir = std::env::temp_dir().join(format!("ferrite-launch-retired-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("args.json");
        std::fs::write(
            &path,
            r#"{"provider":"codex","args":["--no-daemon"],"env":[["TOOL_DATA_DIR","/data"]],"launcher":["bwrap","--"]}"#,
        )
        .unwrap();
        let loaded = load(&path).unwrap().unwrap();
        assert_eq!(loaded, launch(Provider::Codex, &["--no-daemon"]));
        std::fs::write(
            &path,
            r#"{"provider":"codex","args":[],"env":[["TOOL_DATA_DIR","/data"]],"launcher":["bwrap","--"]}"#,
        )
        .unwrap();
        assert_eq!(load(&path), Ok(None));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
