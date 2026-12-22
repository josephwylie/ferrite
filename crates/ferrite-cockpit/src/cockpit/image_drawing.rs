//! The drawing sheet: a draft's image under the drawing tools (ADR 0041,
//! 0042), opened by the pencil on its chip. `Done` puts the marks into a
//! copy of the image, which the draft sends in its place; the image it was
//! stays beside it (`MarkedImage`), so the sheet opens on the marks again
//! and undo takes each off.

use super::*;
use ferrite_core::draft_content::MarkedImage;
use ferrite_pane::drawing_board::{self, flatten, Board, Cancel, Redo, Undo};
use ferrite_ui::sheet::Drawn;
use ferrite_ui::{components, theme};
use gpui::{App, Task};
use std::path::{Path, PathBuf};

pub(crate) struct ImageDrawingView {
    composer: Entity<Composer>,
    /// The draft's file drawn on.
    path: PathBuf,
    /// What the draft goes back to, and what is drawn on.
    was: Was,
    /// The image under the tools, or why it cannot be shown.
    board: Result<Entity<Board>, SharedString>,
    /// The marks as the sheet opened.
    before: Vec<ferrite_core::browser_annotations::Drawing>,
    focus: FocusHandle,
    saving: Option<Task<()>>,
    failed: Option<SharedString>,
}

/// The draft's image without its marks.
#[derive(Clone)]
struct Was {
    original: PathBuf,
    local: bool,
    under: PathBuf,
}

/// The sheet is done with: the marks are on the draft, or were given up.
pub(crate) struct Closed;

impl EventEmitter<Closed> for ImageDrawingView {}

impl ImageDrawingView {
    pub(super) fn new(
        composer: Entity<Composer>,
        path: PathBuf,
        preview: &ferrite_pane::preview::Preview,
        cx: &mut Context<Self>,
    ) -> Self {
        let held = composer.read(cx);
        let (was, before) = match held.marks_on(&path) {
            Some(marked) => (
                Was {
                    original: marked.original.clone(),
                    local: marked.local,
                    under: marked.under.clone(),
                },
                marked.drawings.clone(),
            ),
            None => {
                let local = held.file_is_local(&path);
                let here = if local { None } else { preview.attachment_local(&path) };
                let was = Was {
                    under: here.unwrap_or_else(|| path.clone()),
                    original: path.clone(),
                    local,
                };
                (was, Vec::new())
            }
        };
        let focus = cx.focus_handle();
        let board = match flatten::picture(&was.under) {
            Ok(picture) => {
                let board = cx.new(|_| Board::new(picture, before.clone(), theme::DANGER, focus.clone()));
                cx.observe(&board, |_, _, cx| cx.notify()).detach();
                Ok(board)
            }
            Err(error) => Err(format!("The image cannot be read: {error}").into()),
        };
        Self {
            composer,
            path,
            was,
            board,
            before,
            focus,
            saving: None,
            failed: None,
        }
    }

    pub(super) fn focus(&self) -> FocusHandle {
        self.focus.clone()
    }

    pub(super) fn holds_focus(&self, window: &Window, cx: &App) -> bool {
        // A label's field is asked for the keyboard before it is drawn.
        let typing = self.board.as_ref().is_ok_and(|board| board.read(cx).typing(window, cx));
        typing || self.focus.contains_focused(window, cx)
    }

    /// Whether the draft no longer holds the image.
    pub(super) fn orphaned(&self, cx: &App) -> bool {
        !self.composer.read(cx).holds_file(&self.path)
    }

    /// Whether closing now would lose marks.
    pub(super) fn unsaved(&self, cx: &App) -> bool {
        self.board.as_ref().is_ok_and(|board| {
            let board = board.read(cx);
            board.drawings() != self.before || board.half_typed(cx)
        })
    }

    fn history(&self, turn: fn(&mut Board, &mut Context<Board>), cx: &mut Context<Self>) {
        if let Ok(board) = &self.board {
            board.update(cx, turn);
        }
    }

    fn done(&mut self, cx: &mut Context<Self>) {
        let Some(board) = self.board.as_ref().ok().filter(|_| self.saving.is_none()) else {
            return;
        };
        let drawings = board.update(cx, |board, cx| board.finished(cx));
        if drawings == self.before {
            cx.emit(Closed);
            return;
        }
        if drawings.is_empty() {
            self.composer
                .update(cx, |composer, cx| composer.mark_image(&self.path, None, cx));
            cx.emit(Closed);
            return;
        }
        self.failed = None;
        let store = self.composer.read(cx).file_store().to_path_buf();
        let was = self.was.clone();
        let text = cx.text_system().clone();
        let drawn = cx.background_spawn(async move { mark(was, drawings, &store, &text) });
        self.saving = Some(cx.spawn(async move |sheet, cx| {
            let marked = drawn.await;
            let _ = sheet.update(cx, |sheet, cx| {
                sheet.saving = None;
                match marked {
                    Ok(marked) => {
                        sheet.composer.update(cx, |composer, cx| {
                            composer.mark_image(&sheet.path, Some(marked), cx)
                        });
                        cx.emit(Closed);
                    }
                    Err(error) => sheet.failed = Some(format!("Could not save: {error}").into()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn card(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Drawn> {
        let controls = self.board.as_ref().ok().map(|board| {
            board.update(cx, |board, cx| [board.tools(cx), board.inks(cx), board.history(cx)])
        });
        let saving = self.saving.is_some();
        let cancel = components::text_button(
            "image-drawing-cancel",
            components::ButtonKind::Plain,
            "Cancel",
            false,
            cx,
        )
        .debug_selector(|| "image-drawing-cancel".into())
        .on_click(cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(Closed)));
        let done = components::text_button(
            "image-drawing-done",
            components::ButtonKind::Primary,
            if saving { "Saving" } else { "Done" },
            saving || self.board.is_err(),
            cx,
        )
        .debug_selector(|| "image-drawing-done".into())
        .on_click(cx.listener(|sheet, _: &ClickEvent, _, cx| sheet.done(cx)));
        let bar = div()
            .flex()
            .flex_wrap()
            .flex_shrink_0()
            .items_center()
            .gap(px(theme::S5))
            .p(px(theme::S4))
            .border_b_1()
            .border_color(theme::LINE)
            .children(controls.into_iter().flatten())
            .child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_end()
                    .gap(px(theme::S4))
                    .children(self.failed.clone().map(|failed| {
                        div()
                            .debug_selector(|| "image-drawing-failed".into())
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::T_SM))
                            .text_color(rgb(theme::DANGER))
                            .child(failed)
                    }))
                    .child(cancel)
                    .child(done),
            );
        let room = window.viewport_size();
        let card = ferrite_ui::sheet::sheet(f32::from(room.width), f32::from(room.height))
            .id("image-drawing")
            .debug_selector(|| "image-drawing".into())
            .track_focus(&self.focus)
            .key_context(drawing_board::KEY_CONTEXT)
            .on_action(cx.listener(|_, _: &Cancel, _, cx| cx.emit(Closed)))
            .on_action(cx.listener(|sheet, _: &Submit, _, cx| sheet.done(cx)))
            .on_action(cx.listener(|sheet, _: &Undo, _, cx| sheet.history(Board::undo, cx)))
            .on_action(cx.listener(|sheet, _: &Redo, _, cx| sheet.history(Board::redo, cx)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(bar)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .p(px(theme::S5))
                    .child(match &self.board {
                        Ok(board) => board.clone().into_any_element(),
                        Err(why) => div()
                            .text_color(rgb(theme::TEXT_2))
                            .child(why.clone())
                            .into_any_element(),
                    }),
            );
        Some(Drawn { card, above: None })
    }
}

/// `was` with `drawings` in its pixels, kept in `store` under its name.
fn mark(
    was: Was,
    drawings: Vec<ferrite_core::browser_annotations::Drawing>,
    store: &Path,
    text: &std::sync::Arc<gpui::TextSystem>,
) -> std::io::Result<MarkedImage> {
    let width = |line: &str, size| drawing_board::label::width(line, size, text);
    let (bytes, extension) = flatten::flatten(&was.under, &drawings, width)?;
    let name = ferrite_core::attachment_transfer::file_name_any(&was.original).unwrap_or("image");
    let name = Path::new(name).with_extension(extension);
    let file = ferrite_core::attachment::retain_bytes(&bytes, name.as_os_str(), store)?;
    Ok(MarkedImage {
        file,
        original: was.original,
        local: was.local,
        under: was.under,
        drawings,
    })
}

/// The keys of a drawing board, here and in the browser's annotation editor.
pub(super) fn bind_keys(cx: &mut App) {
    let marks = Some("DrawingBoard && !Composer");
    cx.bind_keys([
        gpui::KeyBinding::new("escape", Cancel, Some(drawing_board::KEY_CONTEXT)),
        gpui::KeyBinding::new("secondary-z", Undo, marks),
        gpui::KeyBinding::new("secondary-shift-z", Redo, marks),
    ]);
}
