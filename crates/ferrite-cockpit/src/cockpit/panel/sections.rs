//! The Overview's groups, the prototype's: what a Thread works with, top to
//! bottom, each a `ferrite_ui::group` of rows.
//!
//! - **Environment**: the machine it runs on, over its folder and branch; a
//!   press shows the folder in the system's file browser.
//! - **Context**: how full its context window is, over a meter; left out
//!   until the provider reports it. The Composer's ring reads plan usage.
//! - **Connectors**: each MCP server and how it stands; left out with none.
//! - **Changes**: what it edited and its pull request (`changes`); left out
//!   with neither.
//! - **Background tasks**, last: the work it left running (`background`).

use super::overview::{OverviewInputs, OverviewView};
use super::*;
use ferrite_core::{McpServer, McpStatus};
use gpui::App;
use ferrite_ui::components::Tip as _;
use ferrite_ui::group::{group, group_row, groups};
use ferrite_ui::status_mark::Mark;

impl OverviewView {
    /// The groups (see the module doc).
    pub(super) fn sections(&mut self, inputs: OverviewInputs, cx: &mut Context<Self>) -> AnyElement {
        let mut list = groups()
            .debug_selector(|| "panel-sections".into())
            .child(environment(&inputs, cx));
        if let Some(usage) = inputs.usage {
            list = list.child(
                group("panel-context", "Context", None).child(
                    div()
                        .px(px(ferrite_ui::theme::S4))
                        .pb(px(ferrite_ui::theme::S2))
                        .child(pane::context_reading(usage, inputs.context_details))
                        .children(inputs.session_error.clone().map(|error| {
                            pane::card_error(error).id("session-control-error")
                        })),
                ),
            );
        }
        if !inputs.servers.is_empty() {
            list = list.child(connectors(inputs.servers, cx));
        }
        list.children(self.changes_section(&inputs, cx))
            .children(inputs.background)
            .into_any_element()
    }
}

/// Environment: the machine, its folder and branch under it.
fn environment(inputs: &OverviewInputs, cx: &App) -> Div {
    let folder = inputs.folder.clone();
    let place = [
        folder
            .as_deref()
            .and_then(std::path::Path::file_name)
            .map(|name| name.to_string_lossy().into_owned()),
        inputs.branch.as_ref().map(ToString::to_string),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" \u{b7} ");
    let mark = Mark::Icon(icons::machine(inputs.on_this_computer), ferrite_ui::theme::TEXT_3);
    let row = group_row("panel-environment-machine", Some(mark), inputs.machine.clone(), place, cx);
    let row = match folder {
        Some(cwd) => row
            .tip("Show in its folder")
            .on_click(move |_, window, cx| ferrite_pane::preview::open_original(&cwd, window, cx)),
        None => row,
    };
    group("panel-environment", "Environment", None).child(row)
}

/// Connectors: each MCP server, `MCP · connected` under its name; the
/// word coloured only when it needs the operator (`needs auth`) or failed.
fn connectors(servers: &[McpServer], cx: &App) -> Div {
    use ferrite_ui::theme::*;
    group("panel-connectors", "Connectors", None).children(servers.iter().enumerate().map(|(index, server)| {
        let (word, ink) = match server.status {
            McpStatus::Connected => ("connected", TEXT_3),
            McpStatus::Connecting => ("connecting", TEXT_3),
            McpStatus::NeedsAuth => ("needs auth", WARN),
            McpStatus::Failed => (words::FAILED, DANGER),
            McpStatus::Disabled => ("off", TEXT_3),
            McpStatus::Unknown => ("", TEXT_3),
        };
        group_row(
            ("panel-connector", index),
            Some(Mark::Icon(icons::SERVER, TEXT_3)),
            server.name.clone(),
            lead_then_word("MCP", word, ink),
            cx,
        )
    }))
}

/// `lead · word`, the word in `ink` (a row's second line); `lead` alone
/// with no word.
pub(super) fn lead_then_word(lead: &str, word: &str, ink: u32) -> gpui::StyledText {
    if word.is_empty() {
        return gpui::StyledText::new(SharedString::from(lead.to_string()));
    }
    let text = format!("{lead} \u{b7} {word}");
    let at = text.len() - word.len();
    let highlight = gpui::HighlightStyle {
        color: Some(rgb(ink).into()),
        ..Default::default()
    };
    gpui::StyledText::new(SharedString::from(text.clone())).with_highlights(vec![(at..text.len(), highlight)])
}
