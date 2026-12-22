//! What the operator does to a pull request from the Panel, run by `gh`
//! on the machine its checkout is on, without the Thread's agent.

use std::path::Path;

use serde::{Deserialize, Serialize};

pub use ferrite_reviewr::forge::{MergeMethod, Merging};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "act", rename_all = "snake_case")]
pub enum PrWrite {
    Merge {
        method: MergeMethod,
        /// Once the base branch's requirements are met, not now.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        auto: bool,
        /// The commit the operator saw: GitHub refuses any other head.
        head: String,
    },
    CancelAutoMerge,
    Close,
    Reopen,
    Ready,
    Draft,
    /// From a newer window: refused.
    #[serde(other)]
    Unknown,
}

impl PrWrite {
    /// `gh`'s arguments for it on pull request `number` of `repository`
    /// (`HOST/OWNER/NAME`); `None` for what this build does not know.
    fn args(&self, repository: &str, number: u64) -> Option<Vec<String>> {
        let number = number.to_string();
        let pr = |verb: &str, flags: &[&str]| {
            let named = ["pr", verb, &number, "--repo", repository];
            named.iter().chain(flags).map(|arg| arg.to_string()).collect()
        };
        Some(match self {
            Self::Merge { method, auto, head } => {
                let method = match method {
                    MergeMethod::Squash => "--squash",
                    MergeMethod::Merge => "--merge",
                    MergeMethod::Rebase => "--rebase",
                };
                let head = format!("--match-head-commit={head}");
                match auto {
                    true => pr("merge", &[method, &head, "--auto"]),
                    false => pr("merge", &[method, &head]),
                }
            }
            Self::CancelAutoMerge => pr("merge", &["--disable-auto"]),
            Self::Close => pr("close", &[]),
            Self::Reopen => pr("reopen", &[]),
            Self::Ready => pr("ready", &[]),
            Self::Draft => pr("ready", &["--undo"]),
            Self::Unknown => return None,
        })
    }

    /// Do it, once, to pull request `number` of the repository `checkout`
    /// belongs to.
    pub fn run(
        &self,
        checkout: &Path,
        forge: &ferrite_reviewr::config::PluginConfig,
        number: u64,
    ) -> Result<(), String> {
        if *self == Self::Unknown {
            return Err("Update Ferrite on this machine to do that.".into());
        }
        ferrite_reviewr::forge::write(checkout, forge, |repository| {
            self.args(repository, number).unwrap_or_default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(write: PrWrite) -> String {
        write.args("github.com/o/r", 48).unwrap().join(" ")
    }

    /// Each act is one `gh` call that names the repository, the method and
    /// the head the operator saw.
    #[test]
    fn each_act_is_one_gh_call() {
        let merge = |method, auto| PrWrite::Merge { method, auto, head: "abc".into() };
        for (write, said) in [
            (merge(MergeMethod::Squash, false), "merge 48 --repo github.com/o/r --squash --match-head-commit=abc"),
            (merge(MergeMethod::Merge, false), "merge 48 --repo github.com/o/r --merge --match-head-commit=abc"),
            (merge(MergeMethod::Rebase, true), "merge 48 --repo github.com/o/r --rebase --match-head-commit=abc --auto"),
            (PrWrite::CancelAutoMerge, "merge 48 --repo github.com/o/r --disable-auto"),
            (PrWrite::Close, "close 48 --repo github.com/o/r"),
            (PrWrite::Reopen, "reopen 48 --repo github.com/o/r"),
            (PrWrite::Ready, "ready 48 --repo github.com/o/r"),
            (PrWrite::Draft, "ready 48 --repo github.com/o/r --undo"),
        ] {
            assert_eq!(line(write), format!("pr {said}"));
        }
    }

    /// A newer window's act is refused, and no `gh` runs for it.
    #[test]
    fn an_act_from_a_newer_window_is_refused() {
        let write: PrWrite = serde_json::from_str(r#"{"act":"lock","reason":"spam"}"#).unwrap();
        assert_eq!(write, PrWrite::Unknown);
        assert!(write.run(Path::new("."), &Default::default(), 48).is_err());
    }
}
