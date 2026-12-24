use ferrite_core::settings::ContextCardItem as Item;
use ferrite_pane::cell::DetailsOpen;
use ferrite_pane::details::content::{pr_state_word, Action, Content, ContextUse, Line, Row};
use ferrite_pane::details::lineage::Lineage;
use ferrite_ui::icons;

use super::*;

impl CockpitView {
    /// The card's groups for `thread` while its Pane shows `subject`, each
    /// one its menu hides left out.
    pub(in crate::cockpit) fn details_content(
        &self,
        thread: ThreadKey,
        subject: &ferrite_core::activity::Subject,
        previous_pages: usize,
        cx: &gpui::App,
    ) -> Content {
        let shown = |item| self.prefs.settings.context_card_preferences.visible(item);
        let open = self.cockpit.read(cx).thread(thread);
        Content {
            environment: shown(Item::Environment).then(|| self.details_environment(thread, cx)),
            branch: shown(Item::Branch).then(|| self.details_branch(thread)).flatten(),
            changes: shown(Item::Changes).then(|| self.details_changes(thread, cx)).flatten(),
            lineage: open
                .filter(|_| shown(Item::Lineage))
                .map_or_else(Lineage::default, |open| {
                    let facts = self.facts.get(thread);
                    let nothing = Default::default();
                    super::lineage::lineage(
                        open.activity(),
                        |subject, call| open.timing(subject, call),
                        subject,
                        &self.facts.name(thread),
                        super::lineage::Elsewhere {
                            delegating: facts.map_or(&nothing, |facts| &facts.delegating),
                            delegated_from: facts
                                .and_then(|facts| facts.delegated_from.as_ref())
                                .map(|from| self.delegator(from, cx)),
                            serving: |server: &ferrite_core::server::ServerId| {
                                self.serving(server, cx)
                            },
                        },
                    )
                }),
            context: open
                .filter(|_| shown(Item::Context))
                .and_then(|open| {
                    let transcript = open.transcript();
                    let usage = transcript.usage()?;
                    let details = transcript.context_details();
                    Some(ContextUse {
                        tokens: usage.total_tokens,
                        window: pane::context_window(
                            usage.context_window,
                            details.map_or(&[][..], |details| &details.categories),
                        ),
                    })
                }),
            load: shown(Item::Load),
            previous_pages,
        }
    }

    /// Environment: the machine (`This computer`, else the linked one by
    /// its name) over the checkout's folder, which a press on this
    /// computer shows in the file manager.
    fn details_environment(&self, thread: ThreadKey, cx: &gpui::App) -> Row {
        let bridge = self.cockpit.read(cx).bridge(thread.machine());
        let path = self.thread_path(thread, cx);
        Row {
            glyph: icons::machine(bridge.is_none()),
            line: Line::Words(bridge.map_or_else(
                || "This computer".to_string(),
                |machine| machine.name().to_string(),
            )),
            under: path.as_ref().map(|path| {
                path.file_name().map_or_else(
                    || path.to_string_lossy().into_owned(),
                    |name| name.to_string_lossy().into_owned(),
                )
            }),
            action: path.filter(|_| bridge.is_none()).map(Action::Reveal),
        }
    }

    /// Branch: its name over its pull request (`#566 · Open`), which a
    /// press opens in the Panel, or with none the branch it came from
    /// (`from main`).
    fn details_branch(&self, thread: ThreadKey) -> Option<Row> {
        let branch = self.thread_branch(thread)?;
        let pr = self.facts.pr(thread);
        let base = self
            .facts
            .get(thread)
            .and_then(|facts| facts.default_branch.as_ref())
            .filter(|base| **base != branch);
        Some(Row {
            glyph: icons::BRANCH,
            line: Line::Words(branch.to_string()),
            under: match pr {
                Some(pr) => Some(format!("#{} \u{b7} {}", pr.number, pr_state_word(pr))),
                None => base.map(|base| format!("from {base}")),
            },
            action: pr.map(|pr| Action::Surface(DetailsOpen::PullRequest(pr.number))),
        })
    }

    /// Changes: the lines the checkout's work adds and removes over what
    /// they count against (`Uncommitted`, `vs origin/main`), which a press
    /// opens in the Panel's Changes.
    fn details_changes(&self, thread: ThreadKey, cx: &gpui::App) -> Option<Row> {
        use ferrite_core::checkout::DiffBase;
        let diff = self.facts.get(thread)?.work.as_ref()?;
        Some(Row {
            glyph: icons::DIFF,
            line: Line::Tally {
                added: diff.added as usize,
                removed: diff.removed as usize,
            },
            under: Some(match &diff.against {
                DiffBase::Branch(base) => format!("vs {base}"),
                DiffBase::Uncommitted => "Uncommitted".to_string(),
            }),
            action: self
                .opener_unavailable(thread, panel::Opener::Changes, cx)
                .is_none()
                .then_some(Action::Surface(DetailsOpen::Changes)),
        })
    }
}
