//! The Overview's groups, what needs the operator first (ADR 0039):
//!
//! - **Changes**: what the Thread edited and its pull request (`changes`).
//! - **Servers**: what its agent has listening (`servers`).
//! - **Background tasks**: the work it left running, each with its Stop
//!   (`background`).
//! - **MCP servers**: one line, counting those that need the operator; a
//!   press lists them.
//!
//! Each is left out with nothing to say, and with none of them one line
//! says so. The machine, folder, branch and context are the details
//! card's.

use super::overview::{OverviewInputs, OverviewView};
use super::*;
use ferrite_core::{McpServer, McpStatus};
use ferrite_ui::group::{groups, line_row};
use ferrite_ui::status_mark::Mark;
use ferrite_ui::theme::*;

impl OverviewView {
    /// The groups (see the module doc).
    pub(super) fn sections(&mut self, inputs: OverviewInputs, cx: &mut Context<Self>) -> AnyElement {
        let groups_shown: Vec<Div> = [
            self.changes_section(&inputs, cx),
            self.servers_section(inputs.thread, inputs.elsewhere, cx),
            inputs.background,
            self.mcp_section(inputs.thread, inputs.mcp_servers, cx),
        ]
        .into_iter()
        .flatten()
        .collect();
        let empty = groups_shown.is_empty().then(|| {
            div()
                .debug_selector(|| "panel-overview-empty".into())
                .p(px(S4))
                .text_size(px(T_MD))
                .text_color(rgb(TEXT_3))
                .child("No changes yet")
        });
        groups()
            .debug_selector(|| "panel-sections".into())
            .children(groups_shown)
            .children(empty)
            .into_any_element()
    }

    /// The MCP servers' one line, and each under it once pressed.
    fn mcp_section(&self, thread: ThreadKey, servers: &[McpServer], cx: &mut Context<Self>) -> Option<Div> {
        if servers.is_empty() {
            return None;
        }
        let open = self.mcp_open.contains(&thread);
        let of = |status| servers.iter().filter(|server| server.status == status).count();
        let troubled = [(of(McpStatus::NeedsAuth), "need auth", WARN), (of(McpStatus::Failed), words::FAILED, DANGER)]
            .into_iter()
            .filter(|(count, ..)| *count > 0)
            .map(|(count, word, ink)| {
                let word = if count == 1 && word == "need auth" { "needs auth" } else { word };
                div().text_color(rgb(ink)).child(format!("{count} {word}"))
            });
        let end = div()
            .flex()
            .items_center()
            .gap(px(S4))
            .children(troubled)
            .child(icons::icon(if open { icons::CHEVRON_DOWN } else { icons::CHEVRON_RIGHT }, ICON_SM, TEXT_3));
        let count = servers.len();
        let title = format!("{count} MCP server{}", if count == 1 { "" } else { "s" });
        let line = line_row("panel-mcp", Some(Mark::Icon(icons::SERVER, TEXT_3)), title, end, cx)
            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                if !view.mcp_open.remove(&thread) {
                    view.mcp_open.insert(thread);
                }
                cx.notify();
            }));
        let each = servers.iter().filter(|_| open).enumerate().map(|(at, server)| {
            let (word, ink) = match server.status {
                McpStatus::Connected => ("", TEXT_3),
                McpStatus::Connecting => ("connecting", TEXT_3),
                McpStatus::NeedsAuth => ("needs auth", WARN),
                McpStatus::Failed => (words::FAILED, DANGER),
                McpStatus::Disabled => ("off", TEXT_3),
                McpStatus::Unknown => ("", TEXT_3),
            };
            let selector = format!("panel-mcp-{at}");
            div()
                .debug_selector(move || selector.clone())
                .flex()
                .items_center()
                .gap(px(S4))
                .h(px(ROW))
                .pl(px(S4 + ICON + S4))
                .pr(px(S4))
                .text_size(px(T_MD))
                .child(div().flex_1().min_w_0().truncate().text_color(rgb(TEXT_2)).child(server.name.clone()))
                .child(div().flex_shrink_0().text_size(px(T_SM)).text_color(rgb(ink)).child(word))
        });
        Some(div().flex().flex_col().child(line).children(each))
    }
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
