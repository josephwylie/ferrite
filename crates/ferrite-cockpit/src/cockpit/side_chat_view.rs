//! The window's half of the side chat (`ferrite_prs::side_chat`): a tab's
//! conversation is a fork of the Thread, a Thread of the engine the roster
//! does not hold. Asking for it, binding it to its tab and retiring it are
//! the Cockpit's. Its Pane is one of the Cockpit's too, after the
//! roster's (`sync_panes`), so its transcript, requests, Composer and
//! menus are every Pane's; it is drawn in the Panel, never on the board.
//!
//! While the operator is in the side chat shown (`Panel::side_chat_keys`)
//! its Pane is the one the keys act on (`focused`); the board's Pane, its
//! head and its Panel stay the Thread's (`board_pane`). What the side chat
//! draws of the window it reads through the `Source` made here
//! (`side_chat_inputs`, asked with the forks its tabs hold); what it asks
//! it says as a `SideChatEvent`.

use std::ops::RangeInclusive;

use ferrite_core::activity::Subject;
use ferrite_core::replies::Reply;
use ferrite_core::transcript::{plain_text, Block, BlockId};
use ferrite_core::ThreadKey;
use ferrite_prs::side_chat::{Began, Fork, Forks, SideChatEvent, SideChatInputs, SideChatView};
use ferrite_ui::source::Source;

use super::*;
use crate::cockpit::surfaces::{SurfaceAction, SurfaceId};

impl CockpitView {
    /// The Panel's `+` Side chat: the one whose tab was closed last comes
    /// back, else a new one, asking the agent for the fork that holds its
    /// conversation. The tab shown.
    pub(super) fn open_side_chat(&mut self, owner: ThreadKey, cx: &mut Context<Self>) -> u64 {
        let kept = self.panel.side_chat.read(cx).tabs(owner);
        let closed = self.panel.surfaces.get(owner).and_then(|panel| {
            panel.last_closed(|id| matches!(id, SurfaceId::SideChat(tab) if kept.contains(tab)))
        });
        if let Some(SurfaceId::SideChat(tab)) = closed {
            self.upsert_surface(owner, SurfaceId::SideChat(tab), cx);
            return tab;
        }
        let can = self.can_side_fork(owner, cx);
        let asking = can.is_ok();
        let id = self
            .panel
            .side_chat
            .update(cx, |chat, cx| chat.open(owner, can, cx));
        self.upsert_surface(owner, SurfaceId::SideChat(id), cx);
        if asking {
            let asked = self.cockpit.update(cx, |cockpit, _| cockpit.fork(owner, None, None));
            self.when_answered(
                asked,
                move |view, asked, cx| {
                    if let Err(why) = asked {
                        view.panel.side_chat
                            .update(cx, |chat, cx| chat.refused(owner, id, why.to_string().into(), cx));
                    }
                },
                cx,
            );
        }
        id
    }

    /// Ask in side chat: `reply` waits in `owner`'s side chat's Composer,
    /// the one shown, else the last with a tab, else the one the `+` menu
    /// opens.
    pub(super) fn ask_in_side_chat(&mut self, owner: ThreadKey, reply: Reply, cx: &mut Context<Self>) {
        let side_chat = |id: &SurfaceId| match id {
            SurfaceId::SideChat(tab) => Some(*tab),
            _ => None,
        };
        let panel = self.panel.surfaces.get(owner);
        let tab = panel.and_then(|panel| {
            panel.active.as_ref().and_then(side_chat).or_else(|| panel.tabs.iter().rev().find_map(side_chat))
        });
        let tab = match tab {
            Some(tab) => {
                self.upsert_surface(owner, SurfaceId::SideChat(tab), cx);
                tab
            }
            None => self.open_side_chat(owner, cx),
        };
        if let Some(composer) = self.panel.side_chat.read(cx).composer(owner, tab) {
            composer.update(cx, |composer, cx| composer.reply(reply, cx));
        }
    }

    /// Whether `owner`'s agent can be asked for a fork of the whole
    /// conversation now, or why not.
    fn can_side_fork(&self, owner: ThreadKey, cx: &gpui::App) -> Result<(), SharedString> {
        let open = self
            .cockpit
            .read(cx)
            .thread(owner)
            .ok_or_else(|| SharedString::from("That thread is not open"))?;
        if transcript_glue::rewind_gate(&open).is_none() {
            return Err("Its agent cannot start a side chat".into());
        }
        Ok(())
    }

    /// A scene's side chat: the tab as the agent would leave it before the
    /// fork answers, with no agent asked.
    #[cfg(feature = "visual-reference")]
    pub(crate) fn fixture_side_chat(&mut self, owner: ThreadKey, cx: &mut Context<Self>) {
        let id = self
            .panel
            .side_chat
            .update(cx, |chat, cx| chat.fixture_tab(owner, cx));
        self.upsert_surface(owner, SurfaceId::SideChat(id), cx);
    }

    /// Whose side chat a focus that names no `fork_of` is for. Only a
    /// Server from before `Capability::ForkOf` sends a fork's focus that
    /// way, and then the one Thread waiting on a fork takes it: with two
    /// waiting it could be either's. Delete once no such Server runs.
    pub(super) fn unnamed_fork_owner(&self, thread: ThreadKey, cx: &gpui::App) -> Option<ThreadKey> {
        if self.cockpit.read(cx).names_fork_owners(thread.machine()) {
            return None;
        }
        self.panel.side_chat
            .read(cx)
            .only_waiting()
            .filter(|owner| *owner != thread)
    }

    /// A Thread the agent made from `owner`, for a fork its side chat
    /// asked: its tab takes it, and the window stays where it was. False
    /// when no tab of `owner` was waiting — an ordinary fork, for the
    /// window to land on.
    pub(super) fn bind_side_thread(
        &mut self,
        owner: ThreadKey,
        thread: ThreadKey,
        cx: &mut Context<Self>,
    ) -> bool {
        let fork = Fork {
            thread,
            began: self.held_history(thread, cx),
        };
        let Some(taken) = self.panel.side_chat.update(cx, |chat, cx| chat.bind(owner, fork, cx)) else {
            return false;
        };
        // The fork joined the roster as any open Thread does: it leaves it.
        self.cockpit.update(cx, |cockpit, _| cockpit.set_aside(thread));
        self.sync_panes(cx);
        self.save_side_chats(owner, cx);
        if !taken {
            // Deleted while the agent worked: nothing wants it.
            self.retire(thread, cx);
        }
        cx.notify();
        true
    }

    /// Where a side chat on `fork` begins, once the window holds the
    /// fork's history.
    fn held_history(&self, fork: ThreadKey, cx: &gpui::App) -> Option<Began> {
        let open = self.cockpit.read(cx).thread(fork)?;
        open.history_loaded().then(|| Began::after(&open.rows(&Subject::Main)))
    }

    /// Each fork whose history has landed since its tab took it says where
    /// the side chat begins, before its tab shows or asks anything.
    pub(super) fn settle_side_forks(&mut self, cx: &mut Context<Self>) {
        let unsettled = self.panel.side_chat.read(cx).unsettled();
        for fork in unsettled {
            if let Some(began) = self.held_history(fork, cx) {
                self.panel.side_chat.update(cx, |chat, cx| chat.settle(fork, began, cx));
                if let Some((owner, _)) = self.panel.side_chat.read(cx).tab_of(fork) {
                    self.save_side_chats(owner, cx);
                }
            }
        }
    }

    /// `owner`'s Panel keeps its side chats as they are now, for the next
    /// window. A Thread deleted has no Panel to keep them.
    fn save_side_chats(&mut self, owner: ThreadKey, cx: &gpui::App) {
        if self.panel.surfaces.get(owner).is_some() {
            let saved = self.panel.side_chat.read(cx).saved(owner);
            self.apply_surface(owner, SurfaceAction::KeepSideChats(saved));
        }
    }

    /// The side chat the Panel shows has its fork, parked when its Server
    /// restarted, back: open, but never on the board.
    pub(super) fn revive_shown_side_chat(&mut self, cx: &mut Context<Self>) {
        let Some((owner, tab)) = self.side_chat_shown(cx) else {
            return;
        };
        let fork = self.panel.side_chat.read(cx).fork(owner, tab);
        let parked = fork.is_some_and(|fork| self.cockpit.read(cx).thread(fork.thread).is_none());
        if !parked || self.machine_lost(owner.machine(), cx) {
            return;
        }
        let Some(fork) = self.panel.side_chat.update(cx, |chat, _| chat.revive(owner, tab)) else {
            return;
        };
        let asked = self.cockpit.update(cx, |cockpit, _| cockpit.reopen_aside(fork));
        self.when_answered(
            asked,
            move |view, answer, cx| {
                if let Err(why) = answer {
                    let why = format!("This side chat did not come back: {why}");
                    view.panel.side_chat.update(cx, |chat, cx| chat.refused(owner, tab, why.into(), cx));
                }
            },
            cx,
        );
    }

    /// `thread` is a side chat's fork, or its side chat waits on the
    /// operator and it does not itself: the operator lands on the side
    /// chat's Thread with its tab shown, as a fork is never on the board.
    /// False for any other.
    pub(super) fn land_on_side_chat(&mut self, thread: ThreadKey, cx: &mut Context<Self>) -> bool {
        let asks_itself =
            self.cockpit.read(cx).thread(thread).is_some_and(|open| !open.pending_decisions().is_empty());
        let fork = self.waiting_side_chat(thread, cx).filter(|_| !asks_itself).unwrap_or(thread);
        let Some((owner, tab)) = self.panel.side_chat.read(cx).tab_of(fork) else {
            return false;
        };
        if self.pane_for(owner).is_some() {
            self.focus_thread(owner, cx);
        } else {
            self.revive_thread(owner, cx);
        }
        self.upsert_surface(owner, SurfaceId::SideChat(tab), cx);
        true
    }

    /// The side chat of `owner` that waits on the operator. It has no nav
    /// row, so its owner's says so.
    pub(super) fn waiting_side_chat(&self, owner: ThreadKey, cx: &gpui::App) -> Option<ThreadKey> {
        let chat = self.panel.side_chat.read(cx);
        chat.forks_held().find(|fork| {
            chat.tab_of(*fork).is_some_and(|(of, _)| of == owner)
                && self.cockpit.read(cx).thread(*fork).is_some_and(|open| {
                    open.pending_decisions().iter().any(|request| request.decision.blocks_execution())
                })
        })
    }

    /// Delete a fork with its chat, so it leaves no Thread behind. The
    /// checkout it shares with its Thread stays (`Engine::delete`).
    fn retire(&mut self, fork: ThreadKey, cx: &mut Context<Self>) {
        self.delete_threads(
            vec![fork],
            |_, deleted, _| {
                for (thread, deleted) in deleted {
                    if let Err(error) = deleted {
                        ferrite_core::log!(
                            "side chat thread {} could not be deleted: {error:?}",
                            thread.thread()
                        );
                    }
                }
            },
            cx,
        );
    }

    /// Delete: chat `id`, its tab and its fork go.
    pub(super) fn delete_side_chat(&mut self, owner: ThreadKey, id: u64, cx: &mut Context<Self>) {
        self.forget_surface(owner, &SurfaceId::SideChat(id));
        if let Some(fork) = self.panel.side_chat.update(cx, |chat, cx| chat.delete(owner, id, cx)) {
            self.sync_panes(cx);
            self.retire(fork, cx);
        }
        self.save_side_chats(owner, cx);
        cx.notify();
    }

    /// `owner` was deleted here: its side chats go, their tabs shown or
    /// closed.
    pub(super) fn delete_side_chats(&mut self, owner: ThreadKey, cx: &mut Context<Self>) {
        for id in self.panel.side_chat.read(cx).tabs(owner) {
            self.delete_side_chat(owner, id, cx);
        }
    }

    /// Whether the operator is in the side chat the Panel shows: its Pane
    /// is then the one the keys act on (`focused`).
    pub(super) fn in_side_chat(&self, cx: &gpui::App) -> bool {
        self.panel.side_chat_keys.is_some_and(|owner| {
            self.panel_thread(cx) == Some(owner) && matches!(self.active_surface(owner), Some(SurfaceId::SideChat(_)))
        })
    }

    /// A side chat no longer shown gives the keys up for good: shown
    /// again, it waits for the operator to go to it. Under a destination it
    /// keeps them, for when that closes. One whose Thread is still being
    /// revived is not shown yet.
    /// One still starting has no Pane to press: its Composer, focused,
    /// takes the keys.
    pub(super) fn tend_side_chat_keys(&mut self, window: &Window, cx: &gpui::App) {
        if self.destination_shown() {
            return;
        }
        if self.side_chat_pane(cx).is_none() {
            let shown = self.side_chat_shown(cx);
            let line = shown.and_then(|(owner, tab)| self.panel.side_chat.read(cx).composer(owner, tab));
            if line.is_some_and(|line| line.focus_handle(cx).contains_focused(window, cx)) {
                self.panel.side_chat_keys = shown.map(|(owner, _)| owner);
            }
        }
        let back = self.panel.side_chat_keys.is_some_and(|owner| self.pane_for(owner).is_some());
        if back && !self.in_side_chat(cx) {
            self.panel.side_chat_keys = None;
        }
    }

    /// The Pane of the side chat the Panel shows, once it has one.
    pub(super) fn side_chat_pane(&self, cx: &gpui::App) -> Option<usize> {
        self.pane_for(self.side_chat_drawn(cx)?)
    }

    /// The Thread whose Panel `thread` is drawn with: itself, or for a side
    /// chat's fork, which has no Panel, the Thread it is a side chat of.
    pub(super) fn panel_owner(&self, thread: ThreadKey, cx: &gpui::App) -> ThreadKey {
        self.panel.side_chat.read(cx).tab_of(thread).map_or(thread, |(owner, _)| owner)
    }

    /// The Pane of `panel_owner`, for Pane `index`.
    pub(super) fn panel_owner_of(&self, index: usize, cx: &gpui::App) -> usize {
        let thread = self.panes[index].thread();
        thread.and_then(|thread| self.pane_for(self.panel_owner(thread, cx))).unwrap_or(index)
    }

    /// Whatever a side chat opened for a Panel (a link, a file, a page)
    /// opens in its Thread's, before anything reads what the Panes opened.
    pub(super) fn hand_side_chat_opens(&self, cx: &gpui::App) {
        for fork in self.panel.side_chat.read(cx).forks_held() {
            if let Some((fork, owner)) = self.pane_for(fork).zip(self.pane_for(self.panel_owner(fork, cx))) {
                self.panes[fork].preview(cx).hand_to(&self.panes[owner].preview(cx));
            }
        }
    }

    /// Where the keys go in a side chat whose fork has no Pane yet.
    pub(super) fn starting_side_chat_focus(&self, window: &mut Window, cx: &mut gpui::App) -> Option<FocusHandle> {
        if !self.in_side_chat(cx) || self.side_chat_pane(cx).is_some() {
            return None;
        }
        let (owner, tab) = self.side_chat_shown(cx)?;
        let composer = self.panel.side_chat.read(cx).composer(owner, tab)?;
        Some(composer.read(cx).focus_target(window, cx))
    }

    pub(super) fn on_side_chat_event(
        &mut self,
        _: &Entity<SideChatView>,
        event: &SideChatEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            SideChatEvent::BringBack { owner, fork } => self.bring_back(*owner, fork, window, cx),
            SideChatEvent::Trash { owner, tab } => self.delete_side_chat(*owner, *tab, cx),
        }
    }

    /// The fork of the side chat the Panel shows, once it has one: a
    /// Thread whose records the window draws.
    pub(super) fn side_chat_drawn(&self, cx: &gpui::App) -> Option<ThreadKey> {
        let (owner, tab) = self.side_chat_shown(cx)?;
        Some(self.panel.side_chat.read(cx).fork(owner, tab)?.thread)
    }

    /// The window's side chat, reading it through a `Source` over the root.
    pub(super) fn new_side_chat(cx: &mut Context<Self>) -> Entity<SideChatView> {
        let inputs = Source::of(&cx.entity(), |root: &Self, forks: &Forks, cx| {
            root.side_chat_inputs(forks, cx)
        });
        cx.new(|_| SideChatView::new(inputs))
    }

    /// The Thread whose Panel shows a side chat this frame, and its tab.
    fn side_chat_shown(&self, cx: &gpui::App) -> Option<(ThreadKey, u64)> {
        let owner = self.panes[self.panel_drawn_pane(cx)?].thread()?;
        let Some(SurfaceId::SideChat(tab)) = self.active_surface(owner) else {
            return None;
        };
        Some((owner, tab))
    }

    /// The shown side chat's cell, made before the side chat reads it
    /// (`made_cell_slot`): a read of the root cannot make one.
    pub(super) fn make_side_chat_cell(&self, window: &Window, cx: &mut Context<Self>) {
        if let Some(index) = self.side_chat_pane(cx) {
            self.cell_slot(index, window, cx);
        }
    }

    /// Everything the side chat draws from: the tab the Panel shows, and
    /// its fork's Pane (`forks`, the view's own, by tab).
    fn side_chat_inputs(&self, forks: &Forks, cx: &gpui::App) -> Option<SideChatInputs> {
        let (owner, tab) = self.side_chat_shown(cx)?;
        let fork = forks.of(owner, tab);
        let pane = fork.and_then(|fork| self.pane_for(fork.thread));
        Some(SideChatInputs {
            owner,
            tab,
            cell: pane.and_then(|index| self.made_cell_slot(index)),
            blocked: self.bring_back_blocked(owner, fork, cx),
            confirm_delete: self.prefs.settings.confirm_delete,
        })
    }

    /// Why Bring back cannot run for `owner`'s side chat now (T3's
    /// reasons), or None: the main Thread must be idle, and the side chat's
    /// `fork` must hold a finished reply.
    pub(super) fn bring_back_blocked(&self, owner: ThreadKey, fork: Option<&Fork>, cx: &gpui::App) -> Option<&'static str> {
        use ferrite_core::transcript::Status;
        let busy = |thread: ThreadKey| {
            self.cockpit
                .read(cx)
                .thread(thread)
                .is_none_or(|open| matches!(open.transcript().status(), Status::Streaming | Status::Blocked))
        };
        if busy(owner) {
            return Some("Available when the main thread is idle.");
        }
        let replied = fork.is_some_and(|fork| self.side_run(fork, cx).is_some());
        (!replied).then_some("Available after a finished reply.")
    }

    /// The rows of `fork`'s latest run, its question to the end of the reply:
    /// None while the fork is answering or has not answered.
    fn side_run(&self, fork: &Fork, cx: &gpui::App) -> Option<RangeInclusive<BlockId>> {
        use ferrite_core::transcript::Status;
        let open = self.cockpit.read(cx).thread(fork.thread)?;
        if open.transcript().status() != Status::Idle {
            return None;
        }
        let rows = open.rows(&Subject::Main);
        let first = fork.began.as_ref()?.first(&rows)?;
        let asked = rows.iter().rev().find(|row| row.is_prompt())?.id();
        let last = open.last(&Subject::Main).rows.last()?.id;
        (asked >= first && last > asked).then_some(asked..=last)
    }

    /// Bring back: `fork`'s latest run goes into the main Thread's next
    /// message, quoted in its composer (T3's merge-back, which adds the
    /// side chat to that message). Nothing while it cannot run.
    fn bring_back(&mut self, owner: ThreadKey, fork: &Fork, window: &mut Window, cx: &mut Context<Self>) {
        use gpui::component::{notification::Notification, WindowExt};
        if self.bring_back_blocked(owner, Some(fork), cx).is_some() {
            return;
        }
        let Some(run) = self.side_run(fork, cx) else {
            return;
        };
        let window = window.window_handle();
        let quote = move |view: &mut Self, rows: Vec<Block>, cx: &mut Context<Self>| {
            let Some(index) = view.pane_for(owner) else {
                return;
            };
            let run = plain_text(&rows);
            let run = format!("From a side chat:\n{}", run.trim());
            let quote = ferrite_core::replies::compose(&[Reply::new(run, "")], "");
            view.panes[index]
                .composer(cx)
                .update(cx, |composer, cx| composer.insert(&format!("{quote}\n\n"), cx));
            let said = Notification::new()
                .title("Brought back")
                .message("The main thread gets this side chat with your next message there.");
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, cx| window.push_notification(said, cx));
            });
            cx.notify();
        };
        self.with_rows(fork.thread, run, "bring back", quote, cx);
    }
}
