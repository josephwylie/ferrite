//! The side chat (Claude's, `claude/sidechat-open.png`): quick questions
//! about a Thread that leave it as it is. Each conversation is a Surface of
//! the Thread's Panel (ADR 0039), one tab per fork: the Panel's `+` menu
//! (Side chat, S) opens one beside the Thread, which reflows narrower.
//! Closing the tab keeps the chat; Delete ends it.
//!
//! A tab's conversation is a fork of the Thread (`Cockpit::fork`, the
//! whole of it): the agent's own context, none of the Thread's state. The
//! fork is a Thread of the engine that is never in the roster, so the nav,
//! the board, focus cycling and the layout do not know it. The window
//! gives it a Pane of its own, drawn here as the board draws the
//! Thread's: its cell (`CellSlot`), the same transcript, requests and
//! Composer. The fork carries the Thread's history, which its Pane does
//! not show: only what follows it (`Fork::began`, read once the window
//! holds the fork's history; a fork on another machine streams only while
//! its tab is drawn).
//!
//! A chat outlives the window: `saved` is what `panel.json` keeps of a
//! Thread's, and `restore` takes it back.
//!
//! Until then the tab says it is starting, over its Composer: what is
//! typed there is on the Pane's line once the Pane stands. The row under
//! the Panel's tabs holds Bring back and Delete. Bring back puts the side
//! chat's latest run into the main Thread's next message, quoted in its
//! composer, once the main Thread is idle and the side chat holds a
//! finished reply (each reason its tooltip, the words dim till then);
//! Delete ends the chat after a second press when deletes are confirmed.
//!
//! This view owns the chats, each chat's tabs and Composers, and which tab
//! waits on each fork. It draws from `SideChatInputs`, which the window
//! computes from the forks its tabs hold (`Source`, ADR 0041), and says
//! what it asks of the window as a `SideChatEvent`. Asking for a fork,
//! binding it, its Pane and retiring it are the window's.

use std::collections::HashMap;

use ferrite_core::transcript::{Block, Body};
use ferrite_core::{Rehold, ThreadId, ThreadKey};
use ferrite_pane::cell::CellSlot;
use ferrite_pane::composer::Composer;
use ferrite_ui::source::Source;
use gpui::prelude::*;
use gpui::{
    div, px, rgb, AnyElement, ClickEvent, Context, Div, Entity, EventEmitter, Focusable as _, MouseButton,
    SharedString, Window,
};

/// Where a side chat begins in its fork's transcript: past the last prompt
/// of the Thread's, named by its stamp and how many before it share that
/// stamp. Not a count of blocks: a long transcript drops its oldest, and one
/// read back from its log may hold fewer.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Began {
    sent_at: Option<String>,
    same: usize,
}

impl Began {
    /// A side chat that begins after all of `blocks`.
    pub fn after(blocks: &[Block]) -> Self {
        let sent_at = blocks.iter().rev().filter(|block| is_prompt(block)).find_map(|block| block.sent_at.clone());
        let same = blocks.iter().filter(|block| is_prompt(block) && block.sent_at == sent_at).count();
        Self { sent_at, same }
    }

    /// How many of `blocks` are the Thread's: all of them until the side
    /// chat is first asked something.
    pub fn inherited(&self, blocks: &[Block]) -> usize {
        let last = match &self.sent_at {
            None => None,
            stamp => {
                let mut same = blocks.iter().enumerate().filter(|(_, block)| is_prompt(block) && block.sent_at == *stamp);
                same.by_ref().take(self.same).last()
            }
        };
        let from = last.map_or(0, |(at, _)| at + 1);
        blocks[from..].iter().position(is_prompt).map_or(blocks.len(), |at| from + at)
    }
}

fn is_prompt(block: &Block) -> bool {
    matches!(block.body, Body::Prompt(_))
}

/// A side chat as `panel.json` keeps it, on its Thread's Panel.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SavedSideChat {
    pub tab: u64,
    /// Which of the Thread's it was: `Side chat 2`.
    number: usize,
    /// Its fork, a Thread of the same machine.
    fork: ThreadId,
    began: Began,
}

/// A tab's fork, as the Cockpit reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fork {
    pub thread: ThreadKey,
    /// Where what the tab shows begins, past the Thread's own history. None
    /// until the window holds the fork's, and the fork has no Pane yet:
    /// another machine streams the fork only once its tab draws it (F-A2).
    pub began: Option<Began>,
}

struct Tab {
    id: u64,
    /// Which of the Thread's it is, which names it: `Side chat 2`.
    number: usize,
    /// The chat's Composer, typed in before its fork has a Pane, which
    /// then takes it.
    composer: Entity<Composer>,
    fork: Option<Fork>,
    /// Why the agent would not fork, or its fork would not come back.
    refused: Option<SharedString>,
    /// Its fork, parked when its Server restarted, was asked back.
    reviving: bool,
}

impl Tab {
    fn title(&self) -> SharedString {
        match self.number {
            1 => "Side chat".into(),
            number => format!("Side chat {number}").into(),
        }
    }
}

/// One Thread's side chats, their tabs shown or closed.
#[derive(Default)]
struct Chat {
    tabs: Vec<Tab>,
    /// Tabs ever made, which numbers the next.
    made: usize,
}

/// Every Thread's side chats, and the forks still on their way.
pub struct SideChatView {
    inputs: Source<SideChatInputs, Forks>,
    chats: HashMap<ThreadKey, Chat>,
    /// The tab waiting on each Thread's fork, kept when the chat is
    /// deleted so the fork is retired when it lands. One per Thread: the
    /// engine makes one fork of a Thread at a time, so a newer ask
    /// replaces one that failed and never landed.
    asked: HashMap<ThreadKey, u64>,
    next_tab: u64,
    /// The side chat whose Delete waits for its second press.
    trash_armed: Option<(ThreadKey, u64)>,
}

/// What the side chat draws from, as the Cockpit has it this frame.
pub struct SideChatInputs {
    /// The Thread whose Panel shows a side chat, and the tab it shows.
    pub owner: ThreadKey,
    pub tab: u64,
    /// The cell of the fork's Pane, once it has one.
    pub cell: Option<CellSlot>,
    /// Why Bring back cannot run now, or None.
    pub blocked: Option<&'static str>,
    pub confirm_delete: bool,
}

/// The fork each Thread's tab holds: what the side chat asks the
/// window about, since its Pane and whether Bring back can run are the
/// window's to read.
#[derive(Default)]
pub struct Forks(HashMap<(ThreadKey, u64), Fork>);

impl Forks {
    pub fn of(&self, owner: ThreadKey, tab: u64) -> Option<&Fork> {
        self.0.get(&(owner, tab))
    }
}

/// What the side chat asks of the window.
pub enum SideChatEvent {
    /// A press on a chat whose fork has no Pane yet: its Composer takes
    /// the keys.
    Pressed { owner: ThreadKey },
    /// Bring back: the fork's latest run into the main Thread's next
    /// message.
    BringBack { owner: ThreadKey, fork: Fork },
    /// Delete, pressed for the last time: the chat and its fork go.
    Trash { owner: ThreadKey, tab: u64 },
}

impl EventEmitter<SideChatEvent> for SideChatView {}

impl SideChatView {
    pub fn new(inputs: Source<SideChatInputs, Forks>) -> Self {
        Self {
            inputs,
            chats: HashMap::new(),
            asked: HashMap::new(),
            next_tab: 0,
            trash_armed: None,
        }
    }

    /// Every tab's fork, with the Thread and the tab it is in.
    fn bound(&self) -> impl Iterator<Item = (ThreadKey, &Tab, &Fork)> {
        self.chats
            .iter()
            .flat_map(|(owner, chat)| chat.tabs.iter().filter_map(|tab| Some((*owner, tab, tab.fork.as_ref()?))))
    }

    /// Every fork a tab holds.
    pub fn forks_held(&self) -> impl Iterator<Item = ThreadKey> + '_ {
        self.bound().map(|(_, _, fork)| fork.thread)
    }

    /// The forks known where they begin, each to have a Pane.
    pub fn settled(&self) -> Vec<ThreadKey> {
        let settled = self.bound().filter(|(_, _, fork)| fork.began.is_some());
        let mut settled: Vec<_> = settled.map(|(_, tab, fork)| (tab.id, fork.thread)).collect();
        settled.sort();
        settled.into_iter().map(|(_, thread)| thread).collect()
    }

    /// Whether `thread` is a tab's fork: no nav row or palette entry of
    /// its own, and never on the board.
    pub fn owns(&self, thread: ThreadKey) -> bool {
        self.forks_held().any(|fork| fork == thread)
    }

    /// Where the side chat begins in `thread`, a tab's fork.
    pub fn began(&self, thread: ThreadKey) -> Option<&Began> {
        self.bound().find(|(_, _, fork)| fork.thread == thread)?.2.began.as_ref()
    }

    /// The Thread whose side chat `thread` is a fork of, and the tab that
    /// holds it.
    pub fn tab_of(&self, thread: ThreadKey) -> Option<(ThreadKey, u64)> {
        self.bound()
            .find(|(_, _, fork)| fork.thread == thread)
            .map(|(owner, tab, _)| (owner, tab.id))
    }

    /// The Composer of the chat `fork` holds, for its Pane.
    pub fn composer_of(&self, fork: ThreadKey) -> Option<Entity<Composer>> {
        let (_, tab, _) = self.bound().find(|(_, _, bound)| bound.thread == fork)?;
        Some(tab.composer.clone())
    }

    /// Side chat `id`'s Composer: none for one the agent refused.
    pub fn composer(&self, owner: ThreadKey, id: u64) -> Option<Entity<Composer>> {
        let tab = self.tab(owner, id).filter(|tab| tab.refused.is_none())?;
        Some(tab.composer.clone())
    }

    /// `owner`'s side chats, oldest first, their tabs shown or closed.
    pub fn tabs(&self, owner: ThreadKey) -> Vec<u64> {
        let chat = self.chats.get(&owner);
        chat.map_or_else(Vec::new, |chat| chat.tabs.iter().map(|tab| tab.id).collect())
    }

    fn tab(&self, owner: ThreadKey, id: u64) -> Option<&Tab> {
        self.chats.get(&owner)?.tabs.iter().find(|tab| tab.id == id)
    }

    /// The fork each tab holds: what the view asks the window about.
    fn forks(&self) -> Forks {
        Forks(self.bound().map(|(owner, tab, fork)| ((owner, tab.id), fork.clone())).collect())
    }

    fn tab_mut(&mut self, owner: ThreadKey, id: u64) -> Option<&mut Tab> {
        self.chats.get_mut(&owner)?.tabs.iter_mut().find(|tab| tab.id == id)
    }

    /// Side chat `id`'s fork, once the agent has made it.
    pub fn fork(&self, owner: ThreadKey, id: u64) -> Option<Fork> {
        self.tab(owner, id)?.fork.clone()
    }

    /// Side chat `id`'s title, for its tab.
    pub fn title(&self, owner: ThreadKey, id: u64) -> SharedString {
        self.tab(owner, id)
            .map_or_else(|| "Side chat".into(), Tab::title)
    }

    /// One more side chat, empty, for `owner`. `asked` is whether the
    /// agent was asked for its fork, or why it could not be.
    pub fn open(
        &mut self,
        owner: ThreadKey,
        asked: Result<(), SharedString>,
        cx: &mut Context<Self>,
    ) -> u64 {
        let id = self.push_tab(owner, asked.clone().err(), cx);
        if asked.is_ok() {
            self.asked.insert(owner, id);
        }
        id
    }

    /// The agent refused the fork tab `id` of `owner`'s side chat was
    /// opened for: the tab says why, and waits for no fork.
    pub fn refused(&mut self, owner: ThreadKey, id: u64, why: SharedString, cx: &mut Context<Self>) {
        if self.asked.get(&owner) == Some(&id) {
            self.asked.remove(&owner);
        }
        if let Some(tab) = self.tab_mut(owner, id) {
            tab.refused = Some(why);
        }
        cx.notify();
    }

    /// The fork tab `id` of `owner` shows is to be asked back from its
    /// Server, which holds it parked: once, and not again if it refused.
    pub fn revive(&mut self, owner: ThreadKey, id: u64) -> Option<ThreadKey> {
        let tab = self.tab_mut(owner, id).filter(|tab| !tab.reviving && tab.refused.is_none())?;
        let fork = tab.fork.as_ref()?.thread;
        tab.reviving = true;
        Some(fork)
    }

    /// What `panel.json` keeps of `owner`'s side chats: each whose fork is
    /// known where it begins.
    pub fn saved(&self, owner: ThreadKey) -> Vec<SavedSideChat> {
        let tabs = self.chats.get(&owner).map_or(&[][..], |chat| &chat.tabs);
        let saved = tabs.iter().filter_map(|tab| {
            let fork = tab.fork.as_ref()?;
            Some(SavedSideChat {
                tab: tab.id,
                number: tab.number,
                fork: fork.thread.thread(),
                began: fork.began.clone()?,
            })
        });
        saved.collect()
    }

    /// `owner`'s side chats as `panel.json` kept them. Nothing for a Thread whose side chats the window has.
    pub fn restore(&mut self, owner: ThreadKey, saved: &[SavedSideChat], cx: &mut Context<Self>) {
        if saved.is_empty() || self.chats.contains_key(&owner) {
            return;
        }
        let mut chat = Chat::default();
        for saved in saved {
            self.next_tab = self.next_tab.max(saved.tab + 1);
            chat.made = chat.made.max(saved.number);
            chat.tabs.push(Tab {
                id: saved.tab,
                number: saved.number,
                composer: cx.new(Composer::new),
                fork: Some(Fork {
                    thread: owner.sibling(saved.fork),
                    began: Some(saved.began.clone()),
                }),
                refused: None,
                reviving: false,
            });
        }
        self.chats.insert(owner, chat);
        cx.notify();
    }

    /// A scene's side chat: a tab as the agent would leave it before the
    /// fork answers, with no agent asked.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_tab(&mut self, owner: ThreadKey, cx: &mut Context<Self>) -> u64 {
        self.push_tab(owner, None, cx)
    }

    /// One more chat of `owner`'s, its Composer empty. `refused` is why it
    /// has no fork.
    fn push_tab(
        &mut self,
        owner: ThreadKey,
        refused: Option<SharedString>,
        cx: &mut Context<Self>,
    ) -> u64 {
        let id = self.next_tab;
        self.next_tab += 1;
        let chat = self.chats.entry(owner).or_default();
        chat.made += 1;
        chat.tabs.push(Tab {
            id,
            number: chat.made,
            composer: cx.new(Composer::new),
            fork: None,
            refused,
            reviving: false,
        });
        cx.notify();
        id
    }

    /// `owner`'s fork has landed: the tab that asked takes it. None when no
    /// tab asked for one; false when its chat was deleted while the agent
    /// worked.
    pub fn bind(&mut self, owner: ThreadKey, fork: Fork, cx: &mut Context<Self>) -> Option<bool> {
        let id = self.asked.remove(&owner)?;
        let taken = self.tab_mut(owner, id).map(|tab| tab.fork = Some(fork)).is_some();
        cx.notify();
        Some(taken)
    }

    /// A machine let go is held again: its Threads' side chats are theirs,
    /// each on its fork's key now. A fork is its owner's machine's, and
    /// the same Thread still, so where the side chat begins stands.
    pub fn held_again(&mut self, rehold: Rehold, cx: &mut Context<Self>) {
        let moved: Vec<_> = self.chats.extract_if(|owner, _| rehold.key(*owner).is_some()).collect();
        for (owner, mut chat) in moved {
            for fork in chat.tabs.iter_mut().filter_map(|tab| tab.fork.as_mut()) {
                fork.thread = rehold.key(fork.thread).unwrap_or(fork.thread);
            }
            self.chats.extend(rehold.key(owner).map(|owner| (owner, chat)));
        }
        let asked: Vec<_> = self.asked.extract_if(|owner, _| rehold.key(*owner).is_some()).collect();
        self.asked.extend(asked.into_iter().filter_map(|(owner, id)| Some((rehold.key(owner)?, id))));
        cx.notify();
    }

    /// The forks whose history the window has not held yet.
    pub fn unsettled(&self) -> Vec<ThreadKey> {
        self.bound()
            .filter(|(_, _, fork)| fork.began.is_none())
            .map(|(_, _, fork)| fork.thread)
            .collect()
    }

    /// `fork`'s history has landed: the side chat begins past it.
    pub fn settle(&mut self, fork: ThreadKey, began: Began, cx: &mut Context<Self>) {
        let mut forks = self.chats.values_mut().flat_map(|chat| &mut chat.tabs).filter_map(|tab| tab.fork.as_mut());
        if let Some(fork) = forks.find(|held| held.thread == fork) {
            fork.began = Some(began);
            cx.notify();
        }
    }

    /// The Thread whose fork a side chat waits on, when it is the only one.
    pub fn only_waiting(&self) -> Option<ThreadKey> {
        let mut waiting = self.asked.keys();
        match (waiting.next(), waiting.next()) {
            (Some(owner), None) => Some(*owner),
            _ => None,
        }
    }

    /// An ordinary fork of `owner` was asked, so one its side chat asked
    /// before has settled (the engine makes one at a time): what lands
    /// next is the window's, not that tab's.
    pub fn forget_fork(&mut self, owner: ThreadKey) {
        self.asked.remove(&owner);
    }

    /// Chat `id` of `owner` goes. Its fork, if it had one, is the
    /// Cockpit's to retire.
    pub fn delete(&mut self, owner: ThreadKey, id: u64, cx: &mut Context<Self>) -> Option<ThreadKey> {
        let chat = self.chats.get_mut(&owner)?;
        let index = chat.tabs.iter().position(|tab| tab.id == id)?;
        let tab = chat.tabs.remove(index);
        if chat.tabs.is_empty() {
            self.chats.remove(&owner);
        }
        cx.notify();
        tab.fork.map(|fork| fork.thread)
    }

    /// Trash: the side chat and its fork go, after a second press when the
    /// settings ask to confirm a delete.
    fn trash(&mut self, owner: ThreadKey, id: u64, confirm: bool, cx: &mut Context<Self>) {
        if confirm && self.trash_armed != Some((owner, id)) {
            self.trash_armed = Some((owner, id));
            cx.notify();
            return;
        }
        self.trash_armed = None;
        cx.emit(SideChatEvent::Trash { owner, tab: id });
    }

    // ------------------------------------------------------------ drawing

    /// The shown side chat's Surface: its row, then its Pane's cell, or
    /// what stands there until it has one.
    fn body(&self, inputs: SideChatInputs, cx: &mut Context<Self>) -> AnyElement {
        use ferrite_ui::theme::*;
        let Some(tab) = self.tab(inputs.owner, inputs.tab) else {
            return div().into_any_element();
        };
        let head = self.head(&inputs, tab, cx);
        let conversation = match inputs.cell {
            Some(cell) => cell.draw(),
            None => self.starting(inputs.owner, tab, cx),
        };
        div()
            .debug_selector(|| "side-chat".into())
            .size_full()
            .flex()
            .flex_col()
            .font_family(FONT_UI)
            .text_size(px(T_MD))
            .line_height(px(LH_LG))
            // The Panel holds its rows to one line; a conversation wraps.
            .whitespace_normal()
            .text_color(rgb(TEXT))
            .child(head)
            .child(conversation)
            .into_any_element()
    }

    /// The Panel's row for this Surface: `Bring back` and `Delete` (quiet;
    /// armed, it asks again in `DANGER`).
    fn head(&self, inputs: &SideChatInputs, tab: &Tab, cx: &mut Context<Self>) -> impl IntoElement {
        use ferrite_ui::components::{text_button, ButtonKind, Tip as _};
        use ferrite_ui::theme::*;
        let owner = inputs.owner;
        let id = tab.id;
        let blocked = inputs.blocked;
        let confirm = inputs.confirm_delete;
        let armed = self.trash_armed == Some((owner, id));
        let back = text_button(
            "side-chat-bring-back",
            ButtonKind::Quiet,
            div().when(blocked.is_some(), |words| words.text_color(rgb(TEXT_3))).child("Bring back"),
            false,
            cx,
        )
        .debug_selector(|| "side-chat-bring-back".into())
        .tip(blocked.unwrap_or("Adds this side chat to the main thread's next message."))
        .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            if let Some(fork) = view.fork(owner, id) {
                cx.emit(SideChatEvent::BringBack { owner, fork });
            }
        }));
        let (kind, words) = if armed {
            (ButtonKind::Danger, "Delete? Press again")
        } else {
            (ButtonKind::Quiet, "Delete")
        };
        let delete = text_button("side-chat-trash", kind, words, false, cx)
            .debug_selector(|| "side-chat-trash".into())
            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                cx.stop_propagation();
                view.trash(owner, id, confirm, cx);
            }));
        ferrite_ui::surface_head::surface_head("side-chat-head").action(back).action(delete)
    }

    /// A chat whose fork has no Pane yet: that it is starting, over its
    /// Composer, or why the agent would not fork.
    fn starting(&self, owner: ThreadKey, tab: &Tab, cx: &mut Context<Self>) -> Div {
        use ferrite_ui::theme::*;
        let said = tab.refused.clone().unwrap_or("Starting the side chat".into());
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _, _, cx| cx.emit(SideChatEvent::Pressed { owner })),
            )
            .child(
                div()
                    .debug_selector(|| "side-chat-empty".into())
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(S6))
                    .text_color(rgb(TEXT_2))
                    .child(said),
            )
            .when(tab.refused.is_none(), |body| {
                body.child(
                    div()
                        .debug_selector(|| "side-chat-composer".into())
                        .flex_shrink_0()
                        .m(px(S4))
                        .p(px(S5))
                        .rounded(px(R_PANE))
                        .bg(rgb(FLOAT))
                        .border_1()
                        .border_color(LINE_2)
                        .track_focus(&tab.composer.focus_handle(cx))
                        .child(tab.composer.clone()),
                )
            })
    }

    /// The titles of `owner`'s chats, oldest first — what the tests read.
    #[cfg(any(test, feature = "test-support"))]
    pub fn titles(&self, owner: ThreadKey) -> Vec<SharedString> {
        self.chats
            .get(&owner)
            .map_or_else(Vec::new, |chat| chat.tabs.iter().map(Tab::title).collect())
    }
}

impl Render for SideChatView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(inputs) = self.inputs.read(&self.forks(), cx) else {
            return div().into_any_element();
        };
        self.body(inputs, cx)
    }
}

#[cfg(test)]
mod tests;
