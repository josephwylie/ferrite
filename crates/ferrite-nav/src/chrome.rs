//! The column's chrome around the list: the search row under the head (the
//! prototype's `.nav-search`: the field, Factory, Filter, Add project and
//! New thread), the results that replace the list while the field holds
//! text, the undo bar and the foot (Settings, Pull requests, Usage, free
//! disk and the update door), and a row's hover card.

use gpui::component::button::Button;
use gpui::prelude::*;
use gpui::{
    anchored, deferred, div, point, px, rgb, AnyElement, App, Div, SharedString, Stateful,
};

use ferrite_core::provider::Provider;
use ferrite_ui::components::{self, icon_button, IconSize};
use ferrite_ui::icons::{self, icon};
use ferrite_ui::project_badge::project_badge;
use ferrite_ui::theme::*;

use super::{row, NavTooltip, ThreadRow};

// --------------------------------------------------------- the search row

/// The fixed row under the head: the field taking the slack, then the
/// `CTL` buttons, `S5` above the list.
pub fn search_row(field: impl IntoElement, buttons: Vec<AnyElement>) -> Div {
    div()
        .debug_selector(|| "nav-search-row".into())
        .flex()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .mb(px(S5))
        .child(field)
        .children(buttons)
}

/// The inline search field (the prototype's `.nav-search .field`): `CTL`
/// on `HOVER` at `R_CTL`, `S4` in, the 12px glyph `S3` before the line,
/// `Search` in `TEXT_3` over it while it is empty, the clear button while
/// it is not; the focus ring while it holds the keyboard.
pub fn search_field(
    line: impl IntoElement,
    empty: bool,
    focused: bool,
    clear: Option<AnyElement>,
) -> Stateful<Div> {
    let field = div()
        .id("nav-search")
        .debug_selector(|| "nav-search".into())
        .relative()
        .flex()
        .flex_row()
        .flex_1()
        .min_w_0()
        .items_center()
        .h(px(CTL))
        .gap(px(S3))
        .px(px(S4))
        .mr(px(S2))
        .rounded(px(R_CTL))
        .bg(HOVER)
        .text_size(px(T_SM))
        .font_weight(W_BODY)
        .text_color(rgb(TEXT))
        .child(icon(icons::SEARCH, ICON_SM, TEXT_3))
        .child(
            div()
                .relative()
                .flex_1()
                .min_w_0()
                .child(line)
                .when(empty, |line| {
                    line.child(
                        div()
                            .debug_selector(|| "nav-search-placeholder".into())
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .text_color(rgb(TEXT_3))
                            .child("Search"),
                    )
                }),
        )
        .children(clear);
    components::focused(field, focused)
}

/// The field's clear button: a 12px close glyph.
pub fn search_clear(cx: &App) -> Button {
    icon_button("nav-search-clear", icons::CLOSE, IconSize::Inline, "Clear search", cx)
        .nav_tooltip("Clear search")
}

/// The Filter button: the scoped Project's badge, else the list glyph.
pub fn filter_button(project: Option<&str>, cx: &App) -> Button {
    let button = icon_button("nav-filter", icons::LIST, IconSize::Standard, "Filter by project", cx);
    match project {
        None => button,
        Some(name) => {
            let badge = project_badge(name).debug_selector(|| "nav-filter-badge".into());
            button.relative().child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(GROUND))
                    .rounded(px(R_CTL))
                    .child(badge),
            )
        }
    }
}

/// The Factory button: the board glyph, with the prototype's `ACCENT` dot
/// at its corner, ringed in the ground, while a Task needs the operator.
pub fn factory_button(needs_you: bool, cx: &App) -> Button {
    let button = icon_button("nav-factory", icons::BOARD, IconSize::Standard, "Factory", cx);
    if !needs_you {
        return button;
    }
    // A `S3` dot `S2 + HAIRLINE_W` in from the corner, its `S1` ring
    // outside it.
    let inset = S2 + HAIRLINE_W - S1;
    button.relative().child(
        div()
            .debug_selector(|| "nav-factory-attention".into())
            .absolute()
            .top(px(inset))
            .right(px(inset))
            .size(px(S3 + 2.0 * S1))
            .rounded_full()
            .border(px(S1))
            .border_color(rgb(GROUND))
            .bg(rgb(ACCENT)),
    )
}

// --------------------------------------------------------- the results

/// The results that replace the list while the field holds text, rows
/// 1px apart.
pub fn results(rows: Vec<AnyElement>) -> Div {
    div()
        .debug_selector(|| "nav-results".into())
        .flex()
        .flex_col()
        .gap(px(HAIRLINE_W))
        .children(rows)
}

// ------------------------------------------------------------- the foot

/// The undo bar over the foot (the prototype's `.undo`): `ROW` high on
/// `GLASS` with a `LINE_2` ring, `S4` in from the column's sides, what was
/// done, then `undo`, at `opacity` of its fade.
pub fn undo_bar(words: SharedString, undo: impl IntoElement, opacity: f32) -> Div {
    div()
        .debug_selector(|| "nav-undo-notice".into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(S4))
        .h(px(ROW))
        .mx(px(S4))
        .mb(px(S2))
        .pl(px(S4 + S1))
        .pr(px(S2))
        .rounded(px(R_CTL))
        .bg(GLASS)
        .shadow(vec![gpui::BoxShadow {
            inset: true,
            color: LINE_2.into(),
            offset: point(px(0.), px(0.)),
            blur_radius: px(0.),
            spread_radius: px(HAIRLINE_W),
        }])
        .text_size(px(T_SM))
        .text_color(rgb(TEXT))
        .opacity(opacity)
        .child(div().flex_1().min_w_0().truncate().child(words))
        .child(undo)
}

/// The undo bar's button: `Undo` and its chord, `CTL_XS + S1` high at
/// `R_CHIP`, `HOVER` under the pointer.
pub fn undo_button(chord: Option<SharedString>, cx: &App) -> Button {
    let clear = TRANSPARENT.into();
    components::faded_button("nav-undo", clear, HOVER.into(), SEL.into(), rgb(TEXT).into(), cx)
        .h(px(CTL_XS + S1))
        .px(px(S3))
        .rounded(px(R_CHIP))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(S4))
                .text_size(px(T_SM))
                .font_weight(W_LABEL)
                .text_color(rgb(TEXT))
                .child("Undo")
                .children(chord.map(|chord| {
                    div()
                        .font_family(FONT_CODE)
                        .text_size(px(T_XS))
                        .line_height(px(T_XS))
                        .text_color(rgb(TEXT_3))
                        .child(chord)
                })),
        )
}

/// The foot (the prototype's `.nav-foot`): `HEAD` high, its buttons `S1`
/// apart, then free disk and the update door at the right.
pub fn foot(buttons: Vec<AnyElement>, end: Vec<AnyElement>) -> Div {
    div()
        .debug_selector(|| "nav-foot".into())
        .flex()
        .flex_row()
        .flex_shrink_0()
        .items_center()
        .h(px(HEAD))
        .mt(px(S2))
        .gap(px(S1))
        .children(buttons)
        .child(div().flex_1())
        .children(end)
}

/// Free disk, once it runs low (`frame::free_disk_words`).
pub fn free_disk(words: String, ink: u32) -> Div {
    components::tabular(
        div()
            .debug_selector(|| "nav-free-disk".into())
            .flex_shrink_0()
            .px(px(S2))
            .text_size(px(T_SM))
            .text_color(rgb(ink))
            .child(words),
    )
}

// ------------------------------------------------------------ the hover card

/// What a row's hover card says beyond the row: lines of a glyph and
/// words.
pub struct HoverLines {
    pub lines: Vec<(&'static str, SharedString)>,
    /// The Provider and the model serving the Thread: the last fact, under
    /// the Provider's own mark.
    pub provider: Option<(Provider, SharedString)>,
}

/// A fact's line on the hover card: its mark, then its words, cut to fit.
/// Every mark is `ICON_SM` wide, so the words share an edge.
fn hover_fact(selector: &'static str, mark: impl IntoElement, words: SharedString) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(S3))
        .text_color(rgb(TEXT_ROW))
        .child(mark)
        .child(
            div()
                .debug_selector(move || selector.into())
                .min_w_0()
                .truncate()
                .child(words),
        )
}

/// A row's hover card: placed to the right of the row, aligned to its
/// top, `S2` away, at most `TOOLTIP_MAX_W` wide, in the glass face
/// (`menu::glass`). The title, the Project, a line per fact (pinned, the
/// machine, the branch, the worktree, the model), then the pull request
/// under a rule.
pub fn hover_card(row: &ThreadRow, lines: HoverLines, width: f32) -> AnyElement {
    #[cfg(any(test, feature = "test-support"))]
    super::testing::DRAWN_HOVER_CARD.with(|drawn| {
        *drawn.borrow_mut() = lines
            .lines
            .iter()
            .map(|(_, words)| words)
            .chain(lines.provider.iter().map(|(_, model)| model))
            .map(ToString::to_string)
            .collect();
    });
    let body = ferrite_ui::glass::glass(ferrite_ui::glass::Glass::Menu)
        .debug_selector(|| "nav-hover-card".into())
        .flex()
        .flex_col()
        .gap(px(S4))
        .max_w(px(TOOLTIP_MAX_W))
        .px(px(S4))
        .py(px(S3))
        .font_family(FONT_UI)
        .text_size(px(T_SM))
        .line_height(px(LH_SM))
        .child(
            div()
                .truncate()
                .font_weight(W_LABEL)
                .text_color(rgb(TEXT))
                .child(row.name.clone()),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(S3))
                .children(row.project.as_deref().map(|project| {
                    hover_fact(
                        "nav-hover-project",
                        div()
                            .flex_shrink_0()
                            .w(px(ICON_SM))
                            .font_family(FONT_CODE)
                            .text_size(px(T_2XS))
                            .font_weight(W_LABEL)
                            .text_color(rgb(TEXT_3))
                            .child(row::tag_text(project)),
                        SharedString::from(project.to_string()),
                    )
                }))
                .children(lines.lines.into_iter().map(|(glyph, words)| {
                    hover_fact("nav-hover-fact", icon(glyph, ICON_SM, TEXT_3), words)
                }))
                .children(lines.provider.map(|(provider, model)| {
                    let (glyph, ink) = ferrite_ui::provider::mark(provider);
                    hover_fact("nav-hover-provider", icon(glyph, ICON_SM, ink), model)
                })),
        )
        .children(row.pr.as_ref().map(|pr| {
            div()
                .debug_selector(|| "nav-hover-card-prs".into())
                .flex()
                .pt(px(S3))
                .border_t_1()
                .border_color(LINE)
                .child(row::pr_line(pr))
        }));
    // Absolute, so its origin is the row's corner and not inside its pad.
    div()
        .absolute()
        .top_0()
        .left_0()
        .child(
            deferred(
                anchored()
                    .position_mode(gpui::AnchoredPositionMode::Local)
                    .position(point(px(width - 2.0 * S4 + S2), px(0.)))
                    .child(body),
            )
            .with_priority(1),
        )
        .into_any_element()
}
