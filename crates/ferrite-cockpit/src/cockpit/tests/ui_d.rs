//! WP-D's cockpit-level tests (append-only; see plans/20 §2).
#[allow(unused_imports)]
use super::*;

/// SPEC §5.5: the Composer is the prototype's card (`.composer-wrap`): at
/// most `COMPOSER_W`, centred, `S6` from the Pane's sides at least and
/// `S5` over its foot, its line `S5` in; no status line.
#[gpui::test]
fn the_composer_box_stands_inside_the_card(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("composer-reading-column", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    tick(cx);
    spoken(&fake, 0);
    for (width, height) in [(1600., 900.), (700., 700.)] {
        cx.simulate_resize(gpui::size(px(width), px(height)));
        tick(cx);
        let block = cx.debug_bounds("composer-block").unwrap();
        let editor = cx
            .debug_bounds("focused-prompt-editor")
            .or_else(|| cx.debug_bounds("prompt-editor"))
            .unwrap();
        let pane = cx.update(|window, cx| view.read(cx).pane_rects(window, cx)[0].1);
        let inset = ferrite_ui::theme::S6;
        let w = (pane.w - 2. * inset).min(ferrite_ui::theme::COMPOSER_W);
        let left = pane.x + (pane.w - w) / 2.;
        assert!(
            (block.left() - px(left)).abs() <= px(1.) && (block.size.width - px(w)).abs() <= px(1.),
            "{block:?} / {pane:?}"
        );
        let foot = ferrite_ui::theme::S5;
        assert!(
            (block.bottom() - px(pane.y + pane.h - foot)).abs() <= px(1.),
            "{block:?} / {pane:?}"
        );
        let lead = ferrite_ui::theme::S5;
        assert!(
            (editor.left() - block.left() - px(lead)).abs() <= px(0.5),
            "{editor:?} / {block:?}"
        );
        assert!(cx.debug_bounds("composer-meta").is_none(), "no status line");
    }
}
