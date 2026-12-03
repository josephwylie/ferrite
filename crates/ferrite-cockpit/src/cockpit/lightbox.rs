//! The lightbox, the prototype's `.lb-img`: an image opened anywhere in a
//! Pane — a sent image, a Composer chip, a file link, a ⌘-clicked path —
//! shown over the whole window on a dim (`theme::VEIL_LIGHTBOX`), never in
//! the Panel. The Pane's preview holds it (`Preview::lightbox`, opened by
//! `Preview::open`) and its image viewer is the picture: click to zoom,
//! pinch and pan (`image_viewer.rs`).
//!
//! The picture flies out of the thumbnail it was pressed on
//! (`Lightbox::from`, `motion::fly_in`) into its box
//! (`Lightbox::picture`) over `MOTION_LIGHTBOX`, and closed, flies back
//! into it (`fly_back`) as the dim lifts, a face no press finds. Under it
//! its name is the caption, fading in after it, with `1 of N` among more
//! than one image (a prompt's), whose ← → doors stand beside the picture;
//! the arrow keys step too. A right click on the picture opens its context
//! menu (`MenuTarget::Lightbox`): save a copy, open in its app, and the
//! zoom levels. Esc, ⌘W or a press outside the picture closes it and hands
//! the keyboard back to the Pane.

use super::*;
use ferrite_pane::preview::Lightbox;
use ferrite_ui::components::ContextPress as _;
use ferrite_ui::icons;
use ferrite_ui::theme;

gpui::actions!(lightbox, [Close]);

/// Over every float and the toasts: nothing else answers while it is up.
const LIGHTBOX_PRIORITY: usize = ferrite_ui::layer::LIGHTBOX;

impl CockpitView {
    /// The focused Pane's lightbox, while it has one open. Focus moving to
    /// another Pane (⌘}) takes the keyboard there, the lightbox kept for
    /// coming back.
    pub(super) fn lightbox(&self, cx: &gpui::App) -> Option<(usize, Lightbox)> {
        let index = self.focused(cx);
        Some((index, self.panes.get(index)?.read(cx).preview.lightbox()?))
    }

    /// Close Pane `index`'s lightbox: the keyboard is the Pane's again.
    pub(super) fn close_lightbox(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(pane) = self.panes.get(index) {
            pane.read(cx)
                .preview
                .close_lightbox(cx.background_executor().now());
            self.focus_pane(index, cx);
            cx.notify();
        }
    }

    /// ← → in the lightbox: the next or the previous of the images it was
    /// opened among.
    fn step_lightbox(&mut self, index: usize, by: isize, cx: &mut Context<Self>) {
        if self
            .panes
            .get(index)
            .is_some_and(|pane| pane.preview(cx).step_image(by, cx))
        {
            cx.notify();
        }
    }

    /// The lightbox over the window, while one is open or flies back into
    /// its thumbnail.
    pub(super) fn lightbox_element(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let Some((index, lightbox)) = self.lightbox(cx) else {
            return self.leaving_lightbox(window, cx);
        };
        let count = lightbox.gallery.len();
        let picture = lightbox.picture(window.viewport_size());
        let stepper = |key: &'static str, glyph: &'static str, label: &'static str, by: isize, live: bool| {
            use ferrite_ui::components::{icon_button_as, IconSize, IconState};
            let state = if live {
                IconState::Plain
            } else {
                IconState::Disabled(None)
            };
            let door = icon_button_as(key, glyph, IconSize::Standard, label, state, cx)
                .absolute()
                .top(picture.center().y - px(IconSize::Standard.side() / 2.))
                .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                    view.step_lightbox(index, by, cx);
                }));
            let gap = px(theme::S5 + IconSize::Standard.side());
            if by < 0 {
                door.left(picture.left() - gap)
            } else {
                door.left(picture.right() + px(theme::S5))
            }
        };
        let menu_on = cx.entity().downgrade();
        let stage = picture_face(lightbox.viewer.clone())
            .debug_selector(|| "lightbox-stage".into())
            // A press on the picture is the viewer's (zoom, pan) and a
            // right click its menu: only a press outside it closes.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .context_press(move |at, _, cx| {
                let _ = menu_on.update(cx, |view, cx| {
                    view.open_context_menu(MenuTarget::Lightbox, at, cx)
                });
            });
        let stage = ferrite_ui::motion::fly_in("lightbox-fly", stage, lightbox.from, picture);
        let caption = div()
            .debug_selector(|| "lightbox-caption".into())
            .absolute()
            .left_0()
            .right_0()
            .top(picture.bottom() + px(theme::S5))
            .flex()
            .justify_center()
            .text_size(px(theme::T_SM))
            .text_color(rgb(theme::TEXT_2))
            .child(caption_text(lightbox.path(), lightbox.at, count));
        // The prototype's `.lb-cap`: in over the dim's 200ms, after 100.
        let caption = ferrite_ui::motion::fade_in(
            "lightbox-caption",
            caption,
            ferrite_ui::motion::DIALOG.after(100),
            1.,
        );
        let lightbox_root = div()
            .id("lightbox")
            .debug_selector(|| "lightbox".into())
            .key_context(ferrite_ui::keymap::LIGHTBOX)
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |view, _: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    view.close_lightbox(index, cx);
                }),
            )
            .on_action(cx.listener(move |view, _: &Close, _, cx| {
                view.close_lightbox(index, cx);
            }))
            .on_action(
                cx.listener(move |view, _: &ferrite_pane::image_viewer::Next, _, cx| {
                    view.step_lightbox(index, 1, cx)
                }),
            )
            .on_action(cx.listener(
                move |view, _: &ferrite_pane::image_viewer::Previous, _, cx| {
                    view.step_lightbox(index, -1, cx)
                },
            ))
            .child(stage)
            .child(caption)
            .when(count > 1, |root| {
                root.child(stepper(
                    "lightbox-previous",
                    icons::BACK,
                    "Previous image",
                    -1,
                    lightbox.at > 0,
                ))
                .child(stepper(
                    "lightbox-next",
                    icons::FORWARD,
                    "Next image",
                    1,
                    lightbox.at + 1 < count,
                ))
            });
        Some(
            deferred(ferrite_ui::motion::dim_in(
                "lightbox-dim",
                lightbox_root,
                theme::VEIL_LIGHTBOX,
            ))
            .with_priority(LIGHTBOX_PRIORITY)
            .into_any_element(),
        )
    }

    /// The lightbox menu's rows (`MenuTarget::Lightbox`): save a copy, open
    /// in its app, then the zoom levels, the one it stands at checked.
    pub(super) fn lightbox_rows(&self, cx: &gpui::App) -> Vec<Option<(menu::Item, MenuVerb)>> {
        let Some((_, lightbox)) = self.lightbox(cx) else {
            return Vec::new();
        };
        let now = lightbox.viewer.read(cx).zoom_target();
        let level = |label: SharedString, to: Option<u16>| {
            let checked = match (now, to) {
                (None, None) => true,
                (Some(now), Some(to)) => (now * 100. - f32::from(to)).abs() < 0.1,
                _ => false,
            };
            Some((menu::Item::new(label).checked(checked), MenuVerb::Zoom(to)))
        };
        [
            Some((menu::Item::new("Save a copy\u{2026}"), MenuVerb::SaveCopy)),
            Some((menu::Item::new("Open in its app"), MenuVerb::OpenOriginal)),
            None,
            level("Zoom to fit".into(), None),
        ]
        .into_iter()
        .chain(ZOOM_LEVELS.map(|percent| level(format!("{percent}%").into(), Some(percent))))
        .collect()
    }

    /// A lightbox menu row's verb, on the focused Pane's lightbox.
    pub(super) fn run_lightbox_verb(
        &mut self,
        verb: MenuVerb,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((_, lightbox)) = self.lightbox(cx) else {
            return;
        };
        let path = lightbox.path().to_path_buf();
        match verb {
            MenuVerb::SaveCopy => save_copy(path, window, cx),
            MenuVerb::OpenOriginal => ferrite_pane::preview::open_original(&path, window, cx),
            MenuVerb::Zoom(percent) => lightbox.viewer.update(cx, |viewer, cx| {
                viewer.zoom_to(percent.map(|percent| f32::from(percent) / 100.), cx)
            }),
            _ => {}
        }
    }
}

impl CockpitView {
    /// The focused Pane's lightbox closed a moment ago, flying back into
    /// its thumbnail as the dim lifts: no caption, and no press lands on it.
    /// Reduced motion closes it at once.
    fn leaving_lightbox(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if ferrite_ui::motion::reduced_motion(cx) {
            return None;
        }
        let pane = self.panes.get(self.focused(cx))?;
        let now = cx.background_executor().now();
        let (gone, left) = pane.read(cx).preview.leaving_lightbox(now)?;
        let stage = picture_face(gone.viewer.clone()).debug_selector(|| "lightbox-leaving".into());
        let to = gone.picture(window.viewport_size());
        let root = div()
            .absolute()
            .inset_0()
            .child(ferrite_ui::motion::fly_back(left, stage, gone.from, to));
        Some(
            deferred(ferrite_ui::motion::dim_out(left, root, theme::VEIL_LIGHTBOX))
                .with_priority(LIGHTBOX_PRIORITY)
                .into_any_element(),
        )
    }
}

/// The zoom levels the lightbox menu offers past `Zoom to fit`, in percent.
const ZOOM_LEVELS: [u16; 5] = [25, 50, 100, 150, 200];

/// The picture's face, the prototype's `.lb-img`: the viewer on the
/// ground at `R_CARD`, lifted (`components::lift`) with a `LINE_2` ring of
/// its own over the lift's, as the prototype lists one before `--lift`:
/// two hairlines deep.
fn picture_face(viewer: Entity<ferrite_pane::image_viewer::ImageViewer>) -> Div {
    let mut shadow = ferrite_ui::components::lift();
    shadow.push(gpui::BoxShadow {
        inset: false,
        color: theme::LINE_2.into(),
        offset: gpui::Point::default(),
        blur_radius: px(0.),
        spread_radius: px(theme::HAIRLINE_W),
    });
    div()
        .flex()
        .overflow_hidden()
        .rounded(px(theme::R_CARD))
        .bg(rgb(theme::GROUND))
        .shadow(shadow)
        .child(viewer)
}

/// The caption under the picture: its name, and among more than one image
/// where it is, `panel-after.png · 2 of 5`.
fn caption_text(path: &std::path::Path, at: usize, count: usize) -> SharedString {
    let name = path.file_name().map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    if count > 1 {
        format!("{name} \u{b7} {} of {count}", at + 1).into()
    } else {
        name.into()
    }
}

/// Save a copy of `path` where the operator chooses (the system's save
/// panel, in Downloads, under its own name). A copy that fails says so.
fn save_copy(path: std::path::PathBuf, window: &mut Window, cx: &mut gpui::App) {
    let name = path
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    use gpui::component::{notification::Notification, WindowExt};
    let directory =
        dirs_downloads().unwrap_or_else(|| path.parent().unwrap_or(path.as_path()).to_path_buf());
    let chosen = cx.prompt_for_new_path(&directory, Some(&name));
    let handle = window.window_handle();
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(to))) = chosen.await else {
            return;
        };
        if let Err(error) = std::fs::copy(&path, &to) {
            let _ = handle.update(cx, |_, window, cx| {
                window.push_notification(
                    Notification::error(format!("Could not save {}: {error}", to.display())),
                    cx,
                );
            });
        }
    })
    .detach();
}

/// The operator's Downloads folder, where a save panel starts.
fn dirs_downloads() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .map(|home| home.join("Downloads"))
        .filter(|downloads| downloads.is_dir())
}

#[cfg(test)]
mod tests {
    use super::caption_text;
    use std::path::Path;

    #[test]
    fn the_caption_says_its_name_and_where_it_is_among_them() {
        assert_eq!(caption_text(Path::new("/a/one.png"), 0, 1), "one.png");
        assert_eq!(caption_text(Path::new("/a/one.png"), 2, 3), "one.png \u{b7} 3 of 3");
    }
}
