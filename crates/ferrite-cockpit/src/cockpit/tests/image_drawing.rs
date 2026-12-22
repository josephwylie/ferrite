//! Drawing on a draft's image (`cockpit/image_drawing.rs`): the pencil on
//! its chip opens the tools over it, Done puts the marks into the file the
//! draft sends, and drawing again starts from them.
use super::*;
use ferrite_core::browser_annotations::Drawing;
use gpui::Modifiers;
use std::path::PathBuf;

const GROUND: [u8; 4] = [90, 140, 200, 255];

/// A draft holding two images, under the keys the app binds.
fn drafted<'a>(
    name: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<CockpitView>, [PathBuf; 2], &'a mut gpui::VisualTestContext) {
    let (core, _fake) = cockpit(name, 1);
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1440.), px(900.)));
    let dir = std::env::temp_dir().join(format!("ferrite-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let images = ["one.png", "two.png"].map(|name| {
        let path = dir.join(name);
        image::RgbaImage::from_pixel(1200, 800, image::Rgba(GROUND)).save(&path).unwrap();
        path
    });
    let composer = view.read_with(cx, |view, cx| view.panes[0].composer(cx));
    composer.update(cx, |composer, cx| composer.add_local_files(&images, cx));
    tick(cx);
    (view, images, cx)
}

fn files(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Vec<PathBuf> {
    view.read_with(cx, |view, cx| view.panes[0].composer(cx).read(cx).content().files)
}

fn press(selector: &'static str, cx: &mut gpui::VisualTestContext) {
    let at = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn")).center();
    cx.simulate_click(at, Modifiers::none());
    tick(cx);
}

/// A drag over the picture, from and to fractions of it.
fn drag(from: (f32, f32), to: (f32, f32), cx: &mut gpui::VisualTestContext) {
    let stage = cx.debug_bounds("annotation-stage").unwrap();
    let at = |(x, y): (f32, f32)| {
        stage.origin + gpui::point(stage.size.width * x, stage.size.height * y)
    };
    cx.simulate_mouse_down(at(from), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(at(to), MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(at(to), MouseButton::Left, Modifiers::none());
    tick(cx);
}

/// How many pixels of the image at `path` are no longer its ground.
fn inked(path: &std::path::Path) -> usize {
    let image = image::open(path).unwrap().into_rgba8();
    assert_eq!(image.dimensions(), (1200, 800), "at its own size");
    image.pixels().filter(|pixel| pixel.0 != GROUND).count()
}

#[gpui::test]
fn marks_drawn_on_a_drafts_image_are_in_the_file_it_sends(cx: &mut TestAppContext) {
    let (view, [one, two], cx) = drafted("draw-on-image", cx);
    press("tray-image-1-draw", cx);
    assert!(cx.debug_bounds("image-drawing").is_some());
    press("annotation-tool-Arrow", cx);
    drag((0.3, 0.3), (0.6, 0.6), cx);
    press("annotation-tool-Text", cx);
    press("annotation-stage", cx);
    cx.simulate_input("broken here");
    cx.simulate_keystrokes("enter");
    tick(cx);
    press("image-drawing-done", cx);
    cx.run_until_parked();
    tick(cx);

    let sent = files(&view, cx);
    assert_eq!(sent[0], one, "the other image is as it was");
    assert_ne!(sent[1], two);
    assert_eq!(sent[1].file_name(), two.file_name());
    let both = inked(&sent[1]);
    assert!(both > 500, "{both}");
    assert_eq!(inked(&two), 0, "the original stands");
    let prompt = view.read_with(cx, |view, cx| view.panes[0].composer(cx).read(cx).prompt());
    assert!(prompt.contains(&serde_json::to_string(&sent[1]).unwrap()), "{prompt}");
    let marked = view.read_with(cx, |view, cx| {
        view.panes[0].composer(cx).read(cx).content().marked
    });
    assert!(matches!(
        marked[0].drawings.as_slice(),
        [Drawing::Arrow { .. }, Drawing::Text { text, .. }] if text == "broken here"
    ));

    // Drawn on again it opens on its marks, and undo takes one off.
    press("tray-image-1-draw", cx);
    cx.simulate_keystrokes("secondary-z enter");
    cx.run_until_parked();
    tick(cx);
    let arrow = files(&view, cx);
    assert!((1..both).contains(&inked(&arrow[1])), "the label is off it");

    // With none left it is the image it was.
    press("tray-image-1-draw", cx);
    press("annotation-undo", cx);
    press("image-drawing-done", cx);
    assert_eq!(files(&view, cx), [one, two]);
}

#[gpui::test]
fn escape_gives_up_a_label_then_the_marks(cx: &mut TestAppContext) {
    let (view, images, cx) = drafted("draw-escape", cx);
    press("tray-image-0-draw", cx);
    press("annotation-tool-Text", cx);
    press("annotation-stage", cx);
    cx.simulate_input("never mind");
    cx.simulate_click(gpui::point(px(2.), px(2.)), Modifiers::none());
    tick(cx);
    assert!(
        view.read_with(cx, |view, cx| view.sheet_up(cx)),
        "a press outside loses no label being typed"
    );
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(cx.debug_bounds("annotation-label").is_none());
    assert!(view.read_with(cx, |view, cx| view.sheet_up(cx)));
    press("annotation-tool-Pen", cx);
    drag((0.3, 0.3), (0.6, 0.6), cx);
    cx.simulate_click(gpui::point(px(2.), px(2.)), Modifiers::none());
    tick(cx);
    assert!(
        view.read_with(cx, |view, cx| view.sheet_up(cx)),
        "a press outside loses no marks"
    );
    cx.simulate_keystrokes("escape");
    tick(cx);
    assert!(!view.read_with(cx, |view, cx| view.sheet_up(cx)));
    assert_eq!(files(&view, cx), images);
}
