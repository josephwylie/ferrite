//! Find in a shell: the shared bar over its grid, searching every line of
//! the scrollback. A new query starts on the newest match, the one nearest
//! the prompt.

use ferrite_core::ThreadKey;
use ferrite_pane::find::{Find, Hit};
use ferrite_terminal::Needle;
use gpui::{Context, Window};

use super::{ShellId, State, TerminalsView};

impl TerminalsView {
    /// Open the bar over the shown shell, or give it the keyboard back.
    pub fn open_find(
        &mut self,
        thread: ThreadKey,
        number: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(shell) = self
            .tab_mut(thread, number)
            .map(|tab| &mut tab.shells[tab.shown])
        else {
            return;
        };
        let id = shell.id;
        let State::Running { find, .. } = &mut shell.state else {
            return;
        };
        find.get_or_insert_with(|| {
            Find::new(cx, move |view: &mut Self, cx| view.search(id, None, cx))
        })
        .focus(window, cx);
        cx.notify();
    }

    /// The bar over shell `id` takes the keyboard.
    pub(super) fn focus_find(&mut self, id: ShellId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(State::Running {
            find: Some(find), ..
        }) = self.shell_mut(id).map(|shell| &shell.state)
        {
            if !find.holds_focus(window, cx) {
                find.focus(window, cx);
            }
        }
    }

    /// Search shell `id` for what its bar holds, and go a match on (or
    /// back) with `step`.
    pub(super) fn search(&mut self, id: ShellId, step: Option<bool>, cx: &mut Context<Self>) {
        let Some(State::Running {
            view,
            find: Some(find),
        }) = self.shell_mut(id).map(|shell| &mut shell.state)
        else {
            return;
        };
        view.update(cx, |view, cx| {
            view.find(
                |lines, on, cx| {
                    let fresh = find.search(lines.iter().map(String::as_str), 0, cx);
                    let found = |find: &Find, line: usize| find.query().matches(&lines[line]);
                    if fresh {
                        find.go_to_last();
                    } else if let Some((unit, byte)) = on {
                        // Output has moved the lines since the last search.
                        if let Some(ordinal) = found(find, unit)
                            .iter()
                            .position(|range| range.start == byte)
                        {
                            find.keep(Hit { unit, ordinal });
                        }
                    }
                    if let Some(forward) = step {
                        find.step(forward);
                    }
                    let hit = *find.active()?;
                    found(find, hit.unit)
                        .into_iter()
                        .nth(hit.ordinal)
                        .map(|range| (hit.unit, range))
                },
                cx,
            );
            let query = find.query();
            view.mark(
                Needle {
                    text: query.needle.clone(),
                    case_sensitive: query.case_sensitive,
                },
                cx,
            );
        });
        cx.notify();
    }

    /// Close shell `id`'s bar: the keyboard is the shell's again.
    pub(super) fn close_find(&mut self, id: ShellId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(State::Running { view, find }) = self.shell_mut(id).map(|shell| &mut shell.state)
        else {
            return;
        };
        *find = None;
        let focus = view.update(cx, |view, cx| {
            view.end_find(cx);
            gpui::Focusable::focus_handle(view, cx)
        });
        window.focus(&focus, cx);
        cx.notify();
    }
}
