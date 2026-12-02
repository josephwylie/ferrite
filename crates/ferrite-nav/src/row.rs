//! A Thread's row (the prototype's `.nrow.t`): one line `ROW` high — the
//! status mark, the title cut with an ellipsis, the Project's two-letter
//! tag and the age. Under the pointer the row's actions (Snooze and Park;
//! Wake or Revive on a shelf) stand in the age's place. A listed row leads
//! with its mark's slot; a shelved one (Snoozed, Parked) has none.
//!
//! The fills: `HOVER` blending in under the pointer, `SEL` on the Thread the
//! board shows (its title at `W_LABEL`) and on a picked row (⌘/⇧-click, a
//! Park sweep). Branch, worktree, pull request, pin, machine and model are
//! the hover card's (`chrome::hover_card`), not the row's.
//!
//! Drawing only, as the rest of the nav: the cockpit wires every press.

use std::time::SystemTime;

use ferrite_core::pull_request::{PrState, PullRequest};
use gpui::component::button::Button;
use gpui::prelude::*;
use gpui::{div, px, rgb, AnyElement, App, Div, FontWeight, Hsla, SharedString, Stateful};

use ferrite_ui::components::{self, icon_button, IconSize};
use ferrite_ui::icons::{self, icon};
use ferrite_ui::status_mark::{status_mark, Mark};
use ferrite_ui::theme::*;
use ferrite_ui::motion;

use super::{fitted_in, Measure, NavTooltip, RowStatus, RowTag, ThreadRow};

/// A Thread's pull request as its hover card reads it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavPr {
    pub number: u64,
    pub state: NavPrState,
    pub title: Option<SharedString>,
    pub url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavPrState {
    Open,
    Draft,
    Merged,
    Closed,
}

impl NavPr {
    pub fn of(pr: &PullRequest) -> Self {
        NavPr {
            number: pr.number,
            state: match pr.state {
                PrState::Open if pr.draft => NavPrState::Draft,
                PrState::Open => NavPrState::Open,
                PrState::Merged => NavPrState::Merged,
                PrState::Closed => NavPrState::Closed,
            },
            title: pr.title.clone().map(SharedString::from),
            url: pr.url.clone(),
        }
    }
}

impl NavPrState {
    fn glyph(self) -> &'static str {
        match self {
            NavPrState::Open | NavPrState::Closed => icons::GIT_PULL_REQUEST,
            NavPrState::Draft => icons::GIT_PULL_REQUEST_DRAFT,
            NavPrState::Merged => icons::GIT_MERGE,
        }
    }

    pub fn tint(self) -> u32 {
        match self {
            NavPrState::Open => OK,
            NavPrState::Draft => TEXT_2,
            NavPrState::Merged => MERGED,
            NavPrState::Closed => DANGER,
        }
    }
}

/// A row's age: `now` in its first minute, then the nav's shorthand
/// (`ferrite_ui::age::since_label`: `12m`, `3h`, `2d`, `1w`…).
pub fn row_age(at: SystemTime, now: SystemTime) -> SharedString {
    let age = ferrite_ui::age::since_label(at, now);
    if age.is_empty() {
        "now".into()
    } else {
        age
    }
}

/// The blend key a Thread's row's hover reads (`NavCursor::thread`
/// mirrors it), and the row's selector.
pub fn row_key(tag: RowTag) -> SharedString {
    tag.key(ROW_NAME)
}

/// The row's status mark (the prototype's `MK`): a finish not yet seen is
/// `OK`, a failure `DANGER`, and everything still under way — a turn, work
/// behind an idle Main, a Decision waiting on the operator — the turning
/// ring. A Thread at rest draws none: the nav says no "needs you"
/// (ADR 0015); the Decision card and its toast do.
pub fn mark_of(status: RowStatus) -> Option<Mark> {
    match status {
        RowStatus::Done => Some(Mark::Dot(OK)),
        RowStatus::Failed => Some(Mark::Dot(DANGER)),
        RowStatus::Working | RowStatus::Failing | RowStatus::Background | RowStatus::NeedsYou => {
            Some(Mark::Working)
        }
        RowStatus::Idle | RowStatus::Parked => None,
    }
}

/// Where a row stands: in the list, its mark's slot leading; on a shelf,
/// without one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowKind {
    Listed,
    Shelved,
}

/// The Project's tag (the prototype's `.ptag`): its first two letters,
/// capitals.
pub fn tag_text(project: &str) -> SharedString {
    project.chars().take(2).collect::<String>().to_uppercase().into()
}

/// What the cockpit wires into a row: its actions, shown in the age's
/// place under the pointer, and whether they stay up whatever the pointer
/// does (their Snooze menu is open).
#[derive(Default)]
pub struct RowDoors {
    pub actions: Vec<AnyElement>,
    pub held: bool,
}

/// A Thread's row. `time` is what its right column says (its age, a
/// snoozed Thread's wake); `title` is the title's leaf (the cockpit hands
/// in a rename target, or the live field while renaming: `editing`).
pub fn thread_row(
    row: &ThreadRow,
    kind: RowKind,
    time: SharedString,
    title: impl IntoElement,
    doors: RowDoors,
    editing: bool,
    measure: &Measure,
) -> Stateful<Div> {
    draw(Some(ROW_NAME), row, kind, time, title.into_any_element(), doors, editing, measure)
}

/// A search result: a listed row under its own name, `SEL` while the
/// keyboard's highlight is on it (`lit`).
pub fn result_row(row: &ThreadRow, age: SharedString, lit: bool, measure: &Measure) -> Stateful<Div> {
    let row = ThreadRow {
        picked: lit,
        ..row.clone()
    };
    let title = row.name.clone().into_any_element();
    draw(Some("nav-result"), &row, RowKind::Listed, age, title, RowDoors::default(), false, measure)
}

/// A live row's name: its id, selector and blend key.
const ROW_NAME: &str = "nav-thread";

/// A row that has left the list, as it was last drawn, for its ghost to
/// fade (`flip::ListMotion`): no doors, no hover, and none of a live row's
/// ids or selectors, so nothing addresses it.
pub fn ghost_row(row: &ThreadRow, kind: RowKind, time: SharedString, measure: &Measure) -> Stateful<Div> {
    let title = div().child(row.name.clone()).into_any_element();
    draw(None, row, kind, time, title, RowDoors::default(), false, measure)
}

/// A row's title ink and weight: `TEXT_ROW` blending to `TEXT` under the
/// pointer (`hover`), `TEXT` on a shown or picked row, `W_LABEL` on the
/// shown one.
pub fn title_face(row: &ThreadRow, hover: f32) -> (Hsla, FontWeight) {
    let ink = if row.selected || row.picked {
        rgb(TEXT).into()
    } else {
        motion::mix(rgb(TEXT_ROW).into(), rgb(TEXT).into(), hover)
    };
    (ink, if row.selected { W_LABEL } else { W_BODY })
}

/// A row named `name` (`None` for a ghost, which nothing addresses).
#[allow(clippy::too_many_arguments)]
fn draw(
    name: Option<&'static str>,
    row: &ThreadRow,
    kind: RowKind,
    time: SharedString,
    title: AnyElement,
    doors: RowDoors,
    editing: bool,
    measure: &Measure,
) -> Stateful<Div> {
    let id = row.tag();
    let live = name.is_some();
    let key = id.key(name.unwrap_or("nav-ghost"));
    let hover = if live { motion::hover_t(&key) } else { 0.0 };
    let acting = !editing && !doors.actions.is_empty() && (hover > 0.0 || doors.held);
    let (ink, weight) = title_face(row, hover);
    let opacity = if row.lost() { MACHINE_LOST_OPACITY } else { 1.0 };
    #[cfg(any(test, feature = "test-support"))]
    if live {
        super::testing::DRAWN_HOVER.with(|drawn| drawn.borrow_mut().insert(key.clone(), hover));
        super::testing::DRAWN_ROWS.with(|drawn| {
            drawn.borrow_mut().insert(
                row.key,
                super::testing::DrawnRow {
                    title: (ink, weight),
                    mark: mark_of(row.status).filter(|_| kind == RowKind::Listed),
                    actions: acting,
                    opacity,
                },
            )
        });
    }
    let tag = row.project.as_deref().map(tag_text);
    let tag_w = tag.as_ref().map_or(0.0, |tag| S4 + measure.code(tag, T_2XS, W_LABEL));
    // The right column: the age, or under the pointer the actions, which
    // reach `S2` into the padding and draw the tag `S2` closer.
    let actions_w = doors.actions.len() as f32 * CTL_XS;
    let end_w = if acting {
        let tag_pull = if tag.is_some() { S2 } else { 0.0 };
        tag_w - tag_pull + S4 + actions_w - S2
    } else {
        tag_w + S4 + AGE_W
    };
    let lead_w = match kind {
        RowKind::Listed => ICON + S4,
        RowKind::Shelved => 0.0,
    };
    let title_w = measure.inner_width() - 2.0 * S4 - lead_w - end_w;
    let fill: Option<Hsla> = if row.selected || row.picked {
        Some(SEL.into())
    } else if hover > 0.0 {
        Some(motion::mix(TRANSPARENT.into(), HOVER.into(), hover))
    } else {
        None
    };
    let title = tagged(fitted_in(title_w, T_MD, ink, weight, title), live, "nav-title", id)
        .when(row.retitling, |title| title.opacity(NAV_RETITLING_OPACITY));
    let end: AnyElement = if acting {
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .mr(px(-S2))
            .children(doors.actions)
            .into_any_element()
    } else {
        components::tabular(
            tagged(div(), live, "nav-row-time", id)
                .flex()
                .flex_shrink_0()
                .justify_end()
                .w(px(AGE_W))
                .text_size(px(T_SM))
                .text_color(rgb(TEXT_3))
                .child(time),
        )
        .into_any_element()
    };
    let frame = if live {
        let selector = key.clone();
        div()
            .id(gpui::ElementId::from(key.clone()))
            .debug_selector(move || selector.to_string())
            .on_hover(motion::hover_row(key))
    } else {
        div().id(gpui::ElementId::from(key))
    };
    frame
        .relative()
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(S4))
        .h(px(ROW))
        // A hairline to whatever follows, as `.nrow`'s margin.
        .mb(px(HAIRLINE_W))
        .px(px(S4))
        .rounded(px(R_CTL))
        .cursor_pointer()
        .overflow_hidden()
        .whitespace_nowrap()
        .font_weight(weight)
        .when_some(fill, |frame, fill| frame.bg(fill))
        .when(opacity < 1.0, |frame| frame.opacity(opacity))
        .when(kind == RowKind::Listed, |frame| {
            frame.child(status_mark(mark_of(row.status)))
        })
        .child(title)
        .children(tag.map(|tag| {
            tagged(div(), live, "nav-row-tag", id)
                .flex_shrink_0()
                .when(acting, |tag| tag.mr(px(-S2)))
                .font_family(FONT_CODE)
                .text_size(px(T_2XS))
                .line_height(px(T_2XS))
                .font_weight(W_LABEL)
                .text_color(rgb(TEXT_3))
                .child(tag)
        }))
        .child(end)
}

/// `debug_selector(name-tag)` on a live row's part; nothing on a ghost's.
fn tagged<E: gpui::InteractiveElement>(element: E, live: bool, name: &'static str, tag: RowTag) -> E {
    if live {
        element.debug_selector(move || tag.key(name).to_string())
    } else {
        element
    }
}

// ------------------------------------------------------------- the actions

/// One of a row's actions: a 12px glyph in a `CTL_XS` icon button, named
/// in its tooltip.
fn action(name: &'static str, id: RowTag, glyph: &'static str, label: &'static str, cx: &App) -> Button {
    face(name, id, glyph, label, cx).nav_tooltip(label)
}

/// The button an action is drawn as, before anything names it.
fn face(name: &'static str, id: RowTag, glyph: &'static str, label: &'static str, cx: &App) -> Button {
    icon_button(id.key(name), glyph, IconSize::Inline, label, cx)
}

/// Snooze, the face of the button that opens its menu; the menu's door
/// gives it its tooltip while the menu is shut.
pub fn snooze_button(id: RowTag, cx: &App) -> Button {
    face("nav-snooze", id, icons::CLOCK_FACE, "Snooze thread", cx)
}

/// Park. The cockpit parks, and a press held across rows sweeps them.
pub fn park_button(id: RowTag, cx: &App) -> Button {
    action("nav-park", id, icons::PARK, "Park thread", cx)
}

/// A snoozed row's Wake.
pub fn wake_button(id: RowTag, cx: &App) -> Button {
    action("nav-wake", id, icons::ALARM_CLOCK_OFF, "Wake thread", cx)
}

/// A parked row's Revive.
pub fn revive_button(id: RowTag, cx: &App) -> Button {
    action("nav-revive", id, icons::UNDO_2, "Revive", cx)
}

/// A pull request's line on the hover card: its glyph, its number and its
/// title.
pub fn pr_line(pr: &NavPr) -> Div {
    let tint = pr.state.tint();
    div()
        .flex()
        .flex_1()
        .min_w_0()
        .items_center()
        .gap(px(S3))
        .child(icon(pr.state.glyph(), ICON_SM, tint))
        .child(components::tabular(
            div()
                .flex_shrink_0()
                .text_color(rgb(TEXT))
                .child(format!("#{}", pr.number)),
        ))
        .children(pr.title.clone().map(|title| {
            div()
                .min_w_0()
                .truncate()
                .text_color(rgb(TEXT_ROW))
                .child(title)
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// A quiet row says `now` in its first minute, then its age.
    #[test]
    fn a_row_says_now_then_its_age() {
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let after = |secs| row_age(at, at + Duration::from_secs(secs));
        assert_eq!(after(0), "now");
        assert_eq!(after(59), "now");
        assert_eq!(after(12 * 60), "12m");
        assert_eq!(after(3 * 3600), "3h");
        assert_eq!(after(2 * 86_400), "2d");
    }

    /// The tag is the Project's first two letters, in capitals.
    #[test]
    fn the_tag_is_two_capitals() {
        assert_eq!(tag_text("ferrite"), "FE");
        assert_eq!(tag_text("Storefront"), "ST");
        assert_eq!(tag_text("x"), "X");
    }

    /// A row says working, done or failed, and nothing at rest: a Thread
    /// waiting on the operator turns as a working one does.
    #[test]
    fn a_row_marks_working_done_or_failed() {
        for status in [
            RowStatus::Working,
            RowStatus::Failing,
            RowStatus::Background,
            RowStatus::NeedsYou,
        ] {
            assert_eq!(mark_of(status), Some(Mark::Working), "{status:?}");
        }
        assert_eq!(mark_of(RowStatus::Done), Some(Mark::Dot(OK)));
        assert_eq!(mark_of(RowStatus::Failed), Some(Mark::Dot(DANGER)));
        assert_eq!(mark_of(RowStatus::Idle), None);
        assert_eq!(mark_of(RowStatus::Parked), None);
    }
}
