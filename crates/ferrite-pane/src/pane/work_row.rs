//! T3 Code's work row (`WorkLogLine`), the one anatomy every call, thought,
//! notice and group header in the transcript is drawn on: an icon gutter,
//! a one-line label, the time under the pointer, and a chevron slot at the
//! right edge (the theme's work-row section).

use super::*;
use ferrite_core::transcript::tools::ToolIcon;

/// The group a work row hovers as: its time shows while the pointer is on
/// it, nowhere else.
pub(crate) const WORK_ROW: &str = "work-row";

/// A work row's gutter glyph for `icon`.
pub(crate) fn glyph(icon: ToolIcon) -> &'static str {
    match icon {
        ToolIcon::Terminal => icons::TERMINAL,
        ToolIcon::SquarePen => icons::SQUARE_PEN,
        ToolIcon::Eye => icons::EYE,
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

/// The icon a group's header wears (T3's `toolGroupSummaryIconName`): its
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

/// What stands at a work row's right edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Slot {
    /// A group header's: nothing; its whole row is the toggle.
    None,
    /// An entry that cannot open: the slot is kept, empty, so labels and
    /// times align down a list.
    Empty,
    /// An entry that opens: its chevron, turned a quarter when `open`.
    Chevron { open: bool },
}

/// One work row's face.
pub(crate) struct WorkRow {
    /// The row's element id and selector.
    pub key: SharedString,
    pub icon: ToolIcon,
    /// A failed call: its icon in `DANGER`.
    pub failed: bool,
    /// A failure the row reports (an error notice): the alert in
    /// `DANGER`, its words medium, its time always shown.
    pub error: bool,
    pub label: AnyElement,
    /// Its words' ink: `TEXT_2`, an update's `TEXT` at
    /// `WORK_UPDATE_ALPHA`.
    pub ink: gpui::Hsla,
    /// When the work began (`Block::at`); `None` shows no time.
    pub at: Option<String>,
    pub slot: Slot,
    /// It stands in an open group's list: no padding of its own.
    pub listed: bool,
    /// The pointer's toggle over the whole row, laid under the label so a
    /// link in it (a path) is pressed itself.
    pub press: Option<AnyElement>,
}

/// `TEXT_2`, the words of a call, a thought and a group's header.
pub(crate) fn tool_ink() -> gpui::Hsla {
    rgb(TEXT_2).into()
}

/// An update's words: `TEXT` at `WORK_UPDATE_ALPHA`.
pub(crate) fn update_ink() -> gpui::Hsla {
    gpui::Hsla::from(rgb(TEXT)).opacity(theme::WORK_UPDATE_ALPHA)
}

/// A work row (T3's `WorkLogLine`): at least `CTL_SM` tall, its label
/// one line cut with `…`, nothing selectable but what the label registers.
/// The caller adds its press target and its body under it.
pub(crate) fn work_row(row: WorkRow) -> Stateful<Div> {
    let WorkRow {
        key,
        icon,
        failed,
        error,
        label,
        ink,
        at,
        slot,
        listed,
        press,
    } = row;
    let icon_ink = if error {
        rgb(DANGER).into()
    } else if failed {
        gpui::Hsla::from(rgb(theme::DANGER)).opacity(theme::TOOL_ERROR_ALPHA)
    } else {
        gpui::Hsla::from(rgb(TEXT_2)).opacity(theme::WORK_ICON_ALPHA)
    };
    let icon = if error { ToolIcon::Alert } else { icon };
    let gutter = div()
        .debug_selector(|| "work-row-icon".into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(theme::WORK_GUTTER))
        .child(
            icons::icon_stroked(glyph(icon), theme::ICON_LG, theme::ICON_STROKE, TEXT_2)
                .text_color(icon_ink),
        );
    let selector = key.clone();
    div()
        .id(key.clone())
        .debug_selector(move || selector.to_string())
        .group(WORK_ROW)
        .relative()
        .flex()
        .items_center()
        .gap(px(theme::S3))
        .w_full()
        .min_w_0()
        .min_h(px(theme::CTL_SM))
        .px(px(theme::S1))
        .when(!listed, |row| row.py(px(theme::S1)))
        .rounded(px(theme::R_CTL))
        .font_family(theme::FONT_UI)
        .text_size(px(theme::T_MD))
        .line_height(px(theme::LH_TX))
        .text_color(ink)
        .when(error, |row| row.font_weight(theme::W_LABEL))
        .children(press)
        .child(gutter)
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
        .children(at.as_deref().and_then(|at| hover_time(&key, at, error)))
        .children(chevron_slot(&key, slot))
}

/// A work row's time (T3's `TimelineRowTimestamp`): `T_SM` tabular in
/// `TEXT_2`, `clock::day_aware_label`, its tooltip the full day. At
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
            .mr(px(theme::S2))
            .text_size(px(theme::T_SM))
            .text_color(rgb(TEXT_2))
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

/// A work row's chevron slot (`ICON_LG`): its `ICON_SM` at
/// `WORK_ICON_ALPHA`, turned a quarter over `MOTION_CHEVRON` when
/// open; kept, empty, on a row that cannot open; none on a group header.
fn chevron_slot(key: &SharedString, slot: Slot) -> Option<AnyElement> {
    let open = match slot {
        Slot::None => return None,
        Slot::Empty => None,
        Slot::Chevron { open } => Some(open),
    };
    let ink = TEXT_2;
    Some(
        div()
            .debug_selector(|| "work-row-chevron".into())
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .size(px(theme::ICON_LG))
            .opacity(theme::WORK_ICON_ALPHA)
            .children(open.map(move |open| {
                ferrite_ui::motion::settled(
                    SharedString::from(format!("{key}-chevron")),
                    open,
                    ferrite_ui::motion::CHEVRON,
                    move |turn| components::chevron_at(turn, theme::ICON_SM, ink),
                )
            }))
            .into_any_element(),
    )
}
