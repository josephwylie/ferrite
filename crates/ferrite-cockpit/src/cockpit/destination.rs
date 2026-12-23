//! What stands in the board's place: a Project's Factory, the PRs, or
//! Usage.

use super::*;
use ferrite_factory::board::FactoryView;
use ferrite_settings::usage::{UsageEvent, UsageView};
use ferrite_ui::frame::settings::PageKey;
use ferrite_ui::source::Source;

/// A destination over the board, and the Pane focused when it opened:
/// focus moving to another of the operator's own leaves it.
pub(crate) struct Destination {
    pub(super) shows: Shows,
    pub(super) focus_at_open: Option<PaneIdentity>,
}

pub(crate) enum Shows {
    /// A Project's Factory board (ADR 0037): which Project's, and its view,
    /// which keeps what the Factory keeps while it shows.
    Factory(ProjectKey, Entity<FactoryView>),
    /// The PRs list. What it holds lives on `PrsView`, kept for the next
    /// visit.
    Prs,
    /// Every account's usage, made anew at each visit, and the destination
    /// it opened over, which it gives back.
    Usage(Entity<UsageView>, Option<Box<Destination>>),
}

impl CockpitView {
    /// The Factory's view, when it stands in the board's place.
    pub(super) fn factory(&self) -> Option<&Entity<FactoryView>> {
        match &self.destination.as_ref()?.shows {
            Shows::Factory(_, view) => Some(view),
            Shows::Prs | Shows::Usage(..) => None,
        }
    }

    /// The Project whose Factory stands in the board's place.
    pub(super) fn factory_project(&self) -> Option<ProjectKey> {
        match &self.destination.as_ref()?.shows {
            Shows::Factory(project, _) => Some(*project),
            Shows::Prs | Shows::Usage(..) => None,
        }
    }

    /// Change what the Factory keeps, while it stands in the board's place.
    pub(super) fn update_factory<R>(
        &self,
        cx: &mut gpui::App,
        change: impl FnOnce(&mut FactoryView, &mut Context<FactoryView>) -> R,
    ) -> Option<R> {
        self.factory().cloned().map(|view| view.update(cx, change))
    }

    /// Whether the PRs stand in the board's place.
    pub(super) fn prs_shown(&self) -> bool {
        matches!(
            self.destination,
            Some(Destination {
                shows: Shows::Prs,
                ..
            })
        )
    }

    /// Whether Usage stands in the board's place.
    pub(super) fn usage_shown(&self) -> bool {
        matches!(
            &self.destination,
            Some(Destination {
                shows: Shows::Usage(..),
                ..
            })
        )
    }

    /// Show Usage in the board's place, or give back what it opened over.
    /// Opening it asks every machine for each account's reading anew, and
    /// whether its CLIs are signed in.
    pub(super) fn toggle_usage(&mut self, cx: &mut Context<Self>) {
        if self.usage_shown() {
            return self.leave_usage(cx);
        }
        let inputs = Source::of(&cx.entity(), |root: &Self, _: &(), cx| {
            Some(root.accounts_inputs(cx))
        });
        let view = cx.new(|cx| UsageView::new(inputs, cx));
        cx.subscribe(&view, |root, view, event, cx| match event {
            UsageEvent::Leave => root.leave_usage(cx),
            UsageEvent::Count => root.count_usage(&view, cx),
            UsageEvent::SignIn(account) => {
                let settings = root.show_settings(cx);
                settings.update(cx, |settings, cx| settings.show(PageKey::Accounts, cx));
                let accounts = settings.read(cx).accounts().clone();
                accounts.update(cx, |accounts, cx| accounts.select(account.clone(), cx));
            }
        })
        .detach();
        let over = self.destination.take().map(Box::new);
        self.destination = Some(Destination {
            shows: Shows::Usage(view, over),
            focus_at_open: self.cockpit.read(cx).roster().focused(),
        });
        self.cockpit
            .update(cx, |cockpit, _| cockpit.refresh_usage());
        self.probe_sign_ins(cx);
    }

    /// Usage gives back what it opened over: the board, the PRs or a
    /// Factory.
    fn leave_usage(&mut self, cx: &mut Context<Self>) {
        if let Some(Destination {
            shows: Shows::Usage(_, over),
            ..
        }) = self.destination.take()
        {
            self.destination = over.map(|over| *over);
        }
        cx.notify();
    }

    /// Ask every computer's Server what its CLIs spent, for `view`, this
    /// one's first.
    fn count_usage(&mut self, view: &Entity<UsageView>, cx: &mut Context<Self>) {
        let machines = self.accounts_inputs(cx).machines;
        let machines = machines.into_iter().map(|machine| (machine.key, machine.name)).collect();
        let cockpit = self.cockpit.clone();
        view.update(cx, |view, cx| {
            view.ask(machines, |machine| cockpit.update(cx, |cockpit, _| cockpit.usage_history(machine)));
        });
        self.poll_usage(cx);
    }

    /// Hand the page the counts it asked for, as they come.
    pub(super) fn poll_usage(&self, cx: &mut Context<Self>) {
        if let Some(Destination { shows: Shows::Usage(view, _), .. }) = &self.destination {
            view.clone().update(cx, |view, cx| view.poll(cx));
        }
    }

    /// Where the keyboard rests while a destination shows; none for the
    /// PRs and Usage while a Thread is being renamed.
    pub(super) fn destination_focus(&self, window: &Window, cx: &gpui::App) -> Option<FocusHandle> {
        match &self.destination.as_ref()?.shows {
            Shows::Factory(..) => self.factory_focus(window, cx),
            _ if self.rename.is_open() => None,
            Shows::Prs => Some(self.prs.read(cx).focus_target(window, cx)),
            Shows::Usage(view, _) => Some(view.read(cx).focus().clone()),
        }
    }

    /// The destination shown, drawn.
    pub(super) fn destination_element(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        Some(match &self.destination.as_ref()?.shows {
            Shows::Factory(..) => self.factory_board(window, cx).into_any_element(),
            Shows::Prs => self.prs.clone().into_any_element(),
            Shows::Usage(view, _) => view.clone().into_any_element(),
        })
    }

    /// A destination (the Factory, the PRs, Usage) stands in the board's place.
    pub(super) fn destination_shown(&self) -> bool {
        self.destination.is_some()
    }

    /// Something stands over the focused Thread, so the keys that act on it
    /// or walk it do nothing to it. A Factory drawing that Thread as its
    /// Worker or Coordinator does not cover it.
    pub(super) fn thread_covered(&self, cx: &gpui::App) -> bool {
        self.sheet_up(cx)
            || self.sheet_float_open()
            || self.destination_shown()
                && self
                    .factory_worker_drawn(cx)
                    .is_none_or(|drawn| self.focused_thread(cx) != Some(drawn))
    }

    /// ⇥ and ⇧⇥ with the Thread covered: a step round the controls of what
    /// covers it, never out of it. A float walks its own, and a select's open
    /// menu has the keyboard whole, as the window's own menus do.
    pub(super) fn walk_cover(&self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let in_menu = window.context_stack().iter().any(|context| context.contains("PopupMenu"));
        if self.sheet_float_open() || in_menu {
            return;
        }
        let sheet = self.sheets.read(cx).up().cloned();
        let inside = |window: &Window, cx: &gpui::App| match &sheet {
            Some(sheet) => sheet.holds_focus(window, cx),
            None => self
                .destination_focus(window, cx)
                .is_none_or(|focus| focus.contains_focused(window, cx)),
        };
        ferrite_ui::stop::walk_within(back, inside, window, cx);
    }

    /// What the destination shown puts at the view head's end: the
    /// Factory's surface tabs and buttons, the PRs' filters, what Usage shows.
    pub(super) fn destination_tools(&self, cx: &mut gpui::App) -> Option<gpui::Div> {
        match &self.destination.as_ref()?.shows {
            Shows::Factory(_, view) => {
                Some(view.clone().update(cx, |view, cx| view.head_tools(cx)))
            }
            Shows::Prs => self.prs.clone().update(cx, |prs, cx| prs.head_tools(cx)),
            Shows::Usage(view, _) => Some(view.clone().update(cx, |view, cx| view.head_tools(cx))),
        }
    }

    /// Whatever stands in the board's place gives it back.
    pub(super) fn leave_destination(&mut self) {
        self.destination = None;
    }

    /// Focus moved to another of the operator's own Panes (a new draft, a
    /// landing): the destination gives way to it.
    pub(super) fn leave_destination_if_moved(&mut self, cx: &gpui::App) {
        let Some(destination) = self.destination.as_ref() else {
            return;
        };
        let now = self.cockpit.read(cx).roster().focused();
        if now == destination.focus_at_open {
            return;
        }
        // Read through the identity: an owned Thread just reopened may
        // have no Pane in this window yet.
        let owned = now
            .and_then(PaneIdentity::thread)
            .is_some_and(|thread| !self.cockpit.read(cx).operators(thread));
        if !owned {
            self.destination = None;
        }
    }
}
