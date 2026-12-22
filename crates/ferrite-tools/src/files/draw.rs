//! How Files is drawn: the tree, and beside it the file tabs and the open
//! file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ferrite_core::ThreadKey;
use ferrite_pane::preview::open_original;
use ferrite_ui::components::{icon_button, IconSize, Tip as _};
use ferrite_ui::file_row::{file_row, FileRowState};
use ferrite_ui::icons::{self, icon};
use ferrite_ui::pointer::Pointer as _;
use ferrite_ui::stop::focusable;
use ferrite_ui::tab_scroll::{self, Side};
use ferrite_ui::theme;
use gpui::component::button::Button;
use gpui::prelude::*;
use gpui::{
    div, px, rgb, ClickEvent, Context, Div, Entity, FocusHandle, MouseButton, MouseDownEvent, SharedString, Window,
};

use super::save::SaveState;
use super::tab::{Reading, TabBody, Unshown};
use super::tree::{Row as TreeRow, Status};
use super::{Files, FilesEvent, FilesInputs, FilesView, OpenFirst};
use crate::changes::ChangesView;

impl FilesView {
    /// The Files pane: the tree, and beside it the open file.
    fn pane(&self, inputs: FilesInputs, cx: &mut Context<Self>) -> Div {
        let FilesInputs { thread, stops, changes } = inputs;
        let Some(files) = self.files_ref(thread) else {
            return div().flex_1();
        };
        div()
            .debug_selector(|| "files".into())
            .flex()
            .flex_1()
            .min_h_0()
            .children(files.show_tree.then(|| self.files_tree(thread, files, cx)))
            .child({
                let strip = self.files_tabs(thread, &stops, files, cx);
                self.files_editor(thread, &changes, files, strip, cx)
            })
    }

    /// The open files, a strip over the editor (`Files::strip`).
    fn files_tabs(
        &self,
        thread: ThreadKey,
        stops: &HashMap<PathBuf, FocusHandle>,
        files: &Files,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        use theme::*;
        if files.strip().is_empty() {
            return None;
        }
        files.tab_scroll.settle(cx);
        // A tab's most is `SURFACE_TAB_MAX_W`, its close button and padding in it.
        let name_most = SURFACE_TAB_MAX_W - S4 - 2. * S2 - IconSize::Compact.side();
        let tabs = files.strip().iter().zip(files.stops()).enumerate().map(|(at, (tab, (_, semantics)))| {
            let active = files.active == Some(at);
            let dirty = matches!(&tab.body, TabBody::Code(editor) if editor.read(cx).is_dirty());
            let id = SharedString::from(format!("files-tab-{at}"));
            // A tab the Panel gave no stop is still drawn, off the row.
            let face = div().id(id.clone());
            let face = match stops.get(&tab.path) {
                Some(handle) => focusable(face, handle, &semantics),
                None => face,
            };
            face.debug_selector(move || id.to_string())
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(S2))
                .h(px(CTL))
                .pl(px(S4))
                .pr(px(S2))
                // Never wider than the row: beside the tree the row can be
                // narrower than a tab's most.
                .max_w(gpui::relative(1.))
                .rounded(px(R_CTL))
                .text_size(px(T_MD))
                .text_color(rgb(if active { TEXT } else { TEXT_2 }))
                .when(active, |tab| tab.bg(SEL))
                .when(tab.preview, |tab| tab.italic())
                .cursor_pointer()
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| view.select_tab(thread, at, cx)))
                .child(div().min_w_0().max_w(px(name_most)).truncate().child(semantics.name.clone()))
                .child(
                    icon_button(
                        format!("files-tab-close-{at}"),
                        if dirty { icons::CIRCLE_DASHED } else { icons::CLOSE },
                        IconSize::Compact,
                        "Close",
                        cx,
                    )
                    .tip("Close")
                    .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        view.close_tab(thread, at, cx);
                    })),
                )
        }).collect::<Vec<_>>();
        let chevron = |side: Side| {
            tab_scroll::chevron(
                "files-tabs",
                side,
                &files.tab_scroll,
                cx.listener(move |view, _: &ClickEvent, _, cx| {
                    if let Some(files) = view.files_of(thread) {
                        files.tab_scroll.ease(side, cx);
                    }
                    cx.notify();
                }),
                cx,
            )
        };
        Some(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .h(px(ROW + S2))
                .px(px(S2))
                .children(chevron(Side::Left))
                .child(
                    div()
                        .id("files-tabs")
                        .debug_selector(|| "files-tabs".into())
                        .flex()
                        .flex_1()
                        .min_w_0()
                        .gap(px(S1))
                        .overflow_x_scroll()
                        .track_scroll(&*files.tab_scroll)
                        .on_scroll_wheel(cx.listener(
                            move |view, event: &gpui::ScrollWheelEvent, window, cx| {
                                let wheeled = view
                                    .files_of(thread)
                                    .is_some_and(|files| files.tab_scroll.wheel(event, window));
                                if wheeled {
                                    cx.stop_propagation();
                                    cx.notify();
                                }
                            },
                        ))
                        .children(tabs),
                )
                .children(chevron(Side::Right)),
        )
    }

    fn files_editor(
        &self,
        thread: ThreadKey,
        changes: &Entity<ChangesView>,
        files: &Files,
        strip: Option<Div>,
        cx: &mut Context<Self>,
    ) -> Div {
        use theme::*;
        let column = div()
            .debug_selector(|| "files-editor".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .children(strip);
        let Some(tab) = files.active.map(|at| &files.tabs[at]) else {
            return column.child(
                div()
                    .debug_selector(|| "files-empty".into())
                    .flex()
                    .flex_col()
                    .flex_1()
                    .w_full()
                    .items_center()
                    .justify_center()
                    .gap(px(S4))
                    .px(px(S7))
                    .min_w_0()
                    .text_center()
                    .child(icon(icons::FOLDER, ICON + 4., TEXT_2))
                    .child(div().w_full().text_size(px(T_MD)).child("Open files appear here"))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .whitespace_normal()
                            .text_size(px(T_SM))
                            .text_color(rgb(TEXT_2))
                            .child("Pick a file in the tree, or click a file path in the conversation."),
                    ),
            );
        };
        let relative = tab.path.strip_prefix(files.tree.root()).unwrap_or(&tab.path);
        let relative_path = relative.to_string_lossy().into_owned();
        let changed = changes.read(cx).lists(thread, &relative_path);
        let text_action = |key: &'static str, label: &'static str| {
            div()
                .id(key)
                .debug_selector(move || key.into())
                .flex_shrink_0()
                .px(px(S2))
                .rounded(px(R_CTL))
                .cursor_pointer()
                .hover_control(key)
                .text_color(rgb(TEXT_2))
                .child(label)
        };
        // What the open file offers beyond its text: its save state, its
        // other face, its changes. The tree says which file it is.
        let save_state = match &tab.body {
            TabBody::Code(editor) => match editor.read(cx).save_state() {
                SaveState::Saving(_) => Some("Saving"),
                SaveState::Saved => Some("Saved"),
                _ => None,
            },
            _ => None,
        };
        let reading = !matches!(tab.reading, Reading::Plain);
        let actions = (save_state.is_some() || reading || changed).then(|| {
            div()
                .debug_selector(|| "files-actions".into())
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_end()
                .gap(px(S2))
                .h(px(ROW))
                .px(px(S4))
                .text_size(px(T_SM))
                .text_color(rgb(TEXT_2))
                .whitespace_nowrap()
                .children(save_state.map(|word| {
                    div().debug_selector(|| "files-save-state".into()).flex_shrink_0().child(word)
                }))
                .children(reading.then(|| {
                    let (key, label) = match tab.reading {
                        Reading::Rendered(_) => ("files-show-source", "Show source"),
                        _ => ("files-show-rendered", "Show rendered"),
                    };
                    let at = files.active.unwrap_or_default();
                    text_action(key, label).on_click(cx.listener(move |view, _: &ClickEvent, window, cx| {
                        view.toggle_reading(thread, at, window, cx)
                    }))
                }))
                .children(changed.then(|| {
                    let path = relative_path.clone();
                    text_action("files-show-changes", "Show changes").on_click(cx.listener(
                        move |_, _: &ClickEvent, _, cx| {
                            cx.emit(FilesEvent::ShowChanges { thread, path: path.clone() })
                        },
                    ))
                }))
        });
        let retry_path = tab.path.clone();
        let open_path = tab.path.clone();
        let body = match (&tab.body, &tab.reading) {
            (TabBody::Code(_), Reading::Rendered(rendered)) => div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(
                    div()
                        .id("files-prose")
                        .debug_selector(|| "files-prose".into())
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&rendered.scroll)
                        .px(px(S6))
                        .pt(px(S6))
                        .pb(px(S4))
                        .text_size(px(T_MD))
                        .line_height(px(LH_TX))
                        .child(
                            ferrite_pane::rich::Markdown::new(
                                format!("files-{}", tab.path.display()),
                                rendered.markup.clone(),
                                rendered.cache.clone(),
                            )
                            .find(rendered.find.as_ref().and_then(|find| find.bar.marks(0))),
                        ),
                )
                .children(rendered.find.as_ref().map(|find| find.bar.bar(cx)))
                .on_action(cx.listener(move |view, _: &ferrite_pane::find::Next, _, cx| {
                    view.step_rendered_find(thread, true, cx)
                }))
                .on_action(cx.listener(move |view, _: &ferrite_pane::find::Previous, _, cx| {
                    view.step_rendered_find(thread, false, cx)
                }))
                .on_action(cx.listener(move |view, _: &ferrite_pane::find::Close, window, cx| {
                    view.close_rendered_find(thread, window, cx)
                }))
                .into_any_element(),
            (TabBody::Code(editor), _) => div().flex_1().min_h_0().child(editor.clone()).into_any_element(),
            (TabBody::Unshown(why), _) => {
                let why = why.clone();
                div()
                    .debug_selector(|| "files-unshown".into())
                    .flex()
                    .flex_col()
                    .flex_1()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .justify_center()
                    .gap(px(S4))
                    .px(px(S7))
                    .text_center()
                    .text_size(px(T_MD))
                    .text_color(rgb(TEXT_2))
                    .child(div().w_full().whitespace_normal().child(why.note().to_owned()))
                    .when(
                        matches!(why, Unshown::Binary(_)) && files.remote.is_none(),
                        |note| {
                            note.child(
                                div()
                                    .text_size(px(T_SM))
                                    .child("It has no text to show here."),
                            )
                            .child(
                                ferrite_ui::components::text_button(
                                    "files-open-original",
                                    ferrite_ui::components::ButtonKind::Primary,
                                    "Open in default app",
                                    false,
                                    cx,
                                )
                                    .debug_selector(|| "files-open-original".into())
                                    .on_click({
                                        let file = open_path.clone();
                                        cx.listener(move |_, _: &ClickEvent, window, cx| {
                                            open_original(&file, window, cx)
                                        })
                                    }),
                            )
                        },
                    )
                    .when(matches!(why, Unshown::Unreadable | Unshown::Remote(_)), |note| {
                        note.child(
                            ferrite_ui::components::text_button(
                                "files-retry",
                                ferrite_ui::components::ButtonKind::Plain,
                                "Try again",
                                false,
                                cx,
                            )
                                .debug_selector(|| "files-retry".into())
                                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                    if let Some(at) = view.files_ref(thread).and_then(|files| {
                                        files.tabs.iter().position(|tab| tab.path == retry_path)
                                    }) {
                                        view.reload_tab(thread, at, cx);
                                    }
                                })),
                        )
                    })
                    .into_any_element()
            }
        };
        column.children(actions).child(body)
    }

    /// The tree, the prototype's: `FILES_TREE_W` at the Panel's left on a
    /// hairline, a file row each (`.frow`, Geist Mono 12 in `TEXT_2`, `S6`
    /// in and `S5` more a level), the open file's on `SEL` in `TEXT`, a
    /// changed file's name in git's ink. Go to file (⌘P) shows its filter
    /// over it until a file opens. A right-click off the rows opens the
    /// Files menu.
    fn files_tree(&self, thread: ThreadKey, files: &Files, cx: &mut Context<Self>) -> Div {
        use theme::*;
        let empty = files.filter.read(cx).text().is_empty();
        let field = (files.finding || !empty).then(|| {
            div()
                .debug_selector(|| "files-filter".into())
                .relative()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(S3))
                .h(px(ROW))
                .m(px(S2))
                .px(px(S3))
                .rounded(px(R_CTL))
                .bg(HOVER)
                .on_action(cx.listener(move |view, _: &OpenFirst, _, cx| {
                    view.open_first_match(thread, cx)
                }))
                .child(icon(icons::SEARCH, ICON_SM, TEXT_3))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(T_SM))
                        .child(files.filter.clone())
                        .when(empty, |line| {
                            line.child(
                                div()
                                    .debug_selector(|| "files-filter-placeholder".into())
                                    .absolute()
                                    .top_0()
                                    .left_0()
                                    .text_color(rgb(TEXT_3))
                                    .child("Go to file, or ? to search"),
                            )
                        }),
                )
        });
        let listing = files.tree.rows();
        let active = files.active_path().map(Path::to_path_buf);
        let body = div()
            .id("files-tree-scroll")
            .debug_selector(|| "files-tree".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&files.tree_scroll)
            .children(
                listing
                    .rows
                    .into_iter()
                    .enumerate()
                    .map(|(at, row)| self.tree_row(thread, at, row, active.as_deref(), cx)),
            )
            .children(listing.note.map(|note| {
                div()
                    .debug_selector(|| "files-tree-note".into())
                    .flex_shrink_0()
                    .px(px(S6))
                    .py(px(S4))
                    .text_size(px(T_SM))
                    .text_color(rgb(TEXT_3))
                    .child(SharedString::from(note))
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |_, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    cx.emit(FilesEvent::More { thread, at: event.position });
                }),
            );
        div()
            .debug_selector(|| "files-tree-column".into())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(FILES_TREE_W))
            .h_full()
            .border_r_1()
            .border_color(LINE)
            .children(field)
            .child(body)
    }

    fn tree_row(
        &self,
        thread: ThreadKey,
        at: usize,
        row: TreeRow,
        active: Option<&Path>,
        cx: &mut Context<Self>,
    ) -> Button {
        use theme::*;
        let path = row.entry.path.clone();
        let state = if active == Some(path.as_path()) {
            FileRowState::Picked
        } else {
            FileRowState::Rest
        };
        // A changed file's name is inked as git sees it.
        let ink = match row.status {
            Some(Status::Added) => OK,
            Some(Status::Modified) => WARN,
            Some(Status::Deleted) => DANGER,
            None => state.ink(),
        };
        let id = SharedString::from(format!("files-row-{at}"));
        let dir = row.entry.dir;
        let (press, menu_path) = (path.clone(), path);
        let line = row.hit.as_ref().map(|hit| hit.line);
        let name = match line {
            Some(line) => format!("{}:{line}", row.entry.name),
            None => row.entry.name,
        };
        let name = div()
            .min_w_0()
            .truncate()
            .text_color(rgb(ink))
            .child(SharedString::from(name))
            .into_any_element();
        let matched = row.hit.map(|hit| SharedString::from(hit.text));
        let parts = std::iter::once(name).chain(matched.clone().map(|text| {
            div().flex_1().min_w_0().truncate().text_color(rgb(TEXT_3)).child(text).into_any_element()
        }));
        file_row(id.clone(), state, parts, cx)
            .when_some(matched, |row, text| row.tip(text))
            .debug_selector(move || id.to_string())
            .flex_shrink_0()
            .pl(px(S5 + S1 + row.depth as f32 * S5))
            .on_click(cx.listener(move |view, event: &ClickEvent, _, cx| {
                let Some(files) = view.files_of(thread) else {
                    return;
                };
                if dir {
                    files.tree.toggle(&press);
                    if files.remote.is_some() {
                        view.read_tree(thread, cx);
                    }
                    cx.notify();
                } else {
                    // A second press keeps the tab (`ClickEvent::click_count`).
                    let keep = event.click_count() >= 2;
                    cx.emit(FilesEvent::Open { thread, path: press.clone(), line, keep });
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |view, event: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    if let Some(files) = view.files_of(thread) {
                        files.pressed = Some(menu_path.clone());
                    }
                    cx.emit(FilesEvent::Menu { thread, at: event.position });
                }),
            )
    }
}

impl Render for FilesView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        match self.inputs.read(&(), cx) {
            Some(inputs) => self.pane(inputs, cx),
            None => div().flex_1(),
        }
    }
}
