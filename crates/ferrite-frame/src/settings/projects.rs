//! Settings › Projects' rows: the Project's folder, its title over its
//! main directory, how many Threads it has, then Remove, or Cancel and the
//! button that removes it with them; under them, why its last removal
//! stopped short. The row keeps a setting row's air.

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
                quiet_button(("project-cancel", index), "Cancel".into(), cx)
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
    let line = div()
        .flex()
        .items_center()
        .gap(px(SETTINGS_ROW_GAP))
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap(px(S5))
                .child(icon(icons::FOLDER, ICON, TEXT_2).flex_shrink_0())
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .child(
                            components::text_ui()
                                .truncate()
                                .text_size(px(T_MD))
                                .text_color(rgb(TEXT))
                                .child(title),
                        )
                        // One line, cut from its start: a path's end names it.
                        .child(
                            components::text_ui()
                                .font_family(FONT_CODE)
                                .text_color(rgb(TEXT_2))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis_start()
                                .child(path),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(CH))
                .child(components::tabular(
                    components::text_ui()
                        .debug_selector(move || format!("project-count-{index}"))
                        .text_color(rgb(if running { WORK } else { TEXT_2 }))
                        .child(count),
                ))
                .child(actions),
        );
    div()
        .flex()
        .flex_col()
        .px(px(S4))
        .py(px(S4))
        .child(line)
        // Under the title, across the row: what the row's line says stays
        // where it was.
        .children(refusal.map(|refusal| {
            components::text_ui()
                .debug_selector(move || format!("project-refusal-{index}"))
                .pl(px(ICON + S5))
                .pt(px(S2))
                .text_size(px(T_SM))
                .line_height(px(LH_SM))
                .text_color(rgb(DANGER))
                .child(refusal)
        }))
}

/// The Project card's destructive face, at a Settings button's size.
fn removal(
    id: impl Into<gpui::ElementId>,
    label: SharedString,
    disabled: bool,
    cx: &App,
) -> Button {
    ferrite_ui::form::destructive_button(id, label, disabled, cx)
        .h(px(CTL_SM))
        .px(px(S5))
        .rounded(px(R_CTL))
}
