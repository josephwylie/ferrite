use std::path::Path;

use serde_json::Value;

use super::{READ_DEADLINE, addressed, run_provider, within};

/// A way GitHub puts a pull request into its base branch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeMethod {
    Squash,
    Merge,
    Rebase,
}

impl MergeMethod {
    /// GitHub's `PullRequestMergeMethod`.
    fn of_github(method: &str) -> Option<Self> {
        match method {
            "SQUASH" => Some(Self::Squash),
            "MERGE" => Some(Self::Merge),
            "REBASE" => Some(Self::Rebase),
            _ => None,
        }
    }
}

/// How the repository lets the pull request be merged, and the merge already asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Merging {
    /// The methods it allows, the reader's usual one first; empty when they were not read.
    pub methods: Vec<MergeMethod>,
    /// Whether it lets a pull request merge by itself once its requirements are met.
    pub auto_allowed: bool,
    /// The method the pull request merges with by itself, when that is on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto: Option<MergeMethod>,
    /// It waits in the base branch's merge queue.
    pub queued: bool,
}

impl Merging {
    pub fn is_unread(&self) -> bool {
        self.methods.is_empty()
    }

    pub(super) fn of_github(repository: &Value) -> Self {
        let usual = repository["viewerDefaultMergeMethod"].as_str().and_then(MergeMethod::of_github);
        let mut methods: Vec<MergeMethod> = [
            ("squashMergeAllowed", MergeMethod::Squash),
            ("mergeCommitAllowed", MergeMethod::Merge),
            ("rebaseMergeAllowed", MergeMethod::Rebase),
        ]
        .into_iter()
        .filter(|(allowed, _)| repository[*allowed].as_bool() == Some(true))
        .map(|(_, method)| method)
        .collect();
        methods.sort_by_key(|method| Some(*method) != usual);
        let pr = &repository["pullRequest"];
        Self {
            methods,
            auto_allowed: repository["autoMergeAllowed"].as_bool().unwrap_or(false),
            auto: pr["autoMergeRequest"]["mergeMethod"].as_str().and_then(MergeMethod::of_github),
            queued: pr["isInMergeQueue"].as_bool().unwrap_or(false),
        }
    }
}

/// An inline review thread, and what the reader may do to it.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ReviewThread {
    pub id: String,
    pub can_reply: bool,
    pub can_resolve: bool,
    pub can_unresolve: bool,
}

impl ReviewThread {
    pub(super) fn of_github(thread: &Value) -> Option<Self> {
        let may = |what: &str| thread[what].as_bool().unwrap_or(false);
        Some(Self {
            id: thread["id"].as_str()?.to_string(),
            can_reply: may("viewerCanReply"),
            can_resolve: may("viewerCanResolve"),
            can_unresolve: may("viewerCanUnresolve"),
        })
    }
}

/// Run one `gh` from the checkout `repo`, whose `args` change the pull request at `url`. A number
/// alone would not do: a fork's clone has two repositories with a #48. It runs once; a refusal is
/// what `gh` said, word for word.
pub fn write(repo: &Path, url: &str, args: &[String]) -> Result<(), String> {
    if addressed(url).is_none() {
        return Err(format!("\u{201c}{url}\u{201d} is not the address of a GitHub pull request."));
    }
    let mut cmd = crate::proc::command("gh");
    cmd.current_dir(repo).args(args);
    // Stopped midway, `gh` may have been heard: only reading the pull request again tells.
    let unknown = format!(
        "GitHub did not answer within {} seconds. It may still have done it.",
        READ_DEADLINE.as_secs()
    );
    within(READ_DEADLINE, Err(unknown), |cancelled| {
        run_provider(
            cmd,
            cancelled,
            "The GitHub CLI (gh) is not installed.".to_string(),
            |stderr| match stderr.trim() {
                "" => "gh failed and did not say why.".to_string(),
                said => said.to_string(),
            },
            |error| error,
        )
        .map(drop)
    })
}
