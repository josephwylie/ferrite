//! Asking before Ferrite goes (⌘Q, or the window's close button) while
//! an agent is working or a Decision waits: either would be cut off
//! mid-turn. With nothing in flight it goes at once, as before. A window on
//! the Server never asks: its agents keep running without it (ADR 0025).
//! Unsaved file text that leaving cannot write is asked about too, a copy
//! under way, which runs in the window (`Copies`), and a program running
//! in a terminal.

use super::*;
use gpui::{App, PromptLevel};

impl CockpitView {
    /// ⌘Q: quit, asking first when work would be interrupted.
    pub fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let warning = self.leaving_warning(cx);
        if self.confirm_leaving("Quit", warning, window, cx, |_, cx| cx.quit()) {
            cx.quit();
        }
    }

    /// The window's close button: the same question. `true` closes now.
    pub fn close_requested(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let warning = self.leaving_warning(cx);
        self.confirm_leaving("Close", warning, window, cx, |window, _| {
            window.remove_window()
        })
    }

    /// Whether leaving may go ahead now — nothing would be cut off, as
    /// `warning` says; otherwise the operator is asked, and `leave` runs on
    /// their yes. A second ⌘Q while the question is up asks nothing more.
    pub(super) fn confirm_leaving(
        &mut self,
        verb: &'static str,
        warning: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
        leave: impl FnOnce(&mut Window, &mut App) + 'static,
    ) -> bool {
        let Some(warning) = warning else {
            return true;
        };
        self.ask_first(
            &format!("{verb} Ferrite?"),
            &warning,
            verb,
            window,
            cx,
            |_, window, cx| leave(window, cx),
        );
        false
    }

    /// Ask `question`, and `act` on a yes, which is `verb`. While one is
    /// up, asking again asks nothing more.
    pub(super) fn ask_first(
        &mut self,
        question: &str,
        warning: &str,
        verb: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
        act: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if self.asking {
            return;
        }
        self.asking = true;
        let answer = window.prompt(
            PromptLevel::Warning,
            question,
            Some(warning),
            &[verb, "Cancel"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let confirmed = answer.await == Ok(0);
            let _ = view.update_in(cx, |view, window, cx| {
                view.asking = false;
                if confirmed {
                    act(view, window, cx);
                }
            });
        })
        .detach();
    }

    /// What leaving now would interrupt or lose, or `None` when nothing
    /// would.
    pub(crate) fn leaving_warning(&self, cx: &App) -> Option<String> {
        let cockpit = self.cockpit.read(cx);
        // Only an Engine of the window's own stops with it: a Server's
        // agents work on.
        let agents = self
            .in_flight(|machine| cockpit.server(machine).is_none(), cx)
            .map(|what| format!("{what}. Leaving stops them; their Threads reopen next launch."));
        let files = self.tools.files.read(cx);
        let unsaved: usize = cockpit
            .machines()
            .filter_map(|machine| files.unsaved_at_leaving(machine, cx))
            .sum();
        let files = match unsaved {
            0 => None,
            1 => Some("1 file has unsaved changes. Leaving discards them.".to_string()),
            count => Some(format!("{count} files have unsaved changes. Leaving discards them.")),
        };
        let copying: Vec<(&str, &str)> = self
            .copies
            .read(cx)
            .iter()
            .filter(|(_, copy)| copy.phase.live())
            .map(|(_, copy)| (copy.order.placing.title.as_ref(), copy.order.placing.machine_name.as_ref()))
            .collect();
        // Another machine's shell is not asked about: whether it runs a
        // program is not known here, and leaving is too common to guess.
        let shells = self.tools.terminals.read(cx).all_running(cx).named();
        let shells = shells.map(|programs| format!("{programs} still running in a terminal and would stop."));
        let said: Vec<String> =
            [agents, shells, copies_under_way(&copying), files].into_iter().flatten().collect();
        (!said.is_empty()).then(|| said.join(" "))
    }

    /// `in_flight` on this computer: what an update of this computer's
    /// Ferrite stops or cuts off.
    pub(crate) fn in_flight_here(&self, cx: &App) -> Option<String> {
        let cockpit = self.cockpit.read(cx);
        self.in_flight(|machine| cockpit.local(machine), cx)
    }

    /// Who is working and who waits on a Decision, or `None` when every
    /// agent `on` a machine it names is idle. Work behind Main (its Subagents, its background
    /// tasks) counts: it outlives Main's turn, and leaving ends it too.
    pub(crate) fn in_flight(
        &self,
        on: impl Fn(ferrite_core::MachineId) -> bool,
        cx: &App,
    ) -> Option<String> {
        let waiting = self
            .cockpit
            .read(cx)
            .blocked()
            .into_iter()
            .filter(|thread| on(thread.machine()))
            .count();
        let working = self
            .cockpit
            .read(cx)
            .threads()
            .into_iter()
            .filter(|thread| on(thread.machine()))
            .filter_map(|thread| self.cockpit.read(cx).thread(thread))
            .filter(|thread| thread.at_work())
            .count();
        in_flight(working, waiting)
    }
}

/// The copies under way, each a Project and the Machine it goes to: what
/// leaving stops.
fn copies_under_way(copies: &[(&str, &str)]) -> Option<String> {
    Some(match copies {
        [] => return None,
        [(project, machine)] => {
            format!("Copying {project} to {machine}. Leaving stops it; Resume finishes it later.")
        }
        copies => format!(
            "{} copies are under way. Leaving stops them; Resume finishes each later.",
            copies.len()
        ),
    })
}

/// Who is working and who waits.
fn in_flight(working: usize, waiting: usize) -> Option<String> {
    let agents = |n: usize| match n {
        1 => "1 agent is".to_string(),
        n => format!("{n} agents are"),
    };
    Some(match (working, waiting) {
        (0, 0) => return None,
        (working, 0) => format!("{} working", agents(working)),
        (0, waiting) => format!("{} waiting on a Decision", agents(waiting)),
        (working, waiting) => format!(
            "{} working and {waiting} waiting on a Decision",
            agents(working)
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::{copies_under_way, in_flight};

    #[test]
    fn the_question_names_the_copies_leaving_stops() {
        assert_eq!(copies_under_way(&[]), None);
        assert_eq!(
            copies_under_way(&[("atlas", "ferrite-wsl")]).unwrap(),
            "Copying atlas to ferrite-wsl. Leaving stops it; Resume finishes it later."
        );
        assert_eq!(
            copies_under_way(&[("atlas", "ferrite-wsl"), ("web", "box")]).unwrap(),
            "2 copies are under way. Leaving stops them; Resume finishes each later."
        );
    }

    #[test]
    fn the_question_names_who_is_working_and_who_waits() {
        assert_eq!(in_flight(0, 0), None);
        assert_eq!(in_flight(1, 0).unwrap(), "1 agent is working");
        assert_eq!(
            in_flight(0, 2).unwrap(),
            "2 agents are waiting on a Decision"
        );
        assert_eq!(
            in_flight(3, 1).unwrap(),
            "3 agents are working and 1 waiting on a Decision"
        );
    }
}
