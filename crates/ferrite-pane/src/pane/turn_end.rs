//! How a turn ended: its stamp, a notice line, and the failure strip
//! under a failed turn.

use super::*;
use super::block::RowCx;
use super::tools::activity_line;

/// The failure strip (SPEC §5.9 item 4), the transcript's tail row under
/// a failed turn's failure line:
/// `BAR` at `R_CARD` on `FAIL_STRIP`, an `x-circle` in
/// `DANGER`, why it failed (`API Error: 529 overloaded`) in `TEXT`, cut to
/// one line, and at the right its wired presses (`strip_button`): `Retry`,
/// which a closed Session goes without, and the sign-in of a CLI that is
/// not signed in on another Machine.
pub fn failure_strip(key: u64, words: SharedString, presses: Option<AnyElement>) -> Div {
    div()
        .debug_selector(move || format!("failure-strip-{key}"))
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(theme::S4))
        .w_full()
        .min_w_0()
        .h(px(theme::BAR))
        .pl(px(theme::S5))
        .pr(px(theme::S3))
        .rounded(px(theme::R_CARD))
        .bg(theme::FAIL_STRIP)
        .font_family(theme::FONT_UI)
        .text_size(px(theme::T_MD))
        .line_height(px(theme::LH_LG))
        .whitespace_nowrap()
        .child(icon(icons::X_CIRCLE, theme::ICON, DANGER))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(rgb(TEXT))
                .child(words),
        )
        .child(div().flex_1())
        .children(presses)
}

/// A press on the strip, `Retry` among them: `CTL_SM` at `R_CTL` on
/// `SEL`, padded `S4`, `label` at `W_LABEL` in `TEXT`.
/// `name` and `key` make its selector (`failure-retry-7`). The caller wires
/// the press.
pub fn strip_button(
    name: &'static str,
    key: u64,
    label: impl Into<SharedString>,
    cx: &gpui::App,
) -> gpui::component::button::Button {
    components::faded_button(
        (name, key as usize),
        theme::SEL.into(),
        theme::SEL.into(),
        theme::SEL.into(),
        rgb(TEXT).into(),
        cx,
    )
    .debug_selector(move || format!("{name}-{key}"))
    .flex_shrink_0()
    .h(px(theme::CTL_SM))
    .px(px(theme::S4))
    .rounded(px(theme::R_CTL))
    .child(
        components::text_ui()
            .text_size(px(theme::T_MD))
            .font_weight(theme::W_LABEL)
            .text_color(rgb(TEXT))
            .child(label.into()),
    )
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
    components::tabular(activity_line(row_cx.grid(), None, words))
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
