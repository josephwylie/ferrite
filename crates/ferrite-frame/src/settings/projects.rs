//! Settings › Projects' rows: the Project's folder, its title over its
//! main directory, how many Threads it has, then Remove, or Cancel and the
//! button that removes it with them; under them, why its last removal
//! stopped short. Each is a setting card.

use super::*;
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
    let actions = div().flex().items_center().gap(px(S3));
    let actions = match action {
        ProjectAction::Remove { enabled, ask } => actions.child(
            removal(("project-remove", index), "Remove".into(), !enabled, cx)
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
        } => actions
            .child(
                components::ghost_button(("project-cancel", index), "Cancel", cx)
                    .debug_selector(move || format!("project-cancel-{index}"))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        cancel(window, cx);
                    }),
            )
            .child(
                removal(("project-confirm", index), label, false, cx)
                    .debug_selector(move || format!("project-confirm-{index}"))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        confirm(window, cx);
                    }),
            ),
    };
    let identity = div()
        .flex()
        .flex_col()
        .gap(px(INSET_XS))
        .flex_1()
        .min_w_0()
        .child(
            components::text_ui()
                .truncate()
                .line_height(px(LH_MD))
                .font_weight(W_LABEL)
                .child(title),
        )
        // One line, cut from its start: a path's end names it.
        .child(
            sub_line(path)
                .font_family(FONT_CODE)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis_start(),
        )
        // Under the path: what the row's line says stays where it was.
        .children(refusal.map(|refusal| {
            sub_line(refusal)
                .debug_selector(move || format!("project-refusal-{index}"))
                .text_color(rgb(DANGER))
        }));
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

/// The Project card's destructive face.
fn removal(
    id: impl Into<gpui::ElementId>,
    label: SharedString,
    disabled: bool,
    cx: &App,
) -> Button {
    ferrite_ui::form::destructive_button(id, label, disabled, cx)
}
