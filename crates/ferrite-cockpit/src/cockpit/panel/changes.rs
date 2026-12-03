//! The Overview's Changes group: what the Thread edited — the agent's own
//! edits (`ThreadFacts::changed_files`, with their rolled-up `+N −M`), not
//! a git diff against the base (SPEC §8) — and its pull request once one
//! exists.
//!
//! One row says what changed (`+212 −340` over the first names) and opens
//! the Changes Surface; the pull request's row opens it as a Surface; then
//! `Review changes`, and `Create PR` until a pull request exists. With
//! neither edits nor a pull request, no group at all.

use super::overview::{OverviewEvent, OverviewInputs, OverviewView};
use super::*;
use ferrite_core::docview::FileChange;
use ferrite_core::pull_request::{CheckState, PullRequest};
use ferrite_prs::pull_request::PrTone;
use ferrite_ui::components::{ghost_button, text_button, ButtonKind};
use ferrite_ui::group::{group, group_row};
use ferrite_ui::status_mark::Mark;

impl OverviewView {
    /// The Changes group (see the module doc): none with no edits and no
    /// pull request.
    pub(super) fn changes_section(&self, inputs: &OverviewInputs, cx: &mut Context<Self>) -> Option<Div> {
        use ferrite_ui::theme::*;
        let thread = inputs.thread;
        let files = inputs.files;
        let pr = inputs.pr;
        if files.is_empty() && pr.is_none() {
            return None;
        }
        let count = (!files.is_empty()).then(|| files.len().to_string());
        let mut section = group("panel-changes", "Changes", count);
        if !files.is_empty() {
            let added = files.iter().map(|file| file.added).sum();
            let removed = files.iter().map(|file| file.removed).sum();
            let stat = ferrite_ui::components::tabular(div()).child(pane::trail_diff_stat(added, removed));
            section = section.child(
                group_row(
                    "panel-changes-row",
                    Some(Mark::Icon(icons::DIFF, TEXT_3)),
                    stat,
                    file_names(files),
                    cx,
                )
                .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                    cx.emit(OverviewEvent::OpenChanges(thread));
                })),
            );
        }
        section = section.children(pr.map(|pr| pr_row(thread, pr, cx)));
        if !files.is_empty() {
            section = section.child(
                div()
                    .flex()
                    .gap(px(S4))
                    .px(px(S4))
                    .py(px(S2))
                    .child(
                        ghost_button("panel-review-changes", "Review changes", cx)
                            .debug_selector(|| "panel-review-changes".into())
                            .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(OverviewEvent::Review))),
                    )
                    .when(pr.is_none(), |row| {
                        row.child(
                            text_button("panel-create-pr", ButtonKind::Primary, "Create PR", false, cx)
                                .debug_selector(|| "panel-create-pr".into())
                                .on_click(
                                    cx.listener(move |_, _: &ClickEvent, _, cx| cx.emit(OverviewEvent::CreatePr(thread))),
                                ),
                        )
                    }),
            );
        }
        Some(section)
    }
}

/// The changed files by name, as many as read at a glance: `theme.rs`,
/// `theme.rs and card.rs`, `theme.rs, card.rs and 7 more`.
fn file_names(files: &[FileChange]) -> String {
    let name = |file: &FileChange| {
        std::path::Path::new(&file.path)
            .file_name()
            .map_or_else(|| file.path.clone(), |name| name.to_string_lossy().into_owned())
    };
    match files {
        [] => String::new(),
        [one] => name(one),
        [one, two] => format!("{} and {}", name(one), name(two)),
        [one, two, rest @ ..] => format!("{}, {} and {} more", name(one), name(two), rest.len()),
    }
}

/// What `Create PR` asks the agent, after Claude's own: commit, push, open
/// the pull request with `gh pr create` (on `base` when origin has it) and
/// report its URL — or, when one already exists, push to it and report
/// that one.
pub(super) fn create_pr_prompt(branch: Option<&str>, base: Option<&str>) -> String {
    let mut prompt = String::from(
        "Create a pull request for the changes in this session.\n\n\
         1. Check for uncommitted changes. If any exist, stage and commit them with a \
         message that describes what changed and why.\n\
         2. Push the branch to the remote.\n\
         3. Open the PR with `gh pr create`. When a base branch is named below and it \
         exists on origin (`git ls-remote --heads origin <base>`), pass it with `--base`; \
         otherwise leave `--base` off and let gh infer it. Write a title that summarizes \
         the change and a body that covers what changed, why, and anything a reviewer \
         should know. If the repo has a PR template, follow it.\n\
         4. Report the PR URL when done.\n\n\
         If a PR already exists for this branch, push any new commits and report its URL \
         instead of creating a duplicate.",
    );
    let target: Vec<String> = [("Branch", branch), ("Base branch", base)]
        .into_iter()
        .filter_map(|(key, value)| Some(format!("{key}: {}", value?)))
        .collect();
    if !target.is_empty() {
        prompt.push_str("\n\n");
        prompt.push_str(&target.join("\n"));
    }
    prompt
}

/// The pull request's row: its state's glyph and ink, its title over its
/// number and how its checks stand (`#566 · checks failing`, the words in
/// `DANGER` when they fail); a press opens it as a Surface of the Panel.
fn pr_row(thread: ThreadKey, pr: &PullRequest, cx: &mut Context<OverviewView>) -> gpui::component::button::Button {
    use ferrite_ui::theme::*;
    let tone = PrTone::of_reading(pr.state, pr.draft);
    let number = format!("#{}", pr.number);
    let (checks, ink) = match pr.checks {
        Some(CheckState::Passing) => ("checks passing", TEXT_3),
        Some(CheckState::Failing) => ("checks failing", DANGER),
        Some(CheckState::Pending) => ("checks running", TEXT_3),
        Some(CheckState::Skipped) => ("checks skipped", TEXT_3),
        None => ("", TEXT_3),
    };
    group_row(
        "panel-pr",
        Some(Mark::Icon(tone.glyph(), tone.ink())),
        pr.title.clone().unwrap_or_else(|| number.clone()),
        super::sections::lead_then_word(&number, checks, ink),
        cx,
    )
    .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| cx.emit(OverviewEvent::OpenPr(thread))))
}

#[cfg(test)]
mod tests {
    use super::{create_pr_prompt, file_names};

    /// `Create PR` names the branch and its base when it knows them, and
    /// says nothing of either when it does not.
    #[test]
    fn the_create_pr_prompt_names_its_target() {
        let prompt = create_pr_prompt(Some("fix-nav"), Some("main"));
        assert!(prompt.starts_with("Create a pull request for the changes in this session."));
        assert!(prompt.contains("`gh pr create`"));
        assert!(prompt.ends_with("\n\nBranch: fix-nav\nBase branch: main"));
        let bare = create_pr_prompt(None, None);
        assert!(bare.ends_with("instead of creating a duplicate."));
    }

    /// The row names the first files and counts the rest.
    #[test]
    fn the_changes_row_names_two_files_then_counts() {
        let file = |path: &str| ferrite_core::docview::FileChange {
            path: path.into(),
            added: 1,
            removed: 1,
        };
        assert_eq!(file_names(&[file("crates/ui/theme.rs")]), "theme.rs");
        assert_eq!(file_names(&[file("a/theme.rs"), file("b/card.rs")]), "theme.rs and card.rs");
        let nine: Vec<_> = (0..9).map(|n| file(&format!("f{n}.rs"))).collect();
        assert_eq!(file_names(&nine), "f0.rs, f1.rs and 7 more");
    }
}
