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
    /// `gh`'s arguments for it on the pull request at `url`; `None` for
    /// what this build does not know.
    fn args(&self, url: &str) -> Option<Vec<String>> {
        let pr = |verb: &str, flags: &[&str]| {
            let named = ["pr", verb, url];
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

    /// Do it, once, to the pull request at `url`, from `checkout`.
    pub fn run(&self, checkout: &Path, url: &str) -> Result<(), String> {
        let args = self.args(url).ok_or("Update Ferrite on this machine to do that.")?;
        ferrite_reviewr::forge::write(checkout, url, &args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://github.com/me/r/pull/48";

    fn line(write: PrWrite) -> String {
        write.args(URL).unwrap().join(" ")
    }

    /// Each act is one `gh` call that names the pull request by its
    /// address, the method and the head the operator saw.
    #[test]
    fn each_act_is_one_gh_call() {
        let merge = |method, auto| PrWrite::Merge { method, auto, head: "abc".into() };
        for (write, said) in [
            (merge(MergeMethod::Squash, false), "merge URL --squash --match-head-commit=abc"),
            (merge(MergeMethod::Merge, false), "merge URL --merge --match-head-commit=abc"),
            (merge(MergeMethod::Rebase, true), "merge URL --rebase --match-head-commit=abc --auto"),
            (PrWrite::CancelAutoMerge, "merge URL --disable-auto"),
            (PrWrite::Close, "close URL"),
            (PrWrite::Reopen, "reopen URL"),
            (PrWrite::Ready, "ready URL"),
            (PrWrite::Draft, "ready URL --undo"),
        ] {
            assert_eq!(line(write), format!("pr {said}").replace("URL", URL));
        }
    }

    /// A newer window's act is refused, and no `gh` runs for it.
    #[test]
    fn an_act_from_a_newer_window_is_refused() {
        let write: PrWrite = serde_json::from_str(r#"{"act":"lock","reason":"spam"}"#).unwrap();
        assert_eq!(write, PrWrite::Unknown);
        assert!(write.run(Path::new("."), URL).is_err());
    }

    /// A branch whose pull request is the fork's #48, in a clone that also
    /// has upstream's #48, a stranger's: it is found, read again and closed
    /// at the fork's address.
    #[cfg(unix)]
    #[test]
    fn a_forks_pull_request_is_never_upstreams_of_the_same_number() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!("ferrite-fork-pr-{}", std::process::id()));
        let repo = base.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let detail = |owner: &str| {
            format!(
                r#"{{"data":{{"repository":{{"pullRequest":{{"number":48,"state":"OPEN","title":"{owner}","url":"https://github.com/{owner}/r/pull/48"}}}}}}}}"#
            )
        };
        let gh = base.join("gh");
        let script = format!(
            r#"#!/bin/sh
case "$*" in
  "pr "*) echo "$*" >> "{log}" ;;
  *"pullRequests("*" o=me "*) echo '{{"data":{{"repository":{{"o0":{{"nodes":[{{"number":48,"state":"OPEN","headRefName":"fix","isCrossRepository":false}}]}}}}}}}}' ;;
  *"pullRequests("*) echo '{{"data":{{"repository":{{}}}}}}' ;;
  *" o=me "*) echo '{mine}' ;;
  *) echo '{theirs}' ;;
esac
"#,
            log = base.join("log").display(),
            mine = detail("me"),
            theirs = detail("acme"),
        );
        std::fs::write(&gh, script).unwrap();
        std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(0o755)).unwrap();
        // This test has its process to itself (nextest).
        std::env::set_var("PATH", format!("{}:{}", base.display(), std::env::var("PATH").unwrap()));
        let git = |args: &str| {
            let ran = std::process::Command::new("git").current_dir(&repo).args(args.split(' ')).output().unwrap();
            assert!(ran.status.success(), "{args}: {}", String::from_utf8_lossy(&ran.stderr));
        };
        for args in [
            "init -q -b main",
            "-c user.name=t -c user.email=t@example.com commit -q --allow-empty -m one",
            "remote add upstream https://github.com/acme/r.git",
            "remote add origin https://github.com/me/r.git",
            "checkout -q -b fix",
            "update-ref refs/remotes/origin/fix HEAD",
            "config branch.fix.remote origin",
            "config branch.fix.merge refs/heads/fix",
        ] {
            git(args);
        }

        let url_of = |view| match view {
            ferrite_reviewr::forge::PrView::Pr(pr) => pr.url,
            other => panic!("{other:?}"),
        };
        let forge = Default::default();
        let found = url_of(ferrite_reviewr::ferrite::pull_request(&repo, &forge).0);
        assert_eq!(found, URL);
        let again = ferrite_reviewr::ferrite::pull_request_numbered(&repo, &forge, 48, Some(&found));
        assert_eq!(url_of(again.0), URL);
        PrWrite::Close.run(&repo, &found).unwrap();
        assert_eq!(std::fs::read_to_string(base.join("log")).unwrap(), format!("pr close {URL}\n"));
        std::fs::remove_dir_all(&base).unwrap();
    }
}
