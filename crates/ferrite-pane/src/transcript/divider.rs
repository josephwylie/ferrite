//! The rows between messages: where the history goes on past those here, a
//! Delegate's divider, the date and a compaction.

use ferrite_core::transcript::Block;
use gpui::{div, prelude::*, px, AnyElement, Entity, MouseButton, SharedString};

use super::{More, ParentLink, TranscriptEvent, TranscriptView};
use crate::pane;
use ferrite_ui::theme;

/// Which end of the rows a boundary stands at.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Edge {
    Above,
    Below,
}

/// What stands at an `edge` of the rows where the history goes on
/// (`RowKind::Above`, `RowKind::Below`): quiet words saying that more is on its
/// way, or that it could not be read, with a `Retry`, and a hairline between
/// them and the rows. It is as tall either way: what it says changes no
/// row's place.
pub(super) fn boundary(edge: Edge, more: More, view: Option<Entity<TranscriptView>>) -> AnyElement {
    let says = match (edge, more) {
        (Edge::Above, More::Coming) => "Loading earlier messages\u{2026}",
        (Edge::Above, More::Unread) => "Earlier messages couldn\u{2019}t be read.",
        (Edge::Below, More::Coming) => "Loading later messages\u{2026}",
        (Edge::Below, More::Unread) => "Later messages couldn\u{2019}t be read.",
    };
    let retry = view.filter(|_| more == More::Unread).map(|view| {
        pane::inline_button("history-retry", "Retry")
            .debug_selector(|| "history-retry".into())
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cx.stop_propagation();
                gpui::base::TextSelection::clear(window, cx);
                view.update(cx, |_, cx| cx.emit(TranscriptEvent::ReadAgain));
            })
    });
    let line = || div().w_full().h(px(theme::HAIRLINE_W)).bg(divider_line());
    let words = div()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(theme::S3))
        .w_full()
        .h(px(theme::BAR))
        .child(says)
        .children(retry);
    let row = div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .font_family(theme::FONT_UI)
        .text_size(px(theme::T_SM))
        .line_height(px(theme::LH_SM))
        .text_color(gpui::rgb(theme::TEXT_2));
    match edge {
        Edge::Above => row.debug_selector(|| "earlier-boundary".into()).child(words).child(line()),
        Edge::Below => row.debug_selector(|| "later-boundary".into()).child(line()).child(words),
    }
    .into_any_element()
}

/// A Delegate's divider (T3's `TimelineSystemDivider` under its `Subagent
/// of`): between hairlines, the bot and `Delegate of`, then `· Release
/// check on mac` at 70%, cut at `PARENT_DETAIL_W`. While its machine is
/// reached it is a pill that opens the parent (`Open parent thread`).
/// Ferrite's noun is Delegate where T3 says Subagent (ADR 0047).
pub(super) fn parent_divider(parent: &ParentLink, view: Option<Entity<TranscriptView>>) -> AnyElement {
    use ferrite_ui::{components, icons};
    let content = div()
        .flex()
        .min_w_0()
        .items_center()
        .gap(px(theme::S3))
        .text_size(px(theme::T_SM))
        .line_height(px(theme::LH_SM))
        .child(icons::icon(icons::BOT, theme::ICON_SM, theme::TEXT_2).flex_shrink_0())
        .child(div().flex_shrink_0().font_weight(theme::W_LABEL).child("Delegate of"))
        .child(
            div()
                .debug_selector(|| "parent-divider-detail".into())
                .min_w_0()
                .max_w(px(theme::PARENT_DETAIL_W))
                .truncate()
                .opacity(0.7)
                .child(SharedString::from(format!(
                    "\u{b7}\u{a0}{} on {}",
                    parent.title, parent.machine
                ))),
        );
    let pill = match view.filter(|_| parent.opens) {
        Some(view) => components::button("parent-divider-open")
            .debug_selector(|| "parent-divider-open".into())
            .accessibility_label("Open parent thread")
            .tooltip_builder(ferrite_ui::menu::tooltip("Open parent thread"))
            .min_w_0()
            .h(px(theme::PARENT_PILL_H))
            .px(px(theme::S4))
            .py(px(theme::S2))
            .rounded_full()
            .border_1()
            .border_color(divider_line())
            .text_color(gpui::rgb(theme::TEXT_2))
            .child(content)
            .on_click(move |_, _, cx| view.update(cx, |_, cx| cx.emit(TranscriptEvent::OpenParent)))
            .into_any_element(),
        None => div()
            .min_w_0()
            .px(px(theme::S4))
            .py(px(theme::S2))
            .child(content)
            .into_any_element(),
    };
    divider(divider_line())
        .debug_selector(|| "parent-divider".into())
        .text_color(gpui::rgb(theme::TEXT_2))
        .child(pill)
        .child(divider_rule(divider_line()))
        .into_any_element()
}

/// A long thread's date divider (`RowKind::Divider`) over the first prompt
/// of a new day: the day, centred and quiet in `TEXT_2` at the meta
/// size, between `LINE` hairlines.
pub(super) fn date_divider(prompt: &Block) -> gpui::Div {
    let day = prompt
        .sent_at
        .as_deref()
        .and_then(ferrite_core::clock::parse_local)
        .map(|at| ferrite_core::clock::day_heading(at, ferrite_core::clock::now()))
        .unwrap_or_default();
    divider(divider_line())
        .debug_selector(|| "date-divider".into())
        .text_color(gpui::rgb(theme::TEXT_2))
        .child(div().flex_shrink_0().child(SharedString::from(day)))
        .child(divider_rule(divider_line()))
}

/// T3's line / label / line separator: 12px text `S5` from a
/// hairline either side in `rule`, `S2` above and below. The
/// caller adds the label and the second rule.
fn divider(rule: gpui::Hsla) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap(px(theme::S5))
        .w_full()
        .min_w_0()
        .py(px(theme::S2))
        .font_family(theme::FONT_UI)
        .text_size(px(theme::T_SM))
        .line_height(px(theme::LH_SM))
        .child(divider_rule(rule))
}

/// A divider's hairline ink: `LINE` at 70% (T3's `bg-border/70`).
fn divider_line() -> gpui::Hsla {
    gpui::Hsla::from(theme::LINE).opacity(0.7)
}

fn divider_rule(ink: gpui::Hsla) -> gpui::Div {
    div().flex_1().h(px(theme::HAIRLINE_W)).bg(ink)
}

/// A context compaction (`RowKind::Compaction`, T3's
/// `ContextCompactionTimelineRow`): `Minimize2 · Context compacted 367K →
/// 27.7K tokens` centred between hairlines, the arrow a 12px icon, in
/// `TEXT_2`; shining (`Shine::Activity`) while it runs. A failure reads
/// in `DANGER` with `CircleAlert`, its reason after a `·` at 80%, and its
/// rules in `DANGER` at 30%.
pub(crate) fn compaction_divider(compaction: &ferrite_core::transcript::Compaction) -> gpui::Div {
    use ferrite_ui::{components, icons};
    let failed = compaction.report.failure.is_some();
    let ink = if failed { theme::DANGER } else { theme::TEXT_2 };
    let rule: gpui::Hsla = if failed {
        gpui::Hsla::from(gpui::rgb(theme::DANGER)).opacity(0.3)
    } else {
        divider_line()
    };
    let glyph = |path| icons::icon(path, theme::ICON_SM, ink).flex_shrink_0();
    let mut label = div()
        .flex()
        .min_w_0()
        .items_center()
        .gap(px(theme::S3))
        .child(glyph(if failed { icons::CIRCLE_ALERT } else { icons::MINIMIZE }));
    let title = compaction.title();
    label = match compaction.counts() {
        Some((before, after)) => label
            .child(SharedString::from(format!("{title} {before}")))
            .child(glyph(icons::ARROW_RIGHT))
            .child(SharedString::from(format!("{after} tokens"))),
        None if compaction.running => label.child(components::shine(title, ink, components::Shine::Activity)),
        None => label.child(title),
    };
    if let Some(reason) = compaction.report.failure.as_deref().filter(|r| !r.is_empty()) {
        label = label.child(
            div()
                .min_w_0()
                .truncate()
                .opacity(0.8)
                .child(SharedString::from(format!("\u{b7} {reason}"))),
        );
    }
    divider(rule)
        .debug_selector(|| "compaction-divider".into())
        .text_color(gpui::rgb(ink))
        .child(label)
        .child(divider_rule(rule))
}
