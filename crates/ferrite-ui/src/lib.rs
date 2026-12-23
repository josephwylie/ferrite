// Ferrite's shared UI: what the Cockpit and the Pane both draw with.
pub mod age;
pub mod answer;
pub mod arrival;
pub mod art;
pub mod card;
pub mod choice;
pub mod components;
pub mod controls;
#[cfg(any(test, feature = "test-support"))]
pub mod face;
pub mod field;
pub mod file_row;
pub mod float;
pub mod form;
pub mod frame;
pub mod fuzzy;
pub mod glass;
pub mod group;
pub mod icons;
pub mod keymap;
pub mod launch;
pub mod layer;
pub mod list_row;
pub mod loops_overlay;
pub mod menu;
pub mod motion;
pub mod pill;
pub mod platform_text;
pub mod pointer;
pub mod resize;
pub mod project_badge;
pub mod provider;
pub mod pull_request;
mod scrollbar;
#[cfg(any(test, feature = "test-support"))]
pub use scrollbar::painted_thumb_in;
pub mod sheet;
pub mod source;
pub mod status_mark;
pub mod stop;
pub mod surface_head;
pub mod tab_scroll;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
pub mod theme;
mod working_mark;

use gpui::App;

/// The bundled faces, compiled in: Inter for the chrome and prose
/// (`theme::FONT_UI`), Geist Mono for code (`theme::FONT_CODE`). gpui sets
/// no variation axis, so each weight is its own static file: Inter's are
/// instanced from its variable font at the text optical size, Book (450)
/// among them, as the prototype draws, and carry no `STAT` table:
/// DirectWrite names a family from it, which made these `Inter Text`, Book
/// at weight 1, and Windows drew the chrome in its fallback face. Each
/// family's weights share their typographic family name, and CoreText /
/// DirectWrite resolve the right one from `.font_weight(..)`: never reach a
/// weight by family name.
pub static UI_FACES: [&[u8]; 4] = [
    include_bytes!("../assets/fonts/Inter-Book.ttf"),
    include_bytes!("../assets/fonts/Inter-BookItalic.ttf"),
    include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
];

/// Geist Mono: regular, italic, medium, semibold, bold.
pub static CODE_FACES: [&[u8]; 5] = [
    include_bytes!("../assets/fonts/GeistMono.ttf"),
    include_bytes!("../assets/fonts/GeistMono-Italic.ttf"),
    include_bytes!("../assets/fonts/GeistMono-Medium.ttf"),
    include_bytes!("../assets/fonts/GeistMono-SemiBold.ttf"),
    include_bytes!("../assets/fonts/GeistMono-Bold.ttf"),
];

/// Every bundled face.
pub fn fonts() -> impl Iterator<Item = &'static [u8]> {
    UI_FACES.iter().chain(&CODE_FACES).copied()
}

/// Registers the bundled faces. Call it before anything lays out text:
/// `add_fonts` returns a Result, and a discarded one fails silently — you get
/// the system font and no explanation.
pub fn register_fonts(cx: &App) {
    cx.text_system()
        .add_fonts(
            fonts()
                .map(|face| std::borrow::Cow::Owned(platform_text::browser_baseline(face)))
                .collect(),
        )
        .expect("the bundled faces load");
}

#[cfg(test)]
mod faces {
    #[test]
    fn no_bundled_face_carries_a_style_table() {
        for face in super::fonts() {
            let tables = u16::from_be_bytes([face[4], face[5]]) as usize;
            assert!((0..tables).all(|i| &face[12 + 16 * i..][..4] != b"STAT"));
        }
    }
}

/// The vendored gpui's port of upstream zed#65952 (vendor/README.md): an
/// entity read only by a deferred draw or a paint callback under a reused
/// cached view keeps the window subscribed to it. gpui-pre is not a
/// workspace member, so its own copy of this test does not run; this is it.
#[cfg(test)]
mod vendored_gpui {
    use std::{cell::Cell, rc::Rc};

    use gpui::{
        canvas, deferred, prelude::*, px, AnyElement, Context, Entity, StyleRefinement,
        TestAppContext, Window,
    };

    struct Leaf {
        value: usize,
        output: Rc<Cell<usize>>,
    }

    struct Panel {
        leaf: Entity<Leaf>,
        deferred_child: bool,
        renders: Rc<Cell<usize>>,
    }

    impl Render for Panel {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            let leaf = self.leaf.clone();
            let child = canvas(
                |_, _, _| {},
                move |_, _, _, cx| {
                    let leaf = leaf.read(cx);
                    leaf.output.set(leaf.value);
                },
            )
            .size(px(50.));
            if self.deferred_child {
                deferred(child).into_any_element()
            } else {
                child.into_any_element()
            }
        }
    }

    struct Root {
        panel: Entity<Panel>,
        deferred_panel: bool,
        renders: Rc<Cell<usize>>,
    }

    impl Render for Root {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            let panel: AnyElement = self
                .panel
                .clone()
                .cached(StyleRefinement::default().size(px(100.)))
                .into_any_element();
            if self.deferred_panel {
                deferred(panel).into_any_element()
            } else {
                panel
            }
        }
    }

    #[gpui::test]
    fn a_reused_cached_view_keeps_what_it_read_subscribed(cx: &mut TestAppContext) {
        for deferred_child in [true, false] {
            for deferred_panel in [false, true] {
                let context = format!("deferred child {deferred_child}, panel {deferred_panel}");
                let output = Rc::new(Cell::new(0));
                let renders = Rc::new(Cell::new(0));
                let root_renders = Rc::new(Cell::new(0));
                let leaf = cx.new(|_| Leaf {
                    value: 1,
                    output: output.clone(),
                });
                let panel = cx.new(|_| Panel {
                    leaf: leaf.clone(),
                    deferred_child,
                    renders: renders.clone(),
                });
                let window = cx.add_window(|_, _| Root {
                    panel,
                    deferred_panel,
                    renders: root_renders.clone(),
                });
                cx.run_until_parked();
                assert_eq!(output.get(), 1, "{context}");
                let initial = renders.get();
                for _ in 0..2 {
                    window.update(cx, |_, _, cx| cx.notify()).unwrap();
                    cx.run_until_parked();
                    assert_eq!(
                        renders.get(),
                        initial,
                        "the panel reuses its cache: {context}"
                    );
                }
                let before = root_renders.get();
                leaf.update(cx, |leaf, cx| {
                    leaf.value = 2;
                    cx.notify();
                });
                cx.run_until_parked();
                assert!(
                    root_renders.get() > before,
                    "the leaf redraws the window: {context}"
                );
                // A plain entity read has no dispatch-tree path to the
                // cached panel: refresh to run its paint callback again.
                window.update(cx, |_, window, _| window.refresh()).unwrap();
                cx.run_until_parked();
                assert_eq!(output.get(), 2, "{context}");
            }
        }
    }
}
