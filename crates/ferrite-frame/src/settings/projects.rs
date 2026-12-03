//! Settings › Projects' rows: the Project's folder, its title over its
//! main directory, how many Threads it has, then Remove, or Cancel and the
//! button that removes it with them; under them, why its last removal
//! stopped short. Each is a setting card.

use super::*;
use ferrite_ui::form;
use ferrite_ui::frame::settings::{ProjectAction, ProjectRow};

pub(super) fn row(title: SharedString, project: ProjectRow, cx: &App) -> Div {
    let ProjectRow {
        index,
        path,
        count,
        running,
        action,
        refusal,
    } = project;
    let actions = match action {
        ProjectAction::Remove { enabled, ask } => buttons().child(
            form::destructive_button(("project-remove", index), "Remove", !enabled, cx)
                .debug_selector(move || format!("project-remove-{index}"))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    if enabled {
                        ask(window, cx);
                    }
                }),
        ),
        ProjectAction::Confirm {
            label,
            cancel,
            confirm,
        } => buttons()
            .child(
                components::ghost_button(("project-cancel", index), "Cancel", cx)
                    .debug_selector(move || format!("project-cancel-{index}"))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        cancel(window, cx);
                    }),
            )
            .child(
                form::destructive_button(("project-confirm", index), label, false, cx)
                    .debug_selector(move || format!("project-confirm-{index}"))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        confirm(window, cx);
                    }),
            ),
    };
    let identity = named(
        title,
        // One line, cut from its start: a path's end names it.
        [sub_line(path)
            .font_family(FONT_CODE)
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis_start()]
        .into_iter()
        // Under the path: what the row's line says stays where it was.
        .chain(refusal.map(|refusal| {
            sub_line(refusal)
                .debug_selector(move || format!("project-refusal-{index}"))
                .text_color(rgb(DANGER))
        })),
    )
    .flex_1();
    set_card()
        .child(set_icon(icons::FOLDER, None))
        .child(identity)
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(S5))
                .child(components::tabular(
                    sub_line(count)
                        .debug_selector(move || format!("project-count-{index}"))
                        .when(running, |count| count.text_color(rgb(WORK))),
                ))
                .child(actions),
        )
}
