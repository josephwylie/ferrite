//! The step row (the prototype's `.srow`), the one anatomy every call,
//! thought, notice and group summary in a turn's work is drawn on: its
//! kind's icon, a one-line label, a tail, the time under the pointer, and a
//! chevron when it opens.

use super::*;
use ferrite_core::transcript::tools::ToolIcon;

/// The group a step row hovers as: its time shows, and a row that opens
/// goes `TEXT`, while the pointer is on it.
pub(crate) const WORK_ROW: &str = "work-row";

/// A step row's icon for `icon`.
pub(crate) fn glyph(icon: ToolIcon) -> &'static str {
    match icon {
        ToolIcon::Terminal => icons::TERMINAL,
        ToolIcon::SquarePen | ToolIcon::Eye => icons::FILE,
        ToolIcon::Search => icons::SEARCH,
        ToolIcon::Globe => icons::GLOBE,
        ToolIcon::Brain => icons::BRAIN,
        ToolIcon::Hammer => icons::HAMMER,
        ToolIcon::Wrench => icons::WRENCH,
        ToolIcon::Bot => icons::BOT,
        ToolIcon::Zap => icons::ZAP,
        ToolIcon::MessageCircle => icons::MESSAGE_CIRCLE,
        ToolIcon::ListTodo => icons::LIST_TODO,
        ToolIcon::PullRequest => icons::GIT_PULL_REQUEST,
        ToolIcon::App => icons::FERRITE_MONO,
        ToolIcon::Browser => icons::APP_WINDOW,
        ToolIcon::Alert => icons::CIRCLE_ALERT,
        ToolIcon::Check => icons::CHECK,
    }
}

/// The icon a group's summary wears (T3's `toolGroupSummaryIconName`): its
/// members' one kind, a brain for thoughts alone, else the hammer.
pub(crate) fn group_icon(members: &[Block]) -> ToolIcon {
    let tools: Vec<_> = text::group_tools(members).collect();
    let Some(first) = tools.first() else {
        return ToolIcon::Brain;
    };
    let icon = ferrite_core::transcript::tools::policy(&first.name).icon;
    if tools
        .iter()
        .all(|tool| ferrite_core::transcript::tools::policy(&tool.name).icon == icon)
    {
        icon
    } else {
        ToolIcon::Hammer
    }
}

/// One step row's face.
pub(crate) struct WorkRow {
    /// The row's element id and selector.
    pub key: SharedString,
    pub icon: ToolIcon,
    /// Drawn where the icon stands, instead of it (an agent's standing).
    pub mark: Option<AnyElement>,
    /// A failed call: its icon in `DANGER`.
    pub failed: bool,
    /// A failure the row reports (an error notice): the alert in
    /// `DANGER`, its words medium, its time always shown.
    pub error: bool,
    pub label: AnyElement,
    /// What follows the label: an edit's `+14 −31`.
    pub tail: Option<AnyElement>,
    /// When the work began (`Block::at`); `None` shows no time.
    pub at: Option<String>,
    /// A row that opens: its chevron, turned a quarter when open.
    pub open: Option<bool>,
    /// The pointer's toggle over the whole row, laid under the label so a
    /// link in it (a file name) is pressed itself.
    pub press: Option<AnyElement>,
}

/// A step row: `CTL_SM` tall, `S4` between its `ICON_SM` icon, its label
/// (one line cut with `…`) and its tail, in `TEXT_2`; a row that opens goes
/// `TEXT` under the pointer. The caller adds its body under it.
pub(crate) fn work_row(row: WorkRow) -> Stateful<Div> {
    let WorkRow {
        key,
        icon,
        mark,
        failed,
        error,
        label,
        tail,
        at,
        open,
        press,
    } = row;
    let opens = open.is_some();
    let mark = mark.unwrap_or_else(|| {
        icons::icon(glyph(if error { ToolIcon::Alert } else { icon }), theme::ICON_SM, TEXT_2)
            .debug_selector(|| "work-row-icon".into())
            .flex_shrink_0()
            .when(error || failed, |mark| mark.text_color(rgb(DANGER)))
            .when(opens && !error && !failed, |mark| {
                mark.group_hover(WORK_ROW, |style| style.text_color(rgb(TEXT)))
            })
            .into_any_element()
    });
    let selector = key.clone();
    div()
        .id(key.clone())
        .debug_selector(move || selector.to_string())
        .group(WORK_ROW)
        .relative()
        .flex()
        .items_center()
        .gap(px(theme::S4))
        .w_full()
        .min_w_0()
        .min_h(px(theme::CTL_SM))
        .rounded(px(theme::R_CTL))
        .font_family(theme::FONT_UI)
        .text_size(px(theme::T_MD))
        .line_height(px(theme::LH_TX))
        .text_color(rgb(TEXT_2))
        .when(opens, |row| row.hover(|style| style.text_color(rgb(TEXT))))
        .when(error, |row| row.font_weight(theme::W_LABEL))
        .children(press)
        .child(mark)
        .child(
            div()
                .debug_selector(|| "work-row-label".into())
                .flex()
                .items_center()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(label),
        )
        .children(tail.map(|tail| {
            components::tabular(div().flex_shrink_0().text_size(px(theme::T_SM)).child(tail))
        }))
        .children(at.as_deref().and_then(|at| hover_time(&key, at, error)))
        .children(open.map(|open| chevron(&key, open)))
}

/// A step row's time (T3's `TimelineRowTimestamp`): `T_SM` tabular in
/// `TEXT_3`, `clock::day_aware_label`, its tooltip the full day. At
/// rest it is laid out of the flow, unseen, so it takes no room; under the
/// pointer it snaps into the flow, where it takes its room. `always`: it
/// stands in the flow, seen (an error's).
pub(crate) fn hover_time(key: &SharedString, at: &str, always: bool) -> Option<AnyElement> {
    let at = ferrite_core::clock::parse_local(at)?;
    let label = ferrite_core::clock::day_aware_label(at, ferrite_core::clock::now());
    let tooltip = ferrite_core::clock::day_aware_tooltip(at);
    let time = components::tabular(
        div()
            .id(SharedString::from(format!("{key}-time")))
            .debug_selector(|| "work-row-time".into())
            .flex_shrink_0()
            .whitespace_nowrap()
            .text_size(px(theme::T_SM))
            .text_color(rgb(TEXT_3))
            .tooltip(ferrite_ui::menu::tooltip(tooltip))
            .child(SharedString::from(label)),
    );
    Some(
        if always {
            time
        } else {
            time.absolute()
                .right_0()
                .invisible()
                .group_hover(WORK_ROW, |style| style.relative().visible())
        }
        .into_any_element(),
    )
}

/// A step row's chevron: `ICON_SM` in `TEXT_3` (`TEXT` under the pointer),
/// turned a quarter over `MOTION_CHEVRON` when open.
fn chevron(key: &SharedString, open: bool) -> AnyElement {
    div()
        .debug_selector(|| "work-row-chevron".into())
        .flex()
        .flex_shrink_0()
        .child(ferrite_ui::motion::settled(
            SharedString::from(format!("{key}-chevron")),
            open,
            ferrite_ui::motion::CHEVRON,
            |turn| {
                components::chevron_at(turn, theme::ICON_SM, TEXT_3)
                    .group_hover(WORK_ROW, |style| style.text_color(rgb(TEXT)))
            },
        ))
        .into_any_element()
}
