use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    div, px, rgb, AnyElement, App, Div, Entity, KeyDownEvent, MouseButton, SharedString,
    Window,
};

use gpui::component::button::Button;
use gpui::component::input::{Input, InputState};
use gpui::component::menu::{DropdownMenu, PopupMenuItem};
use gpui::component::{Disableable, Selectable, Sizable};

use ferrite_ui::components::{self, MenuItem};
use ferrite_ui::controls;
use ferrite_ui::frame::settings::{Control, GivesWay, Group, Page, PageKey, Row, CLI_DEFAULT};
use ferrite_ui::frame::SettingsSheet;
use ferrite_ui::icons::{self, icon};
use ferrite_ui::pointer::Pointer;
use ferrite_ui::sheet::{sheet, sheet_close, Drawn};
use ferrite_ui::theme::*;

mod connections;
mod projects;

/// The Settings sheet, the prototype's `.sheet`: the sheet recipe at
/// `SETTINGS_W` × `SETTINGS_H` (capped to the window), its sidebar beside
/// its page and no head.
fn settings_sheet() -> Div {
    sheet(SETTINGS_W, SETTINGS_H).flex_row()
}

/// The searchable Settings sheet's card, for the Cockpit's sheet host to
/// lay over its veil, and the connection form above both while one is
/// being edited. The close button closes it; ↑/↓ step the sidebar's pages
/// while the sheet itself holds focus (a field or a control keeps its own
/// arrows).
pub fn draw(sheet: SettingsSheet, window: &mut Window, cx: &mut App) -> Drawn {
    let SettingsSheet {
        pages,
        selected,
        search,
        focus,
        select,
        step,
        close,
    } = sheet;
    let connection_form = pages
        .iter()
        .flat_map(|page| &page.groups)
        .flat_map(|group| &group.rows)
        .find_map(|row| match &row.control {
            Control::ConnectionForm(
                form @ ferrite_ui::frame::settings::ConnectionForm::Editing { .. },
            ) => Some(form.clone()),
            _ => None,
        });
    let body = body(pages, selected, &search, select, window, cx);
    let card = settings_sheet()
        .id("settings-card")
        .debug_selector(|| "settings-card".into())
        .track_focus(&focus)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            let delta = match event.keystroke.key.as_str() {
                "up" => -1,
                "down" => 1,
                _ => return,
            };
            if event.keystroke.modifiers.modified() || !focus.is_focused(window) {
                return;
            }
            cx.stop_propagation();
            step(delta, window, cx);
        })
        .relative()
        .child(body)
        // The prototype's sheet has no head; its one close control keeps
        // the page's top right corner.
        .child(
            div().absolute().top(px(S4)).right(px(S4)).child(
                sheet_close("settings-close", "Close settings", cx).on_click(
                    move |_, window, cx| {
                        cx.stop_propagation();
                        close(window, cx);
                    },
                ),
            ),
        );
    Drawn {
        card,
        above: connection_form.map(|form| connections::form(form, window, cx)),
    }
}

/// What the content column shows: the selected page, or, while the search
/// holds a query, every matching row of every page, each group labelled
/// `Page · Group`.
struct Shown {
    title: SharedString,
    /// What the page's settings apply to; a search's results say none.
    scope: Option<SharedString>,
    groups: Vec<(Option<SharedString>, Group)>,
    /// The pages with a match (all of them without a query).
    hit: Vec<PageKey>,
}

fn shown(pages: &[Page], selected: PageKey, query: &str) -> Shown {
    if query.is_empty() {
        let page = pages.iter().find(|page| page.key == selected);
        return Shown {
            title: selected.title().into(),
            scope: page.and_then(|page| page.scope.clone()),
            groups: page
                .map(|page| {
                    page.groups
                        .iter()
                        .map(|group| (group.title.map(SharedString::from), group.clone()))
                        .collect()
                })
                .unwrap_or_default(),
            hit: PageKey::ALL.to_vec(),
        };
    }
    let mut groups = Vec::new();
    let mut hit = Vec::new();
    for page in pages {
        for group in &page.groups {
            let rows: Vec<Row> = group
                .rows
                .iter()
                .filter(|row| row.matches(query, page.key.title(), group.title))
                .cloned()
                .collect();
            // An empty list is found by its page and group, as its rows
            // would be, and says that it is empty.
            let empty_named = group.rows.is_empty()
                && group.note.is_some()
                && std::iter::once(page.key.title())
                    .chain(group.title)
                    .any(|name| name.to_lowercase().contains(&query.to_lowercase()));
            if rows.is_empty() && !empty_named {
                continue;
            }
            if !hit.contains(&page.key) {
                hit.push(page.key);
            }
            let label = match group.title {
                Some(title) => format!("{} · {title}", page.key.title()),
                None => page.key.title().to_string(),
            };
            groups.push((
                Some(label.into()),
                Group {
                    rows,
                    ..group.clone()
                },
            ));
        }
    }
    Shown {
        title: "Search results".into(),
        scope: None,
        groups,
        hit,
    }
}

/// The Settings body: the sidebar (the search line, then the pages) beside
/// the selected page, or the search's results.
fn body(
    pages: Vec<Page>,
    selected: PageKey,
    search: &Entity<InputState>,
    select: Rc<dyn Fn(PageKey, &mut Window, &mut App)>,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let query = search.read(cx).value().trim().to_string();
    let shown = shown(&pages, selected, &query);
    let searching = !query.is_empty();
    let nav_row = |key: PageKey, cx: &App| {
        let select = select.clone();
        nav_row(
            key,
            !searching && key == selected,
            shown.hit.contains(&key),
            cx,
        )
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            select(key, window, cx);
        })
    };
    // The prototype's `aside`: `SUNKEN`, its rows the float's.
    let sidebar = div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .gap(px(HAIRLINE_W))
        .w(px(SETTINGS_SIDEBAR_W))
        .min_h_0()
        .py(px(S4))
        .px(px(S2))
        .bg(rgb(SUNKEN))
        .child(search_field(search, window, cx))
        .children(PageKey::ALL.map(|key| nav_row(key, cx)));

    // The first heading is the page's own when its first group has none.
    let untitled = shown.groups.first().is_none_or(|(label, _)| label.is_none());
    let content = div()
        .id("settings-content")
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .overflow_y_scroll()
        .p(px(S7))
        .gap(px(S4))
        .when(untitled, |page| {
            page.child(components::section_label(shown.title.clone()).pb_0())
        })
        // Atop the page, as T3 Code's settings say the environment they
        // apply to.
        .children(shown.scope.clone().map(|scope| {
            sub_line(scope).debug_selector(|| "settings-scope".into())
        }))
        .when(searching && shown.groups.is_empty(), |list| {
            list.child(sub_line("No matching settings"))
        })
        .children(shown.groups.iter().enumerate().map(|(at, (label, group))| {
            group_rows(label.clone(), group, at > 0 || untitled, window, cx)
        }));

    // The page scrolls under a fade at its foot, so a row cut by the
    // sheet's edge reads as more below rather than as clipped.
    let ground: gpui::Hsla = rgb(SURFACE).into();
    let content = div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .child(content)
        .child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .bottom_0()
                .h(px(S7))
                // GPUI's clip is square, so the fade rounds its own corner
                // or paints past the sheet's.
                .rounded_br(px(R_PANE))
                .bg(gpui::linear_gradient(
                    180.,
                    gpui::linear_color_stop(gpui::Hsla { a: 0., ..ground }, 0.),
                    gpui::linear_color_stop(ground, 1.),
                )),
        );
    div()
        .flex()
        .flex_1()
        .min_w_0()
        .min_h_0()
        .child(sidebar)
        .child(content)
}

/// A line under a heading or a setting's name: 12px `TEXT_3` (the
/// prototype's `.set .sub`).
fn sub_line(text: impl Into<SharedString>) -> Div {
    components::text_ui()
        .text_size(px(T_SM))
        .line_height(px(LH_SM))
        .text_color(rgb(TEXT_3))
        .child(text.into())
}

/// The search line atop the sidebar, the prototype's search field
/// (`.nav-search .field`): the `search` icon, then the field, on a `HOVER`
/// box `CTL` high at `R_CTL`, `S4` in.
fn search_field(search: &Entity<InputState>, window: &Window, cx: &App) -> Div {
    let focused = gpui::Focusable::focus_handle(search.read(cx), cx).is_focused(window);
    div()
        .debug_selector(|| "settings-search".into())
        .when(focused, |field| field.debug_selector(|| "settings-search-focused".into()))
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(S3))
        .h(px(CTL))
        .mb(px(S2))
        .px(px(S4))
        .rounded(px(R_CTL))
        .bg(HOVER)
        .text_size(px(T_SM))
        .child(icon(icons::SEARCH, ICON_SM, TEXT_3))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Input::new(search).appearance(false).small().cleanable(true)),
        )
}

/// A sidebar row, the float's row (`components::row_button`): the page's
/// name, the page shown lit. While a search runs, a page with no match
/// reads `TEXT_3`.
fn nav_row(key: PageKey, selected: bool, hit: bool, cx: &App) -> Button {
    let name = div()
        .when(!hit, |name| name.text_color(rgb(TEXT_3)))
        .child(key.title());
    components::row_button(key.selector(), name, selected, cx)
        .debug_selector(move || key.selector().into())
        .accessibility_label(key.title())
}

/// A group: its label (and a provider's mark) as the page's heading
/// (`components::section_label`, `S5` above it after another group), then
/// its rows, each a setting card (`set_card`).
fn group_rows(
    label: Option<SharedString>,
    group: &Group,
    after: bool,
    window: &mut Window,
    cx: &mut App,
) -> Div {
    let heading = label.map(|label| {
        components::section_label("")
            .pb_0()
            .flex()
            .items_center()
            .gap(px(S3))
            .children(group.mark.map(|(path, ink)| icon(path, ICON_SM, ink)))
            .child(section_words(&label))
    });
    let list = div()
        .flex()
        .flex_col()
        .gap(px(S4))
        .when(after, |list| list.mt(px(S5)))
        .children(heading);
    if group.rows.iter().any(|row| {
        matches!(
            row.control,
            Control::ConnectionForm(_) | Control::ConnectionRow(_)
        )
    }) {
        return list.child(connections::group(group, cx));
    }
    list.children(
        group
            .rows
            .iter()
            .map(|row| setting_row(row, window, cx).into_any_element()),
    )
    // What an empty list says, in a sentence, where its rows would be.
    .children(group.note.clone().map(sub_line))
}

/// The prototype's setting card (`.set`): at least 62 high, `S5` in and
/// between its parts, `R_CARD`, a `LINE` hairline inside it.
fn set_card() -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(S5))
        .min_h(px(SETTINGS_CARD_H))
        .px(px(S5))
        .py(px(S4))
        .rounded(px(R_CARD))
        .shadow(components::inset_ring(LINE))
}

/// `Page · Group`, the `·` in structure ink.
fn section_words(label: &str) -> Div {
    let mut line = div().flex().items_center().gap(px(CH));
    for (at, part) in label.split(" · ").enumerate() {
        if at > 0 {
            line = line.child(div().text_color(rgb(TEXT_3)).child("·"));
        }
        line = line.child(SharedString::from(part.to_string()));
    }
    line
}

/// A setting card's mark, the prototype's `.set .ico`: `glyph` in
/// `TEXT_2` on a 36 `HOVER` square at `R_CTL` with a `LINE` hairline, and a
/// status dot in `dot` at its foot's corner, ringed with the sheet's ground.
fn set_icon(glyph: &'static str, dot: Option<u32>) -> Div {
    div()
        .relative()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(SETTINGS_ICON))
        .rounded(px(R_CTL))
        .bg(HOVER)
        .shadow(components::inset_ring(LINE))
        .child(icon(glyph, ICON, TEXT_2))
        .children(dot.map(|ink| {
            div()
                .absolute()
                .right(px(-INSET_XS))
                .bottom(px(-INSET_XS))
                .size(px(DOT))
                .rounded_full()
                .bg(rgb(ink))
                .shadow(vec![gpui::BoxShadow {
                    inset: false,
                    color: rgb(SURFACE).into(),
                    offset: gpui::point(px(0.), px(0.)),
                    blur_radius: px(0.),
                    spread_radius: px(S1),
                }])
        }))
}

/// One setting: its card, the name over its hint at the left, the control
/// right and centred.
fn setting_row(row: &Row, window: &mut Window, cx: &mut App) -> AnyElement {
    match &row.control {
        Control::ConnectionForm(form) => return connections::form(form.clone(), window, cx),
        Control::ConnectionRow(connection) => {
            return connections::row(connection.clone(), cx).into_any_element()
        }
        Control::Project(project) => {
            return projects::row(row.title.clone(), project.clone(), cx).into_any_element()
        }
        _ => {}
    }
    let hinted = !row.hint.is_empty();
    let gives_way = row.gives_way();
    set_card()
        .justify_between()
        // A dependent setting stands under its parent, indented.
        .when(row.nested, |card| card.ml(px(SETTINGS_NEST)))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(INSET_XS))
                .min_w_0()
                .debug_selector({
                    let title = row.title.clone();
                    move || format!("settings-label-{title}")
                })
                .map(|text| match gives_way {
                    GivesWay::FactValue => text.flex_shrink_0().w(px(SETTINGS_FACT_KEY_W)),
                    GivesWay::ActionValue => text.flex_shrink_0(),
                    GivesWay::Label => text.flex_1(),
                })
                .child(
                    components::text_ui()
                        .truncate()
                        .line_height(px(LH_MD))
                        .font_weight(W_LABEL)
                        .child(row.title.clone()),
                )
                .when(hinted, |text| text.child(hint(row))),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_end()
                .map(|control| match gives_way {
                    GivesWay::Label => control.flex_shrink_0(),
                    GivesWay::FactValue | GivesWay::ActionValue => control.flex_1().min_w_0(),
                })
                .child(control(row, window, cx)),
        )
        .into_any_element()
}

/// A setting's description (`sub_line`), wrapping to a second line where
/// it needs one. A row whose hint opens with a chord (`Row::keys`) draws it
/// as keys first (`components::key_combo`: `⌘B` on macOS, `⌃B` elsewhere).
fn hint(row: &Row) -> Div {
    let line = sub_line(row.hint.clone()).min_w_0();
    match &row.keys {
        Some(keys) => sub_line("")
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(S2))
            .child(components::key_combo(keys, TEXT_3))
            .child(row.hint.clone()),
        None => line,
    }
}

/// A row's control, drawn from what the Cockpit says it is.
fn control(row: &Row, window: &mut Window, cx: &mut App) -> AnyElement {
    let title = row.title.clone();
    match row.control.clone() {
        Control::ConnectionForm(form) => connections::form(form, window, cx).into_any_element(),
        Control::ConnectionRow(connection) => connections::row(connection, cx).into_any_element(),
        Control::Project(project) => projects::row(title, project, cx).into_any_element(),
        // Two options: a token each, the chosen one inverse.
        // A short choice: a segmented control, the chosen segment lit.
        Control::Tokens { id, options, pick } => controls::segments(false)
            .children(
                options
                    .into_iter()
                    .enumerate()
                    .map(|(at, (label, selected))| {
                        let pick = pick.clone();
                        controls::segment((id, at), label, selected, false, cx).on_click(
                            move |_, _, cx| {
                                cx.stop_propagation();
                                pick(at, cx);
                            },
                        )
                    }),
            )
            .into_any_element(),
        // A choice from a list: the current value and a chevron, as wide as
        // its value (at most `SETTINGS_MENU_MAX_W`), `SEL` under
        // the pointer. The menu keeps every value, the standing one checked.
        Control::Chooser {
            id,
            selected,
            options,
            pick,
        } => controls::chooser(id, &title, selected.clone(), Default::default(), cx)
            .debug_selector(move || id.into())
            .dropdown_menu_with_anchor(gpui::Anchor::TopRight, move |menu, _, _| {
                options.iter().enumerate().fold(
                    menu.min_w(px(CHOICE_MENU_MIN_W))
                        .max_w(px(CHOICE_MENU_MAX_W))
                        .max_h(px(MENU_MAX_H))
                        .scrollable(true),
                    |menu, (at, (label, selected))| {
                        let pick = pick.clone();
                        // The CLI's own default says whose choice it is.
                        let mut item = MenuItem::new(label.clone()).checked(*selected);
                        if label.as_ref() == CLI_DEFAULT {
                            item = item.detail(CLI_DEFAULT_NOTE);
                        }
                        menu.item(
                            PopupMenuItem::element(move |_, _| {
                                components::kit_row(
                                    ferrite_ui::menu::row_face(&item, false, false)
                                        .debug_selector(move || format!("{id}-option-{at}")),
                                )
                            })
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                pick(at, cx);
                            }),
                        )
                    },
                )
            })
            .into_any_element(),
        // An on/off setting: the one toggle (`components::toggle_button`)
        // that flips the setting on a click, Enter or Space.
        Control::Toggle {
            id,
            checked,
            change,
        } => {
            let label = format!("{title}: {}", if checked { "on" } else { "off" });
            components::toggle_button(id, checked, label, cx)
                .debug_selector(move || id.into())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    change(!checked, cx);
                })
                .into_any_element()
        }
        // A size stepper: `‹ 14px ›` — the ends are tokens (a tab stop
        // each), the value tabular between them in its fixed slot. An end
        // with nowhere to go is `TEXT_3` and takes no press. The keys
        // that do the same ride the hint.
        Control::Stepper {
            id,
            value,
            can_down,
            can_up,
            step,
        } => {
            let button = |at: usize, glyph: &'static str, label: &'static str, delta: i32, live: bool| {
                let step = step.clone();
                let state = if live {
                    components::IconState::Plain
                } else {
                    components::IconState::Disabled(None)
                };
                components::icon_button_as(
                    SharedString::from(format!("{id}-{at}")),
                    glyph,
                    components::IconSize::Compact,
                    label,
                    state,
                    cx,
                )
                .debug_selector(move || format!("{id}-{at}"))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    step(delta, cx);
                })
            };
            div()
                .flex()
                .items_center()
                .child(button(0, icons::CHEVRON_LEFT, "Smaller", -1, can_down))
                .child(components::tabular(
                    div()
                        .debug_selector(move || format!("{id}-value"))
                        .min_w(px(SETTINGS_STEPPER_VALUE_W))
                        .flex()
                        .justify_center()
                        .child(value.clone()),
                ))
                .child(button(1, icons::CHEVRON_RIGHT, "Larger", 1, can_up))
                .into_any_element()
        }
        // A file in place of a built-in: its name as a fact reads, then a
        // token per act.
        Control::FileChoice { id, value, acts } => div()
            .flex()
            .items_center()
            .min_w_0()
            .gap(px(CH))
            .child(fact_value(&title, value))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(S3))
                    .flex_shrink_0()
                    .children(acts.into_iter().enumerate().map(|(at, (label, act))| {
                        quiet_button((id, at), label.into(), cx)
                            .debug_selector(move || format!("{id}-{at}"))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                act(cx);
                            })
                    })),
            )
            .into_any_element(),
        // The operator's own words, and a token per act.
        Control::Named { id, nth, acts } => {
            let count = acts.len();
            div()
                .flex()
                .items_center()
                .gap(px(S3))
                .flex_shrink_0()
                .children(acts.into_iter().enumerate().map(|(at, (label, act))| {
                    quiet_button((id, nth * count + at), label, cx)
                        .debug_selector(move || format!("{id}-{}", nth * count + at))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            act(cx);
                        })
                }))
                .into_any_element()
        }
        // A field, and the token that takes what is typed in it.
        Control::Entry {
            id,
            field,
            label,
            act,
        } => div()
            .flex()
            .items_center()
            .gap(px(CH))
            .child(
                div()
                    .w(px(SETTINGS_FIELD_W))
                    .child(Input::new(&field).small()),
            )
            .child(
                quiet_button((id, 0usize), label.into(), cx)
                    .debug_selector(move || format!("{id}-0"))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        act(window, cx);
                    }),
            )
            .into_any_element(),
        // A read-only fact (About): its value at the right in `TEXT_2`
        // (versions are machine text), wrapping anywhere rather than cut.
        Control::Fact { value } => fact_value(&title, value).into_any_element(),
        // The one button that does something about the row: the primary
        // face, one row high, hugging its label. With nothing to do, the
        // value as a fact reads.
        Control::Action {
            id,
            value,
            button,
            act,
        } => match button {
            Some(label) => quiet_button(id, label, cx)
                .debug_selector(move || id.into())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    act(window, cx);
                })
                .into_any_element(),
            None => fact_value(&title, value).truncate().into_any_element(),
        },
        // A path fact, copied whole on a click. The copy mark sits after it
        // in structure ink, brightening under the pointer, and turns to a
        // check once copied.
        Control::PathFact {
            path,
            shown,
            copied,
            on_copy,
        } => {
            let id = gpui::ElementId::from(SharedString::from(format!("settings-copy-{title}")));
            let key = ferrite_ui::pointer::hover_key(&id);
            div()
                .id(id)
                .flex()
                .items_center()
                .min_w_0()
                .gap(px(CH))
                .px(px(CH))
                .mr(px(-CH))
                .group(COPY_GROUP)
                .hover_raised(key)
                // The check confirms the copy, as `components::copy_button`'s
                // does: gpui hides a tooltip on the press and builds the next
                // once, so a swapped one would show late and go stale.
                .tooltip(ferrite_ui::menu::tooltip("Copy path"))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(path.clone()));
                    on_copy(cx);
                })
                // One line, cut from its start: a path's end names it.
                .child(
                    fact_value(&title, shown)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_start(),
                )
                .child(
                    icon(
                        if copied { icons::CHECK } else { icons::COPY },
                        ICON_SM,
                        if copied { OK } else { TEXT_3 },
                    )
                    .flex_shrink_0()
                    .group_hover(COPY_GROUP, |style| style.text_color(rgb(TEXT_2))),
                )
                .into_any_element()
        }
    }
}

/// What a chooser's `CLI default` row says about itself.
const CLI_DEFAULT_NOTE: &str = "follows the CLI";

/// An action on a row (`Copy`, `Restart`, `Add`, `Remove`): the plain
/// button. What changes state is a toggle or a tab.
fn quiet_button(id: impl Into<gpui::ElementId>, label: SharedString, cx: &App) -> Button {
    components::text_button(id, components::ButtonKind::Plain, label, false, cx)
}

/// A path fact's hover reaches its copy mark through this group.
const COPY_GROUP: &str = "settings-copy";

fn fact_value(title: &SharedString, value: SharedString) -> Div {
    let title = title.clone();
    components::text_ui()
        .debug_selector(move || format!("settings-fact-{title}"))
        .min_w_0()
        .text_right()
        .font_family(FONT_CODE)
        .font_weight(W_BODY)
        .text_color(rgb(TEXT_2))
        .child(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Settings is the sheet recipe with no head; a setting is the
    /// prototype's `.set` card.
    #[test]
    fn the_settings_sheet_is_the_sheet_recipe() {
        let mut drawn = settings_sheet();
        let style = drawn.style();
        assert_eq!(style.background, Some(rgb(SURFACE).into()));
        assert_eq!(style.border_color, None);
        assert_eq!(style.box_shadow, Some(components::lift()));
        let mut card = set_card();
        let style = card.style();
        assert_eq!(style.min_size.height, Some(px(62.).into()));
        assert_eq!(style.corner_radii.top_left, Some(px(R_CARD).into()));
        assert_eq!(style.box_shadow, Some(components::inset_ring(LINE)));
    }

    // A control never outgrows a setting's card.
    const _: () = assert!(CTL <= SETTINGS_CARD_H - 2.0 * S4);

    /// Search spans every page: a row matches on its label, its hint, an
    /// option label, or the group and page it sits in; each result card is
    /// labelled `Page · Group`, and only pages with a hit stay lit.
    #[test]
    fn search_filters_every_page_and_labels_each_result() {
        use ferrite_ui::frame::settings::page;
        let row = |title: &'static str, hint: &'static str, words: &[&'static str]| {
            Row::new(
                title,
                hint,
                words.iter().map(|word| SharedString::from(*word)).collect(),
                Control::Fact {
                    value: SharedString::default(),
                },
            )
        };
        let pages = vec![
            page(
                PageKey::NewThreads,
                vec![
                    Group::new(None).rows([row("Provider", "What a new thread starts on", &[])]),
                    Group::new(Some("Codex")).rows([row("Model", "", &["GPT Future Model"])]),
                ],
            ),
            page(
                PageKey::Behaviour,
                vec![Group::new(Some("Reading")).rows([row("Solo answer size", "", &[])])],
            ),
        ];
        let at_rest = shown(&pages, PageKey::Behaviour, "");
        assert_eq!(at_rest.title.as_ref(), "Behaviour");
        assert_eq!(at_rest.groups.len(), 1);
        assert_eq!(at_rest.hit, PageKey::ALL.to_vec());

        let found = shown(&pages, PageKey::Behaviour, "future model");
        assert_eq!(found.hit, vec![PageKey::NewThreads]);
        assert_eq!(found.groups.len(), 1);
        assert_eq!(
            found.groups[0].0.as_deref(),
            Some("New threads · Codex"),
            "a result names its page and group"
        );
        let by_hint = shown(&pages, PageKey::NewThreads, "STARTS ON");
        assert_eq!(by_hint.groups[0].0.as_deref(), Some("New threads"));
        let by_group = shown(&pages, PageKey::NewThreads, "codex");
        assert_eq!(by_group.groups.len(), 1);
        assert_eq!(by_group.groups[0].1.rows.len(), 1);
        assert!(shown(&pages, PageKey::NewThreads, "nothing like it")
            .groups
            .is_empty());
    }

    #[test]
    fn ssh_search_finds_the_connections_page() {
        use ferrite_ui::frame::settings::page;
        let pages = vec![page(
            PageKey::Connections,
            vec![Group::new(Some("Remote environments")).rows([Row::new(
                "Add environment",
                "SSH host alias username port",
                vec![],
                Control::Fact { value: "".into() },
            )])],
        )];
        let found = shown(&pages, PageKey::About, "SSH");
        assert_eq!(found.hit, vec![PageKey::Connections]);
        assert_eq!(
            found.groups[0].0.as_deref(),
            Some("Connections · Remote environments")
        );
    }

    #[test]
    fn an_empty_projects_page_is_found_by_its_name() {
        use ferrite_ui::frame::settings::page;
        let pages = vec![page(
            PageKey::Projects,
            vec![Group::new(None).note("No projects")],
        )];
        let found = shown(&pages, PageKey::NewThreads, "projects");
        assert_eq!(found.hit, vec![PageKey::Projects]);
        assert_eq!(found.groups[0].1.note.as_deref(), Some("No projects"));
        assert!(shown(&pages, PageKey::NewThreads, "labs").hit.is_empty());
    }

    #[gpui::test]
    fn a_busy_connection_form_disables_submit_but_keeps_cancel_live(cx: &mut gpui::TestAppContext) {
        use ferrite_ui::frame::settings::{ConnectionFields, ConnectionForm};
        use std::cell::Cell;
        struct Host {
            fields: ConnectionFields,
            submitted: Rc<Cell<usize>>,
            cancelled: Rc<Cell<usize>>,
        }
        impl Render for Host {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let submitted = self.submitted.clone();
                let cancelled = self.cancelled.clone();
                connections::form(
                    ConnectionForm::Editing {
                        fields: self.fields.clone(),
                        signing_in: None,
                        mode: ferrite_ui::frame::settings::ConnectionMode::Ssh,
                        focus: cx.focus_handle(),
                        suggestions: None,
                        choose_mode: Rc::new(|_, _, _| {}),
                        open_suggestions: Rc::new(|_, _| {}),
                        choose_host: Rc::new(|_, _, _| {}),
                        progress: Some("Connecting…".into()),
                        error: None,
                        warning: None,
                        verification: None,
                        submit: Rc::new(move |_, _| submitted.set(submitted.get() + 1)),
                        cancel: Rc::new(move |_, _| cancelled.set(cancelled.get() + 1)),
                    },
                    window,
                    cx,
                )
            }
        }
        cx.update(ferrite_pane::pane::init_components);
        let submitted = Rc::new(Cell::new(0));
        let cancelled = Rc::new(Cell::new(0));
        let (_, cx) = cx.add_window_view({
            let submitted = submitted.clone();
            let cancelled = cancelled.clone();
            |window, cx| {
                let host = cx.new(|cx| Host {
                    fields: ConnectionFields {
                        remote_host: cx.new(|cx| InputState::new(window, cx)),
                        pairing_code: cx.new(|cx| InputState::new(window, cx)),
                        host: cx.new(|cx| InputState::new(window, cx)),
                        username: cx.new(|cx| InputState::new(window, cx)),
                        port: cx.new(|cx| InputState::new(window, cx)),
                    },
                    submitted,
                    cancelled,
                });
                gpui::component::Root::new(host, window, cx)
            }
        });
        cx.run_until_parked();
        let hit = cx.debug_bounds("connection-submit").unwrap().center();
        cx.simulate_click(hit, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(submitted.get(), 0);
        let hit = cx.debug_bounds("connection-close").unwrap().center();
        cx.simulate_click(hit, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(cancelled.get(), 1);
    }

    #[gpui::test]
    fn compact_connection_form_keeps_fields_errors_and_submit_visible(
        cx: &mut gpui::TestAppContext,
    ) {
        use ferrite_ui::frame::settings::{ConnectionFields, ConnectionForm, ConnectionMode};
        use std::cell::Cell;
        struct Host {
            fields: ConnectionFields,
            mode: Rc<Cell<ConnectionMode>>,
            failed: Rc<Cell<bool>>,
        }
        impl Render for Host {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                connections::form(
                    ConnectionForm::Editing {
                        fields: self.fields.clone(),
                        signing_in: None,
                        mode: self.mode.get(),
                        focus: cx.focus_handle(),
                        suggestions: None,
                        choose_mode: Rc::new(|_, _, _| {}),
                        open_suggestions: Rc::new(|_, _| {}),
                        choose_host: Rc::new(|_, _, _| {}),
                        progress: None,
                        error: self.failed.get().then(|| {
                            "The server could not be reached. Check the host and try again.".into()
                        }),
                        warning: None,
                        verification: None,
                        submit: Rc::new(|_, _| {}),
                        cancel: Rc::new(|_, _| {}),
                    },
                    window,
                    cx,
                )
            }
        }
        cx.update(ferrite_pane::pane::init_components);
        let mode = Rc::new(Cell::new(ConnectionMode::Ssh));
        let failed = Rc::new(Cell::new(false));
        let (root, cx) = cx.add_window_view({
            let mode = mode.clone();
            let failed = failed.clone();
            |window, cx| {
                let host = cx.new(|cx| Host {
                    fields: ConnectionFields {
                        remote_host: cx.new(|cx| InputState::new(window, cx)),
                        pairing_code: cx.new(|cx| InputState::new(window, cx)),
                        host: cx.new(|cx| InputState::new(window, cx)),
                        username: cx.new(|cx| InputState::new(window, cx)),
                        port: cx.new(|cx| InputState::new(window, cx)),
                    },
                    mode,
                    failed,
                });
                gpui::component::Root::new(host, window, cx)
            }
        });
        let host = root.read_with(cx, |root, _| {
            root.view().clone().downcast::<Host>().unwrap()
        });
        cx.simulate_resize(gpui::size(px(1470.), px(923.)));
        cx.run_until_parked();
        assert_eq!(
            cx.debug_bounds("connection-dialog").unwrap().size.width,
            px(768.)
        );
        assert_eq!(
            cx.debug_bounds("connection-mode-ssh").unwrap().size.height,
            px(96.)
        );
        cx.simulate_resize(gpui::size(px(640.), px(420.)));
        for selected in [ConnectionMode::Ssh, ConnectionMode::Remote] {
            mode.set(selected);
            for has_error in [false, true] {
                failed.set(has_error);
                host.update(cx, |_, cx| cx.notify());
                cx.run_until_parked();
                let dialog = cx.debug_bounds("connection-dialog").unwrap();
                let submit = cx.debug_bounds("connection-submit").unwrap();
                assert!(dialog.top() >= px(0.) && dialog.bottom() <= px(420.));
                assert!(submit.top() >= dialog.top() && submit.bottom() < dialog.bottom());
                assert_eq!(
                    cx.debug_bounds("connection-mode-ssh").unwrap().size.height,
                    px(44.)
                );
                let fields = match selected {
                    ConnectionMode::Ssh => {
                        &["connection-host", "connection-username", "connection-port"][..]
                    }
                    ConnectionMode::Remote => {
                        &["connection-remote-host", "connection-pairing-code"][..]
                    }
                };
                for selector in fields {
                    let bounds = cx.debug_bounds(selector).unwrap();
                    assert!(
                        bounds.top() >= dialog.top() && bounds.bottom() < submit.top(),
                        "{selector}: {bounds:?}"
                    );
                }
                let close = cx.debug_bounds("connection-close").unwrap();
                assert!(close.top() >= dialog.top() && close.bottom() < submit.top());
                if has_error {
                    let error = cx.debug_bounds("connection-error").unwrap();
                    assert!(error.top() >= dialog.top() && error.bottom() < submit.top());
                }
            }
        }
    }

    #[gpui::test]
    fn host_verification_keeps_the_fingerprint_bounded_and_continues_on_enter(
        cx: &mut gpui::TestAppContext,
    ) {
        use ferrite_ui::frame::settings::{
            ConnectionFields, ConnectionForm, ConnectionVerification,
        };
        use std::cell::Cell;
        struct Host {
            fields: ConnectionFields,
            focus: gpui::FocusHandle,
            submitted: Rc<Cell<usize>>,
        }
        impl Render for Host {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let submitted = self.submitted.clone();
                connections::form(
                    ConnectionForm::Editing {
                        fields: self.fields.clone(),
                        signing_in: None,
                        mode: ferrite_ui::frame::settings::ConnectionMode::Ssh,
                        focus: cx.focus_handle(),
                        suggestions: None,
                        choose_mode: Rc::new(|_, _, _| {}),
                        open_suggestions: Rc::new(|_, _| {}),
                        choose_host: Rc::new(|_, _, _| {}),
                        progress: Some("Connecting…".into()),
                        error: None,
                        warning: None,
                        verification: Some(ConnectionVerification {
                            target: "developer@example.com".into(),
                            prompt: format!(
                                "{}\nSHA256:exact-fingerprint",
                                "Host information\n".repeat(200)
                            )
                            .into(),
                            response: None,
                            focus: Some(self.focus.clone()),
                            expires: "Expires in 120 seconds".into(),
                            submit: Rc::new(move |_, _| submitted.set(submitted.get() + 1)),
                        }),
                        submit: Rc::new(|_, _| {}),
                        cancel: Rc::new(|_, _| {}),
                    },
                    window,
                    cx,
                )
            }
        }
        cx.update(ferrite_pane::pane::init_components);
        let submitted = Rc::new(Cell::new(0));
        let focus = cx.update(|cx| cx.focus_handle());
        let (_, cx) = cx.add_window_view({
            let submitted = submitted.clone();
            let focus = focus.clone();
            |window, cx| {
                let host = cx.new(|cx| Host {
                    fields: ConnectionFields {
                        remote_host: cx.new(|cx| InputState::new(window, cx)),
                        pairing_code: cx.new(|cx| InputState::new(window, cx)),
                        host: cx.new(|cx| InputState::new(window, cx)),
                        username: cx.new(|cx| InputState::new(window, cx)),
                        port: cx.new(|cx| InputState::new(window, cx)),
                    },
                    focus,
                    submitted,
                });
                gpui::component::Root::new(host, window, cx)
            }
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.focus(&focus, cx));
        assert!(cx.debug_bounds("connection-prompt").unwrap().size.height <= px(96.));
        assert!(cx.debug_bounds("connection-verify-submit").is_some());
        assert!(cx.debug_bounds("connection-response").is_none());
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        assert_eq!(submitted.get(), 1);
    }

    /// The chosen segment of a short choice is lit — the selected fill —
    /// and the rest lie on no ground at all.
    #[gpui::test]
    fn a_chosen_segment_is_lit_and_the_rest_lie_flat(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            ferrite_pane::pane::init_components(cx);
            let mut on = controls::segment(("c", 0), "Claude", true, false, cx);
            let mut off = controls::segment(("c", 1), "Codex", false, false, cx);
            assert_eq!(on.style().background, Some(SEL.into()));
            assert_eq!(off.style().background, None);
        });
    }

    /// A CLI with nothing to update reads as its version and path. A path
    /// too long for the row is cut, and the label and its hint keep the
    /// width they have beside a short one.
    #[gpui::test]
    fn a_long_value_is_cut_and_its_label_keeps_its_width(cx: &mut gpui::TestAppContext) {
        const ROW_W: f32 = 480.;
        struct Host;
        impl Render for Host {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let cli = |title: &'static str, id: &'static str, value: &'static str| {
                    Row::new(
                        title,
                        "Not checked for updates yet",
                        Vec::new(),
                        Control::Action {
                            id,
                            value: value.into(),
                            button: None,
                            act: Rc::new(|_, _| {}),
                        },
                    )
                };
                let short = cli("Short", "short", "0.1.0");
                let long = cli(
                    "Long",
                    "long",
                    "0.169.1 \u{b7} /home/someone/.nvm/versions/node/v25.9.0/lib/node_modules/bin/codex",
                );
                div()
                    .w(px(ROW_W))
                    .child(setting_row(&short, window, cx))
                    .child(setting_row(&long, window, cx))
            }
        }
        cx.update(ferrite_pane::pane::init_components);
        let (_, cx) = cx.add_window_view(|_, _| Host);
        cx.run_until_parked();
        let bounds = |cx: &mut gpui::VisualTestContext, selector: &'static str| {
            cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"))
        };
        let short_label = bounds(cx, "settings-label-Short");
        let long_label = bounds(cx, "settings-label-Long");
        let value = bounds(cx, "settings-fact-Long");
        assert_eq!(long_label.size, short_label.size, "the label and its hint are whole");
        assert!(value.left() >= long_label.right(), "the value starts after the label");
        assert!(value.right() <= px(ROW_W), "the value ends inside the row");
    }

    /// "Sync my setup"'s switch stands under the environment's own, with
    /// its presses before it.
    #[gpui::test]
    fn the_sync_switch_lines_up_with_the_environments(cx: &mut gpui::TestAppContext) {
        use ferrite_ui::frame::settings::{ConnectionAction, ConnectionRow, ConnectionSync};
        struct Host;
        impl Render for Host {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let press = |id: &str, label: &str| ConnectionAction {
                    id: id.to_string().into(),
                    label: label.to_string().into(),
                    enabled: true,
                    act: Rc::new(|_, _| {}),
                };
                let row = ConnectionRow {
                    name: "box".into(),
                    target: "me@box".into(),
                    status: "Connected".into(),
                    connected: true,
                    enabled: true,
                    detail: None,
                    actions: vec![press("connection-toggle-0", "Enable"), press("connection-edit-0", "Edit")],
                    removal: None,
                    sync: Some(ConnectionSync {
                        on: true,
                        toggle: press("connection-sync-0", "Sync my setup"),
                        status: "Stopped: syncing would remove 4 of the 4 files in ~/.claude/skills here".into(),
                        failed: true,
                        actions: vec![press("connection-sync-anyway-0", "Sync anyway")],
                    }),
                    projects: None,
                };
                div().w(px(560.)).child(connections::row(row, cx))
            }
        }
        cx.update(ferrite_pane::pane::init_components);
        let (_, cx) = cx.add_window_view(|_, _| Host);
        cx.run_until_parked();
        let bounds = |cx: &mut gpui::VisualTestContext, selector: &'static str| {
            cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"))
        };
        let environment = bounds(cx, "connection-toggle-0");
        let sync = bounds(cx, "connection-sync-0");
        assert_eq!(sync.right(), environment.right(), "{sync:?} under {environment:?}");
        assert_eq!(sync.size.width, environment.size.width);
        let anyway = bounds(cx, "connection-sync-anyway-0");
        assert!(anyway.right() <= sync.left(), "its presses before it");
    }

    /// A choice from a list shows its current value; its menu lists every
    /// option with the current one checked, and picking one makes it the
    /// value shown and the one checked.
    #[gpui::test]
    fn a_chooser_shows_its_value_and_its_menu_picks_another(cx: &mut gpui::TestAppContext) {
        use std::cell::Cell;
        const OPTIONS: [&str; 2] = ["Opus", "Sonnet"];
        struct Host {
            current: Rc<Cell<usize>>,
        }
        impl Render for Host {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let now = self.current.get();
                let current = self.current.clone();
                let row = Row::new(
                    "Model",
                    "",
                    Vec::new(),
                    Control::Chooser {
                        id: "model",
                        selected: OPTIONS[now].into(),
                        options: OPTIONS
                            .iter()
                            .enumerate()
                            .map(|(at, label)| (SharedString::from(*label), at == now))
                            .collect(),
                        pick: Rc::new(move |at, _| current.set(at)),
                    },
                );
                div().size_full().child(control(&row, window, cx))
            }
        }
        cx.update(ferrite_pane::pane::init_components);
        let current = Rc::new(Cell::new(1));
        let (host, cx) = cx.add_window_view({
            let current = current.clone();
            |_, _| Host { current }
        });
        cx.run_until_parked();
        let sonnet_shown = cx.debug_bounds("chooser-value").expect("its value");
        let chooser = cx.debug_bounds("model").expect("the chooser");
        assert!(chooser.contains(&sonnet_shown.center()));

        let checked = |cx: &mut gpui::VisualTestContext| {
            let rows = [
                cx.debug_bounds("model-option-0")
                    .expect("the menu lists Opus"),
                cx.debug_bounds("model-option-1").expect("and Sonnet"),
            ];
            let check = cx.debug_bounds("float-check").expect("one is checked");
            let lit: Vec<usize> = (0..2)
                .filter(|at| rows[*at].contains(&check.center()))
                .collect();
            (rows, lit)
        };
        cx.simulate_click(chooser.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        let (rows, lit) = checked(cx);
        assert_eq!(lit, [1], "Sonnet, the current one, is checked");

        cx.simulate_click(rows[0].center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(current.get(), 0, "picking Opus picks it");
        host.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let opus_shown = cx.debug_bounds("chooser-value").expect("its value");
        assert!(
            opus_shown.size.width < sonnet_shown.size.width,
            "the shorter Opus is shown: {opus_shown:?} after {sonnet_shown:?}"
        );
        let chooser = cx.debug_bounds("model").expect("the chooser");
        cx.simulate_click(chooser.center(), gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(checked(cx).1, [0], "now Opus is checked");
    }
}
