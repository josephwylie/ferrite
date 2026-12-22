use super::*;
use ferrite_core::{
    browser::{Document, TabId},
    browser_annotations::{self, Capture, Ink, Point as EvidencePoint, Selection, Viewport},
};
use gpui::{Modifiers, MouseButton, TestAppContext};
use std::cell::Cell;

fn evidence(name: &str) -> (PathBuf, Annotation, Vec<u8>) {
    let root = std::env::temp_dir().join(format!("ferrite-editor-{name}-{}", std::process::id()));
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
        1000,
        500,
        image::Rgba([240, 240, 240, 255]),
    ))
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
    let png = png.into_inner();
    let retained = browser_annotations::retain(
        &root,
        Capture {
            document: Document {
                tab: TabId(12),
                generation: 9,
            },
            native_generation: 7,
            url: "https://example.test/retained".into(),
            viewport: Viewport {
                width_css: 800.,
                height_css: 400.,
                device_scale: 1.25,
            },
            selection: Selection::Region {
                x: 20.,
                y: 30.,
                width: 90.,
                height: 60.,
            },
        },
        &png,
        String::new(),
        vec![],
    )
    .unwrap();
    (root, retained, png)
}

#[gpui::test]
fn annotation_editor_pointer_feedback_preserves_capture(cx: &mut TestAppContext) {
    let (root, retained, png) = evidence("drawing-tools");
    let original = retained.clone();
    let (editor, cx) = cx.add_window_view(|_, cx| {
        AnnotationEditor::new(retained.clone(), retained.original().unwrap().into(), cx)
    });
    cx.simulate_resize(size(px(600.), px(700.)));
    let board = editor.read_with(cx, |editor, _| editor.board.clone().unwrap());
    let picture = board.read_with(cx, |board, _| board.picture_bounds().unwrap());
    assert_eq!(
        picture.size,
        size(px(600.), px(300.)),
        "Controls overlay the full capture canvas"
    );
    let popover = cx.debug_bounds("annotation-popover").unwrap();
    assert_eq!(popover.size.width, px(360.), "T3 compact composer width");
    assert!(
        popover.size.height <= px(52.),
        "Options start collapsed: {popover:?}"
    );
    assert!(cx.debug_bounds("annotation-ink-Blue").is_none());
    let rectangle = cx
        .debug_bounds("annotation-tool-Rectangle")
        .expect("Rectangle tool");
    assert_eq!(rectangle.size.height, px(ferrite_ui::theme::CTL), "a drawing tool is a tab");
    cx.simulate_click(rectangle.center(), Modifiers::none());
    let bounds = board.read_with(cx, |board, _| board.picture_bounds().unwrap());
    let from = bounds.origin + point(bounds.size.width * 0.25, bounds.size.height * 0.25);
    let to = bounds.origin + point(bounds.size.width * 0.75, bounds.size.height * 0.75);
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    board.read_with(cx, |board, _| {
        assert_eq!(
            board.drawings(),
            &[Drawing::Rectangle {
                bounds: Rect {
                    x: 200.,
                    y: 100.,
                    width: 400.,
                    height: 200.
                },
                ink: Ink {
                    color: format!("#{:06x}", ferrite_ui::theme::ACCENT),
                    width: 3.
                }
            }]
        );
    });
    board.update(cx, |board, cx| {
        board.undo(cx);
        assert!(board.drawings().is_empty());
        board.redo(cx);
    });
    // Every drawing tool reaches the same public feedback collection through
    // its real toolbar and pointer handlers; no native BrowserView is involved.
    let options = cx.debug_bounds("annotation-options").unwrap();
    assert_eq!(options.size, size(px(ferrite_ui::theme::CTL), px(ferrite_ui::theme::CTL)));
    cx.simulate_click(options.center(), Modifiers::none());
    let blue = cx.debug_bounds("annotation-ink-Blue").unwrap();
    cx.simulate_click(blue.center(), Modifiers::none());
    let width = cx.debug_bounds("annotation-width-6").unwrap();
    assert_eq!(width.size.height, px(ferrite_ui::theme::CTL), "a style is a tab");
    cx.simulate_click(width.center(), Modifiers::none());
    for (name, selector) in [
        ("Pen", "annotation-tool-Pen"),
        ("Line", "annotation-tool-Line"),
        ("Arrow", "annotation-tool-Arrow"),
        ("Ellipse", "annotation-tool-Ellipse"),
        ("Steps", "annotation-tool-Steps"),
    ] {
        let tool = cx.debug_bounds(selector).unwrap();
        cx.simulate_click(tool.center(), Modifiers::none());
        let bounds = board.read_with(cx, |board, _| board.picture_bounds().unwrap());
        let from = bounds.origin + point(bounds.size.width * 0.25, bounds.size.height * 0.25);
        let to = bounds.origin + point(bounds.size.width * 0.75, bounds.size.height * 0.75);
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
        board.read_with(cx, |board, _| {
            let ink = match (name, board.drawings().last().unwrap()) {
                ("Pen", Drawing::Pen { points, ink }) => {
                    assert!(points.len() >= 2);
                    assert_eq!(points.first(), Some(&EvidencePoint { x: 200., y: 100. }));
                    assert_eq!(points.last(), Some(&EvidencePoint { x: 600., y: 300. }));
                    ink
                }
                ("Line", Drawing::Line { from, to, ink })
                | ("Arrow", Drawing::Arrow { from, to, ink }) => {
                    assert_eq!(from, &EvidencePoint { x: 200., y: 100. });
                    assert_eq!(to, &EvidencePoint { x: 600., y: 300. });
                    ink
                }
                ("Ellipse", Drawing::Ellipse { bounds, ink }) => {
                    assert_eq!(
                        bounds,
                        &Rect {
                            x: 200.,
                            y: 100.,
                            width: 400.,
                            height: 200.
                        }
                    );
                    ink
                }
                ("Steps", Drawing::Step { at, number, ink }) => {
                    assert_eq!(at, &EvidencePoint { x: 200., y: 100. });
                    assert_eq!(*number, 1);
                    ink
                }
                (_, drawing) => panic!("{name} produced {drawing:?}"),
            };
            assert_eq!(
                ink,
                &Ink {
                    color: format!("#{:06x}", ferrite_ui::theme::ANSI_BLUE),
                    width: 6.
                }
            );
        });
    }
    let bounds = board.read_with(cx, |board, _| board.picture_bounds().unwrap());
    cx.simulate_click(bounds.center(), Modifiers::none());
    board.read_with(cx, |board, _| {
        assert!(matches!(
            board.drawings().last(),
            Some(Drawing::Step { number: 2, .. })
        ))
    });
    let feedback = Rc::new(std::cell::RefCell::new(Vec::new()));
    let cancelled = Rc::new(Cell::new(false));
    let captured = feedback.clone();
    let cancellation = cancelled.clone();
    let _subscription = editor.update(cx, |_, cx| {
        cx.subscribe(&editor, move |_, _, event, _| match event {
            EditorEvent::Added { comment, drawings } => captured
                .borrow_mut()
                .push((comment.clone(), drawings.clone())),
            EditorEvent::Cancelled => cancellation.set(true),
        })
    });
    let text = cx.debug_bounds("annotation-tool-Text").unwrap();
    cx.simulate_click(text.center(), Modifiers::none());
    let bounds = board.read_with(cx, |board, _| board.picture_bounds().unwrap());
    cx.simulate_click(bounds.center(), Modifiers::none());
    assert!(cx.debug_bounds("annotation-label").is_some(), "a label is typed in place");
    cx.simulate_input("Move this label");
    let comment = cx.debug_bounds("annotation-comment").unwrap();
    cx.simulate_click(comment.center(), Modifiers::none());
    cx.simulate_input("Make this clearer");
    let add = cx.debug_bounds("annotation-add").unwrap();
    cx.simulate_click(add.center(), Modifiers::none());
    assert_eq!(feedback.borrow().len(), 1);
    let feedback = feedback.borrow();
    assert_eq!(feedback[0].0, "Make this clearer");
    assert_eq!(feedback[0].1.len(), 8);
    assert!(matches!(&feedback[0].1[0], Drawing::Rectangle { .. }));
    assert!(matches!(&feedback[0].1[1], Drawing::Pen { .. }));
    assert!(matches!(&feedback[0].1[2], Drawing::Line { .. }));
    assert!(matches!(&feedback[0].1[3], Drawing::Arrow { .. }));
    assert!(matches!(&feedback[0].1[4], Drawing::Ellipse { .. }));
    assert!(matches!(&feedback[0].1[5], Drawing::Step { number: 1, .. }));
    assert!(matches!(&feedback[0].1[6], Drawing::Step { number: 2, .. }));
    assert!(
        matches!(&feedback[0].1[7], Drawing::Text { at, text, .. } if text == "Move this label" && (at.x - 400.).abs() < 0.001 && (at.y - 200.).abs() < 0.001)
    );
    let cancel = cx.debug_bounds("annotation-cancel").unwrap();
    cx.simulate_click(cancel.center(), Modifiers::none());
    assert!(cancelled.get());
    assert_eq!(retained, original);
    assert_eq!(std::fs::read(retained.original().unwrap()).unwrap(), png);
    std::fs::remove_dir_all(root).unwrap();
}

#[gpui::test]
fn annotation_editor_retains_literal_initial_feedback(cx: &mut TestAppContext) {
    let (root, retained, png) = evidence("literal-comment");
    let literal = browser_annotations::compose("Comment", &[], &[retained.clone()]);
    let retained = retained.with_feedback(literal.clone(), vec![]).unwrap();
    let (editor, cx) = cx.add_window_view(|_, cx| {
        AnnotationEditor::new(retained.clone(), retained.original().unwrap().into(), cx)
    });
    cx.simulate_resize(size(px(320.), px(480.)));
    let popover = cx.debug_bounds("annotation-popover").unwrap();
    assert_eq!(popover.size.width, px(304.), "T3 keeps 8px at both edges");
    assert!(popover.left() >= px(8.) && popover.right() <= px(312.));
    assert!(popover.top() >= px(8.) && popover.bottom() <= px(472.));
    let feedback = Rc::new(std::cell::RefCell::new(None));
    let captured = feedback.clone();
    let _subscription = editor.update(cx, |_, cx| {
        cx.subscribe(&editor, move |_, _, event, _| {
            if let EditorEvent::Added { comment, drawings } = event {
                assert!(drawings.is_empty(), "Selection-only feedback is addable");
                *captured.borrow_mut() = Some(comment.clone());
            }
        })
    });
    cx.simulate_event(gpui::ScrollWheelEvent {
        position: point(px(160.), px(240.)),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-3000.))),
        modifiers: Modifiers::none(),
        touch_phase: gpui::TouchPhase::default(),
    });
    cx.run_until_parked();
    let add = cx.debug_bounds("annotation-add").unwrap();
    assert!(
        add.top() >= px(0.) && add.bottom() <= px(480.),
        "Add remains reachable in a short narrow Panel: {add:?}"
    );
    cx.simulate_click(add.center(), Modifiers::none());
    assert_eq!(feedback.borrow().as_ref(), Some(&literal));
    assert_eq!(retained.comment(), literal);
    assert_eq!(std::fs::read(retained.original().unwrap()).unwrap(), png);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn annotation_editor_placement_chooses_adjacent_space_and_clamps_edges() {
    let viewport = Bounds::new(point(px(100.), px(200.)), size(px(600.), px(700.)));
    let extent = size(px(360.), px(50.));
    let target =
        |x, y, width, height| Bounds::new(point(px(x), px(y)), size(px(width), px(height)));
    assert_eq!(
        editor_position(viewport, target(120., 230., 90., 60.), extent),
        point(px(218.), px(230.))
    );
    assert_eq!(
        editor_position(viewport, target(600., 230., 80., 60.), extent),
        point(px(232.), px(230.))
    );
    assert_eq!(
        editor_position(viewport, target(120., 230., 560., 60.), extent),
        point(px(320.), px(298.))
    );
    assert_eq!(
        editor_position(viewport, target(120., 820., 560., 60.), extent),
        point(px(320.), px(762.))
    );
    let narrow = Bounds::new(point(px(0.), px(0.)), size(px(320.), px(480.)));
    assert_eq!(
        editor_position(narrow, target(0., 0., 320., 480.), size(px(304.), px(50.))),
        point(px(8.), px(422.))
    );
}
