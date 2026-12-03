//! The transcript's right-click menus, as Claude's (`claude/rc-answer-text.png`,
//! `claude/rc-prompt.png`), and an answer's `⋯`, which opens the answer's own:
//!
//! - **an answer:** Copy message, Copy message as Markdown │ Attach message
//!   as context, Pin as chapter;
//! - **a prompt:** Copy message, Copy message as Markdown │ Attach message
//!   as context;
//! - **a link** (a press that landed on one): where it opens (an address in
//!   the integrated or the system browser, a file in its place), Copy, and
//!   for a file's path, Open in Files. What has no address says why.
//!
//! Every row is the same face (the UI font, no shortcut glyphs). The menu
//! opens in one frame and a right-click on a message clears the selection,
//! as Claude's. Attach is a Reply card in the Composer's tray, so it is
//! offered only where the Pane has a Composer
//! (`TranscriptPresentation::quotes`).
//!
//! Pin as chapter marks the answer in this transcript only: the minimum
//! behind the row until chapters have somewhere to be listed.

use ferrite_core::transcript::BlockId;
use gpui::prelude::*;
use gpui::{px, AnyElement, ClipboardItem, Context, MouseButton, Pixels, Point, SharedString};

use super::{TranscriptEvent, TranscriptView};
use crate::link_target::{LinkTarget, Open};
use ferrite_core::replies::Reply;
use ferrite_ui::{menu, theme};

/// What the menu is on.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Target {
    /// An answer, by its last block.
    Answer { last: BlockId },
    /// A sent prompt.
    Prompt { block: BlockId },
    /// A link, by the destination it resolves to.
    Link(LinkTarget),
}

/// The menu while it is open: what it acts on and where it hangs.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct MessageMenu {
    pub(super) target: Target,
    /// The message as plain words, as Copy copies it.
    pub(super) plain: String,
    /// The message's Markdown, as Copy as Markdown and Attach take it.
    pub(super) markdown: String,
    pub(super) at: Point<Pixels>,
}

/// One row of a menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Verb {
    Copy,
    CopyMarkdown,
    Attach,
    Pin,
    Unpin,
    /// Open a link in the door `Open` names.
    OpenLink(Open),
    CopyLink,
    CopyPath,
    OpenInFiles,
}

impl Verb {
    fn label(self) -> &'static str {
        match self {
            Verb::Copy => "Copy message",
            Verb::CopyMarkdown => "Copy message as Markdown",
            Verb::Attach => "Attach message as context",
            Verb::Pin => "Pin as chapter",
            Verb::Unpin => "Unpin chapter",
            Verb::OpenLink(Open::Primary) => "Open",
            Verb::OpenLink(Open::Integrated) => "Open in integrated browser",
            Verb::OpenLink(Open::System) => "Open in system browser",
            Verb::CopyLink => "Copy link address",
            Verb::CopyPath => "Copy path",
            Verb::OpenInFiles => "Open in Files",
        }
    }
}

/// A row: its verb, and why it cannot be pressed now when it cannot.
type Row = (Verb, Option<SharedString>);

impl TranscriptView {
    /// A menu's rows, `None` a rule between groups: a message's in one
    /// group (the prototype's `msg` menu), a link's opens before its copy.
    pub(super) fn menu_rows(&self, menu: &MessageMenu) -> Vec<Option<Row>> {
        let attach = self.input.presentation.quotes.then(|| {
            let too_long = crate::quote::too_long(&menu.markdown);
            (
                Verb::Attach,
                too_long.then(|| SharedString::from(crate::quote::TOO_LONG_TO_ATTACH)),
            )
        });
        let copies = [Some((Verb::Copy, None)), Some((Verb::CopyMarkdown, None))];
        let group = |rows: Vec<Option<Row>>| rows.into_iter().flatten().collect::<Vec<_>>();
        let mut groups: Vec<Vec<Option<Row>>> = Vec::new();
        match &menu.target {
            Target::Answer { last } => {
                let pin = if self.pinned.contains(last) {
                    Verb::Unpin
                } else {
                    Verb::Pin
                };
                groups.push(copies.into_iter().chain([attach, Some((pin, None))]).collect());
            }
            Target::Prompt { .. } => {
                groups.push(copies.into_iter().chain([attach]).collect());
            }
            Target::Link(target) => {
                let unavailable = target.address().err();
                let row = |verb| Some((verb, unavailable.clone()));
                let (opens, copy) = match target {
                    LinkTarget::External(_) => (
                        vec![row(Verb::OpenLink(Open::Integrated)), row(Verb::OpenLink(Open::System))],
                        Verb::CopyLink,
                    ),
                    LinkTarget::RepoPullRequest { .. } => (
                        vec![
                            row(Verb::OpenLink(Open::Primary)),
                            row(Verb::OpenLink(Open::Integrated)),
                            row(Verb::OpenLink(Open::System)),
                        ],
                        Verb::CopyLink,
                    ),
                    LinkTarget::File(_) => (vec![row(Verb::OpenLink(Open::Primary))], Verb::CopyPath),
                    _ => (vec![row(Verb::OpenLink(Open::Primary))], Verb::CopyLink),
                };
                groups.push(opens.into_iter().chain([row(copy)]).collect());
                if matches!(target, LinkTarget::File(_)) {
                    groups.push(vec![Some((Verb::OpenInFiles, None))]);
                }
            }
        }
        let mut rows = Vec::new();
        for rows_of in groups {
            let rows_of = group(rows_of);
            if rows_of.is_empty() {
                continue;
            }
            if !rows.is_empty() {
                rows.push(None);
            }
            rows.extend(rows_of.into_iter().map(Some));
        }
        rows
    }

    pub(super) fn open_message_menu(&mut self, menu: MessageMenu, cx: &mut Context<Self>) {
        self.message_menu = Some(menu);
        cx.notify();
    }

    /// Close the menu this transcript holds open, a message's or a link's:
    /// something came up over the board.
    pub fn close_menus(&mut self, cx: &mut Context<Self>) {
        if self.message_menu.take().is_some() {
            cx.notify();
        }
    }

    fn run_verb(&mut self, menu: &MessageMenu, verb: Verb, window: &mut gpui::Window, cx: &mut Context<Self>) {
        let copy = |text: &str, cx: &mut Context<Self>| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()))
        };
        match (verb, &menu.target) {
            (Verb::Copy, _) => copy(&menu.plain, cx),
            (Verb::CopyMarkdown, _) => copy(&menu.markdown, cx),
            (Verb::Attach, _) => {
                if let Some(passage) = crate::quote::passage(&menu.markdown) {
                    let block = match &menu.target {
                        Target::Answer { last } => Some(*last),
                        Target::Prompt { block } => Some(*block),
                        Target::Link(_) => None,
                    };
                    cx.emit(TranscriptEvent::Reply(Reply::new(passage, ""), block, None));
                }
            }
            (Verb::Pin, Target::Answer { last }) => {
                self.pinned.insert(*last);
            }
            (Verb::Unpin, Target::Answer { last }) => {
                self.pinned.remove(last);
            }
            (Verb::OpenLink(how), Target::Link(target)) => {
                if !target.open(how, Some(&self.input.body.preview), window, cx) {
                    if let LinkTarget::RepoPullRequest { number, url } = target {
                        cx.emit(TranscriptEvent::OpenPullRequest {
                            number: *number,
                            url: url.clone(),
                        });
                    }
                }
            }
            (Verb::CopyLink | Verb::CopyPath, Target::Link(target)) => {
                if let Ok(address) = target.address() {
                    copy(&address, cx);
                }
            }
            (Verb::OpenInFiles, Target::Link(LinkTarget::File(file))) => {
                cx.emit(TranscriptEvent::OpenReader {
                    path: file.path.clone(),
                    line: file.location.as_deref().and_then(crate::file_links::location_line),
                })
            }
            _ => {}
        }
    }

    /// The open menu, hung at the press that opened it.
    pub(super) fn message_menu_float(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let open = self.message_menu.clone()?;
        // A message's menu is the prototype's `msg` float, its rows
        // `MENU_ROWS_W` wide; a link's is as wide as its verbs.
        let message = !matches!(open.target, Target::Link(_));
        let mut shell = menu::shell()
            .when(message, |shell| {
                shell.w(px(theme::MENU_ROWS_W + 2. * theme::S2))
            })
            .debug_selector(|| "answer-menu".into())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|view, _: &gpui::MouseDownEvent, _, cx| {
                view.message_menu = None;
                cx.notify();
            }));
        for (index, row) in self.menu_rows(&open).into_iter().enumerate() {
            let Some((verb, why)) = row else {
                shell = shell.child(menu::rule());
                continue;
            };
            let mut item = menu::Item::new(verb.label());
            item.disabled = why.is_some();
            item.note = why;
            let mut row = menu::item_row(("answer-menu-row", index), &item, false, false)
                .debug_selector(move || format!("answer-menu-row-{index}"));
            if !item.disabled {
                let menu = open.clone();
                row = row.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |view, _: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        view.message_menu = None;
                        view.run_verb(&menu, verb, window, cx);
                        cx.notify();
                    }),
                );
            }
            shell = shell.child(row);
        }
        Some(hang_menu("answer-menu-in", open.at, shell))
    }

    /// The answer row `row`'s menu: its `last` block and `markdown`.
    pub(super) fn answer_menu(
        &self,
        row: &super::rows::RowId,
        last: BlockId,
        markdown: String,
        at: Point<Pixels>,
    ) -> MessageMenu {
        let plain = self
            .rows
            .rows()
            .iter()
            .find(|candidate| candidate.id() == row)
            .map(|row| ferrite_core::transcript::plain_text(row.blocks()))
            .unwrap_or_default();
        MessageMenu {
            target: Target::Answer { last },
            plain,
            markdown,
            at,
        }
    }

    /// A right-click on a message (`menu` its menu): the selection clears,
    /// and the menu opens where the press was — a link's, instead, when
    /// the press landed on one in the message.
    pub(super) fn right_click_message(
        &mut self,
        mut menu: MessageMenu,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) {
        gpui::base::TextSelection::clear(window, cx);
        if let Some(url) = gpui::base::text::pressed_link(cx) {
            menu.target = Target::Link(LinkTarget::resolve(
                &url,
                self.input.presentation.workspace.as_deref(),
            ));
        }
        self.open_message_menu(menu, cx);
    }
}

/// The answer's `⋯`'s tooltip, Claude's.
pub(super) const MORE_LABEL: &str = "Message actions";

/// A message's menu, its top left corner at `at` (the right press that
/// opened it, or under its `⋯`), kept inside the window, over everything
/// after it.
fn hang_menu(id: &'static str, at: gpui::Point<gpui::Pixels>, shell: gpui::Div) -> AnyElement {
    gpui::deferred(
        gpui::anchored()
            .anchor(gpui::Anchor::TopLeft)
            .position(at)
            .snap_to_window_with_margin(px(theme::WINDOW_PAD))
            .child(ferrite_ui::motion::float_in(
                ferrite_ui::motion::MENU,
                id,
                shell,
                ferrite_ui::motion::Opens::Down,
            )),
    )
    .with_priority(ferrite_ui::layer::MENU)
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rows_name_claudes_verbs() {
        assert_eq!(
            [
                Verb::Copy,
                Verb::CopyMarkdown,
                Verb::Attach,
                Verb::Pin
            ]
            .map(Verb::label),
            [
                "Copy message",
                "Copy message as Markdown",
                "Attach message as context",
                "Pin as chapter"
            ]
        );
    }
}
