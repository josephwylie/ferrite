//! How Files is drawn: the tree, and beside it the file tabs and the open
//! file.

use std::collections::HashMap;
use std::path::PathBuf;

use ferrite_core::ThreadKey;
use ferrite_pane::preview::open_original;
use ferrite_ui::components::{fold_chevron, icon_button, icon_button_as, match_highlights, ContextPress as _, IconSize, IconState, MenuDoor, Tip as _};
use ferrite_ui::file_row::{file_row, FileRowState};
use ferrite_ui::icons::{self, icon};
use ferrite_ui::resize::{resize_edge, ResizeEdge};
use ferrite_ui::stop::focusable;
use ferrite_ui::surface_head::{surface_head, SurfaceHead};
use ferrite_ui::tab_scroll::{self, Shown, Side};
use ferrite_ui::theme;
use gpui::component::button::Button;
use gpui::prelude::*;
use gpui::{
    div, px, rgb, ClickEvent, Context, Div, DragMoveEvent, Entity, FocusHandle, MouseButton,
    MouseUpEvent, ScrollWheelEvent, SharedString, StyledText, Window,
};

use super::save::SaveState;
use super::tab::{Reading, TabBody, Unshown};
use super::tree::{Row as TreeRow, Status};
use super::{ClearFilter, Files, FilesEvent, FilesInputs, FilesView, OpenFirst, Verb};
use crate::changes::ChangesView;

impl FilesView {
    /// The Files pane: the open file's row, and under it the tree beside
    /// the file.
    fn pane(&self, inputs: FilesInputs, cx: &mut Context<Self>) -> Div {
        let FilesInputs { thread, stops, changes, more } = inputs;
        let Some(files) = self.files_ref(thread) else {
            return div().flex_1();
        };
        let strip = self.files_tabs(thread, &stops, files, cx);
        div()
            .debug_selector(|| "files".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(self.head(thread, &changes, more, files, cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .children(files.show_tree.then(|| self.files_tree(thread, files, cx)))
                    .child(self.files_editor(thread, files, strip, cx))
                    .on_drag_move(cx.listener(|view, event: &DragMoveEvent<ResizeEdge>, _, cx| {
                        if event.drag(cx).0 != TREE_EDGE {
                            return;
                        }
                        let most = f32::from(event.bounds.size.width) - theme::FILES_TREE_W;
                        let at = f32::from(event.event.position.x - event.bounds.left());
                        view.set_tree_w(at.min(most), cx);
                    })),
            )
    }

    /// The row under the Panel's tabs: the shown file's name and how its
    /// save stands, then what can be done with it, then the tree's.
    fn head(
        &self,
        thread: ThreadKey,
        changes: &Entity<ChangesView>,
        more: MenuDoor,
        files: &Files,
        cx: &Context<Self>,
    ) -> SurfaceHead {
        use theme::*;
        let button = |id: &'static str, glyph, label: &'static str, state| {
            icon_button_as(id, glyph, IconSize::Standard, label, state, cx).tip(label)
        };
        let run = |verb: Verb| {
            cx.listener(move |view, _: &ClickEvent, _, cx| view.run_verb(thread, verb, cx))
        };
        let mut head = surface_head("files-head");
        if let Some((at, tab)) = files.active.map(|at| (at, &files.tabs[at])) {
            let relative = files.relative(&tab.path);
            head = head.loading(matches!(tab.unshown(cx), Some(Unshown::Loading))).lead(
                div()
                    .id("files-name")
                    .debug_selector(|| "files-name".into())
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(TEXT))
                    .tip(relative.clone())
                    .child(SharedString::from(tab.name())),
            );
            if let TabBody::Code(editor) = &tab.body {
                let editor = editor.read(cx);
                let word = match editor.save_state() {
                    SaveState::Saving(_) => Some(("Saving", TEXT_3)),
                    _ if editor.is_gone() => Some(("Deleted", DANGER)),
                    SaveState::Saved => Some(("Saved", TEXT_3)),
                    _ => None,
                };
                if let Some((word, ink)) = word {
                    head = head.lead(
                        div()
                            .debug_selector(|| "files-save-state".into())
                            .flex_shrink_0()
                            .text_color(rgb(ink))
                            .child(word),
                    );
                }
                if changes.read(cx).lists(thread, &relative) {
                    head = head.action(
                        button("files-show-changes", icons::DIFF, "Show changes", IconState::Plain).on_click(
                            cx.listener(move |_, _: &ClickEvent, _, cx| {
                                cx.emit(FilesEvent::ShowChanges { thread, path: relative.clone() })
                            }),
                        ),
                    );
                }
                let other = match tab.reading {
                    Reading::Plain => None,
                    Reading::Source => Some(("files-show-rendered", icons::EYE, "Show rendered")),
                    Reading::Rendered(_) | Reading::Table(_) => Some(("files-show-source", icons::CODE, "Show source")),
                };
                if let Some((id, glyph, label)) = other {
                    head = head.action(button(id, glyph, label, IconState::Plain).on_click(cx.listener(
                        move |view, _: &ClickEvent, window, cx| view.toggle_reading(thread, at, window, cx),
                    )));
                }
                if tab.shown_editor().is_some() {
                    let state = IconState::Toggle(files.settings.wrap);
                    head = head.action(
                        button("files-wrap", icons::TEXT_WRAP, "Word wrap", state)
                            .on_click(run(Verb::ToggleWrap)),
                    );
                }
                head = head.action(
                    button("files-copy", icons::COPY, "Copy contents", IconState::Plain)
                        .on_click(run(Verb::CopyContents)),
                );
            }
        }
        let tree = IconState::Toggle(files.show_tree);
        let press_more = cx.listener(move |_, _: &(), _, cx| cx.emit(FilesEvent::MoreButton { thread }));
        head.action(button("files-toggle-tree", icons::LIST, "File tree", tree).on_click(run(Verb::ToggleTree)))
            .action(more.button(
                icon_button("files-more", icons::ELLIPSIS, IconSize::Standard, "More file actions", cx),
                "More",
                move |window, cx| press_more(&(), window, cx),
            ))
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
        let shown = files.active.map(|at| Shown { thread, at, tabs: files.tabs.len() });
        let tail = files.tab_scroll.settle(shown, cx);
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
                        .children(tabs)
                        .child(tail),
                )
                .children(chevron(Side::Right)),
        )
    }

    fn files_editor(
        &self,
        thread: ThreadKey,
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
        let retry_path = tab.path.clone();
        let open_path = tab.path.clone();
        let body = match (&tab.body, &tab.reading) {
            (TabBody::Code(_), Reading::Table(table)) => table.draw(),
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
            (TabBody::Pdf(pdf), _) if pdf.read(cx).unshown().is_none() => {
                div().flex_1().min_h_0().child(pdf.clone()).into_any_element()
            }
            (TabBody::Pdf(_) | TabBody::Unshown(_), _) => {
                let why = tab.unshown(cx).cloned().unwrap_or(Unshown::Unreadable);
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
                        matches!(why, Unshown::Binary(_) | Unshown::Pdf(_)) && files.remote.is_none(),
                        |note| {
                            note.when(matches!(why, Unshown::Binary(_)), |note| {
                                note.child(
                                    div().text_size(px(T_SM)).child("It has no text to show here."),
                                )
                            })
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
        column.child(
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                // The Panel's own text does not wrap; a file's does.
                .whitespace_normal()
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |view, event: &MouseUpEvent, window, cx| {
                        view.offer_cite(thread, event.position, window, cx)
                    }),
                )
                .on_scroll_wheel(cx.listener(|view, _: &ScrollWheelEvent, _, cx| view.withdraw_cite(cx)))
                .child(body)
                .children(self.cite_float(thread, cx)),
        )
    }

    /// The tree at the Panel's left, as wide as its right edge was dragged:
    /// the filter, then a file row each (`.frow`, Geist Mono 12 in
    /// `TEXT_2`, `S5` more a level), a folder's chevron turned as it
    /// stands, the open file's row on `SEL` in `TEXT`, a changed file's
    /// name in git's ink. A right-click off the rows opens the Files menu.
    fn files_tree(&self, thread: ThreadKey, files: &Files, cx: &mut Context<Self>) -> Div {
        use theme::*;
        let empty = files.filter.read(cx).text().is_empty();
        let field = div()
            .debug_selector(|| "files-filter".into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(S3))
            .h(px(ROW))
            .mx(px(S4))
            .mb(px(S2))
            .px(px(S3))
            .rounded(px(R_CTL))
            .bg(HOVER)
            .on_action(cx.listener(move |view, _: &OpenFirst, _, cx| view.open_first_match(thread, cx)))
            .on_action(cx.listener(move |view, _: &ClearFilter, _, cx| view.clear_filter(thread, cx)))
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
                                .w_full()
                                .truncate()
                                .text_color(rgb(TEXT_3))
                                .child("Filter, ? to search"),
                        )
                    }),
            );
        let listing = files.tree.rows();
        let shown = files.active.map(|at| &files.tabs[at]);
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
                    .map(|(at, row)| {
                        // Among a search's matches, the one the file was opened at.
                        let picked = shown.is_some_and(|tab| {
                            tab.path == row.entry.path && row.hit.as_ref().is_none_or(|hit| tab.line == Some(hit.line))
                        });
                        self.tree_row(thread, at, row, picked, cx)
                    }),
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
            .context_press({
                let files = cx.entity();
                move |at, _, cx| files.update(cx, |_, cx| cx.emit(FilesEvent::More { thread, at }))
            });
        div()
            .debug_selector(|| "files-tree-column".into())
            .relative()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(self.tree_w))
            // A Panel narrowed since the drag still shows both.
            .max_w(gpui::relative(0.6))
            .h_full()
            .border_r_1()
            .border_color(LINE)
            .child(field)
            .child(body)
            .child(
                resize_edge(TREE_EDGE, {
                    let files = cx.entity();
                    move |_, cx| files.update(cx, |view, cx| view.set_tree_w(FILES_TREE_W, cx))
                })
                .right_0(),
            )
    }

    fn tree_row(
        &self,
        thread: ThreadKey,
        at: usize,
        row: TreeRow,
        picked: bool,
        cx: &mut Context<Self>,
    ) -> Button {
        use theme::*;
        let path = row.entry.path.clone();
        let state = if picked { FileRowState::Picked } else { FileRowState::Rest };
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
        let whole = row.hit.as_ref().map(|hit| SharedString::from(hit.text.clone()));
        let parts = std::iter::once(name).chain(row.hit.map(|hit| {
            let marks = match_highlights(&hit.matched, false);
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(TEXT_3))
                .child(StyledText::new(hit.excerpt).with_highlights(marks))
                .into_any_element()
        }));
        let fold = div().flex().flex_shrink_0().w(px(ICON_SM)).children(
            dir.then(|| fold_chevron(SharedString::from(format!("files-fold-{}", press.display())), row.expanded, ICON_SM, TEXT_3)),
        );
        let parts = std::iter::once(fold.into_any_element()).chain(parts);
        file_row(id.clone(), state, parts, cx)
            .when_some(whole, |row, line| row.tip(line))
            .debug_selector(move || id.to_string())
            .flex_shrink_0()
            .pl(px(S4 + row.depth as f32 * S5))
            .pr(px(S4))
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
            .context_press({
                let files = cx.entity();
                move |at, _, cx| {
                    files.update(cx, |view, cx| {
                        if let Some(files) = view.files_of(thread) {
                            files.pressed = Some(menu_path.clone());
                        }
                        cx.emit(FilesEvent::Menu { thread, at });
                    })
                }
            })
    }
}

/// The tree's right edge.
const TREE_EDGE: &str = "files-tree-edge";

impl Render for FilesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pane = match self.inputs.read(&(), cx) {
            Some(inputs) => self.pane(inputs, cx),
            None => div().flex_1(),
        };
        if self.tabs_scrolling(cx) {
            window.request_animation_frame();
        }
        pane
    }
}
