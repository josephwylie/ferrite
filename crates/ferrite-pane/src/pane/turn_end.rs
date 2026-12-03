//! How a turn ended: its stamp, a notice line, and the failure strip
//! under a failed turn.

use super::*;
use super::block::RowCx;
use super::tools::activity_line;

/// The failure strip (SPEC §5.9 item 4; the prototype's `.fail`), the
/// transcript's tail row under a failed turn: at least `BAR_LG` tall at
/// `R_CARD` on `FAIL_STRIP` inside a 1px `FAIL_STRIP_RING`, padded
/// `WELL_PAD_X` before and `S3` around, its parts `S4` apart: an
/// `x-circle` in `DANGER`, why it failed (`API Error: 529 overloaded`) in
/// `TEXT`, cut to one line and tipped with `why` (the reason a Session
/// closed mid-turn), `failed · 8:14 pm` in tabular `T_SM` `TEXT_3`
/// (`when` the turn ended, if known), and at the right its wired presses
/// (`strip_button`): `Retry`, and the sign-in of a CLI that is not signed
/// in on another Machine.
pub fn failure_strip(
    key: u64,
    words: SharedString,
    why: Option<SharedString>,
    when: Option<String>,
    presses: AnyElement,
) -> Div {
    let stamp = match when {
        Some(when) => format!("failed \u{b7} {when}"),
        None => "failed".to_string(),
    };
    div()
        .debug_selector(move || format!("failure-strip-{key}"))
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(theme::S4))
        .w_full()
        .min_w_0()
        .min_h(px(theme::BAR_LG))
        .py(px(theme::S3 - theme::HAIRLINE_W))
        .pl(px(theme::WELL_PAD_X - theme::HAIRLINE_W))
        .pr(px(theme::S3 - theme::HAIRLINE_W))
        .rounded(px(theme::R_CARD))
        .bg(theme::FAIL_STRIP)
        .border_1()
        .border_color(theme::FAIL_STRIP_RING)
        .font_family(theme::FONT_UI)
        .text_size(px(theme::T_MD))
        .line_height(px(theme::LH_TX))
        .whitespace_nowrap()
        .child(icon(icons::X_CIRCLE, theme::ICON_SM, DANGER))
        .child(
            div()
                .id(("failure-words", key as usize))
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgb(TEXT))
                .when_some(why, |words, why| words.tooltip(ferrite_ui::menu::tooltip(why)))
                .child(words),
        )
        .child(components::tabular(
            div()
                .debug_selector(move || format!("failure-stamp-{key}"))
                .flex_shrink_0()
                .text_size(px(theme::T_SM))
                .text_color(rgb(TEXT_3))
                .child(stamp),
        ))
        .child(presses)
}

/// A press on the strip, `Retry` among them: the shared plain text button.
/// `name` and `key` make its selector (`failure-retry-7`). The caller wires
/// the press.
pub fn strip_button(
    name: &'static str,
    key: u64,
    label: impl Into<SharedString>,
    cx: &gpui::App,
) -> gpui::component::button::Button {
    components::text_button((name, key as usize), components::ButtonKind::Plain, label.into(), false, cx)
        .debug_selector(move || format!("{name}-{key}"))
        .flex_shrink_0()
}

/// How a turn ended (`text::turn_stamp`), one selectable run that copies
/// back as it reads: an interrupted one is a muted activity line, all
/// `TEXT_2` (the operator did it; nothing failed); a failed one leads
/// with `failed` in `DANGER`. A completed turn has no row at its end: its
/// fold says how long it worked.
pub(super) fn turn_end(block: BlockId, end: &ferrite_core::transcript::TurnEnd, row_cx: &RowCx) -> AnyElement {
    use ferrite_core::TurnOutcome;
    let Some(text) = text::turn_stamp(end) else {
        return div().into_any_element();
    };
    let mut highlights = separators(&text);
    if matches!(end.outcome, TurnOutcome::Error(_)) && text.starts_with(theme::words::FAILED) {
        highlights.insert(
            0,
            (
                0..theme::words::FAILED.len(),
                HighlightStyle {
                    color: Some(rgb(DANGER).into()),
                    ..Default::default()
                },
            ),
        );
    }
    let words = div().child(
        div()
            .min_w_0()
            .child(row_cx.selection.line(block, text, highlights)),
    );
    components::tabular(activity_line(row_cx.grid(), words))
        .debug_selector(|| "turn-stamp".into())
        .into_any_element()
}

/// A notice's words on the one line its row has: a provider's failure
/// arrives as a reason and its stderr on lines of their own, which a
/// `LH_TX` box would clip through. The lines read as `a · b`, the
/// row's own seam; the tooltip keeps the whole.
pub(super) fn notice_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

/// The `·` seams in a transcript line: `TEXT_2`, at body weight
/// (CT-23: a seam inside the transcript reads as the words around it — the
/// status line's faint seams are the Composer's). Highlighted in place so
/// the line stays one run and copies back exactly as written.
pub(super) fn separators(text: &str) -> Vec<(std::ops::Range<usize>, HighlightStyle)> {
    text.match_indices('\u{b7}')
        .map(|(at, dot)| {
            (
                at..at + dot.len(),
                HighlightStyle {
                    color: Some(rgb(TEXT_2).into()),
                    font_weight: Some(theme::W_BODY),
                    ..Default::default()
                },
            )
        })
        .collect()
}
