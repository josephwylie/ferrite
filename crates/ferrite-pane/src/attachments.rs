//! The files a draft carries, over the Composer (SPEC §5.5): every file the
//! prototype's `.chip.file` — `CTL_SM` high at `R_CTL`, Geist `T_SM`, its
//! mark (an image's own picture, `.chip.img`) and the name in `TEXT`; a
//! sent prompt's files are the same chips in its `.tray` (`sent`), and an
//! image the agent read is a card (`thumbnail`). This module owns presentation and
//! opening (in the Pane's preview, the Panel's Preview tab: `Preview::open`); callers
//! only supply paths and, for a draft, a removal callback. The prompt codec owns persistence. A draft's review comments
//! (ADR 0021) ride the same shelf as one more chip. A draft's replies (a
//! selection's Reply, `crate::quote`) are chips of their own in
//! `composer::citations`; a sent prompt draws its quotes as Quote rows over
//! its bubble (`quote_row`).

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Instant,
};

use gpui::{prelude::*, px, App, ElementId, IntoElement, SharedString, Window};

use crate::preview::Preview;
use ferrite_core::attachment::{Failure, Readiness};
use ferrite_core::browser_annotations::Annotation;
use ferrite_core::replies::Reply;
use ferrite_ui::components::Tip as _;

type Remove = Rc<dyn Fn(&PathBuf, &mut Window, &mut App)>;
type Retry = Rc<dyn Fn(&PathBuf, &mut Window, &mut App)>;
type Draw = Rc<dyn Fn(&PathBuf, &mut Window, &mut App)>;
type DropReview = Rc<dyn Fn(&mut Window, &mut App)>;
type RemoveAnnotation = Rc<dyn Fn(&str, &mut Window, &mut App)>;

#[derive(IntoElement)]
pub struct Attachments {
    id: ElementId,
    files: Vec<PathBuf>,
    preview: Preview,
    on_remove: Option<Remove>,
    review: usize,
    on_drop_review: Option<DropReview>,
    island: bool,
    sent: bool,
    annotations: Vec<Annotation>,
    on_remove_annotation: Option<RemoveAnnotation>,
    added: HashSet<PathBuf>,
    closing: HashMap<PathBuf, Instant>,
    readiness: HashMap<PathBuf, Readiness>,
    on_retry: Option<Retry>,
    on_draw: Option<Draw>,
    local: HashSet<PathBuf>,
    uploaded: HashMap<PathBuf, PathBuf>,
}

impl Attachments {
    pub fn new(id: impl Into<ElementId>, files: Vec<PathBuf>, preview: &Preview) -> Self {
        Self {
            id: id.into(),
            files,
            preview: preview.clone(),
            on_remove: None,
            review: 0,
            on_drop_review: None,
            island: false,
            sent: false,
            annotations: Vec::new(),
            on_remove_annotation: None,
            added: HashSet::new(),
            closing: HashMap::new(),
            readiness: HashMap::new(),
            on_retry: None,
            on_draw: None,
            local: HashSet::new(),
            uploaded: HashMap::new(),
        }
    }

    /// What a send would make of each file: a failed one shows why in its
    /// own place, and a retry looks at it again.
    pub fn readiness(mut self, readiness: HashMap<PathBuf, Readiness>) -> Self {
        self.readiness = readiness;
        self
    }

    pub fn sources(mut self, local: HashSet<PathBuf>, uploaded: HashMap<PathBuf, PathBuf>) -> Self {
        self.local = local;
        self.uploaded = uploaded;
        self
    }

    pub fn on_retry(
        mut self,
        callback: impl Fn(&PathBuf, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_retry = Some(Rc::new(callback));
        self
    }

    /// Draw on one of the draft's images.
    pub fn on_draw(mut self, callback: impl Fn(&PathBuf, &mut Window, &mut App) + 'static) -> Self {
        self.on_draw = Some(Rc::new(callback));
        self
    }

    /// The files just added to a draft: they grow in (`motion::chip_in`).
    pub fn added(mut self, added: HashSet<PathBuf>) -> Self {
        self.added = added;
        self
    }

    /// The files taken off the draft a moment ago and still among `files`,
    /// each with when it went: they close their places with no controls
    /// (`motion::slip_out`).
    pub fn closing(mut self, closing: HashMap<PathBuf, Instant>) -> Self {
        self.closing = closing;
        self
    }

    pub fn annotations(mut self, annotations: Vec<Annotation>) -> Self {
        self.annotations = annotations;
        self
    }

    pub fn on_remove_annotation(
        mut self,
        callback: impl Fn(&str, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_remove_annotation = Some(Rc::new(callback));
        self
    }

    /// Pending attachments as chips on the shelf above the prompt.
    pub fn in_island(mut self) -> Self {
        self.island = true;
        self
    }

    /// A sent prompt's files, the prototype's `.tray` of `.chip.file.sent`:
    /// right-aligned over its bubble, `S3` apart.
    pub fn sent(mut self) -> Self {
        self.sent = true;
        self
    }

    pub fn on_remove(
        mut self,
        callback: impl Fn(&PathBuf, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_remove = Some(Rc::new(callback));
        self
    }

    /// `comments` review comments wait with the files: one chip for all.
    pub fn review(mut self, comments: usize) -> Self {
        self.review = comments;
        self
    }

    /// The review chip's ×: every gathered comment goes.
    pub fn on_drop_review(mut self, callback: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_drop_review = Some(Rc::new(callback));
        self
    }
}

/// A file `added` to a draft's tray while it was drawn grows in
/// (`motion::chip_in`), keyed on its path.
fn grown(added: &HashSet<PathBuf>, path: &Path, element: impl IntoElement) -> gpui::AnyElement {
    if !added.contains(path) {
        return element.into_any_element();
    }
    let id = SharedString::from(format!("chip-in-{}", path.display()));
    ferrite_ui::motion::chip_in(id, gpui::div().child(element)).into_any_element()
}

/// A file taken off the draft at `left`, closing its place.
/// `gap` is the row's, which the closing chip gives back as it goes. Its
/// id is the file and the moment it went, not its place, which moves as
/// the ghosts before it expire.
fn slipping(path: &Path, left: Instant, gap: f32, ghost: impl IntoElement) -> gpui::AnyElement {
    let id = SharedString::from(format!("attachment-out-{}-{left:?}", path.display()));
    ferrite_ui::motion::slip_out(id, left, ferrite_ui::motion::CHIP_OUT, gap, ghost)
        .into_any_element()
}

/// The draft's files, the prototype's `.cites.tray`: every file the same
/// chip (`file_chip`), in the draft's order, wrapping `S2` apart (a sent
/// prompt's `S3` apart at its right, `sent`), then the
/// review comments' chip; a Browser annotation's card stands over them.
/// The buttons sit in the `PromptAttachment` key context, so their Enter
/// never sends.
fn chips(attachments: Attachments) -> gpui::AnyElement {
    use ferrite_ui::theme;
    use gpui::div;
    let Attachments {
        id,
        files,
        preview,
        on_remove,
        review,
        on_drop_review,
        island,
        sent,
        annotations,
        on_remove_annotation,
        added,
        closing,
        readiness,
        on_retry,
        on_draw,
        local,
        uploaded,
    } = attachments;
    let images = || {
        files
            .iter()
            .filter(|path| crate::image_viewer::is_image(path))
    };
    let gallery: Arc<[PathBuf]> = images()
        .map(|path| uploaded.get(path).unwrap_or(path).clone())
        .collect();
    let local_gallery: Arc<[PathBuf]> = images()
        .filter(|path| {
            !preview.remote_files() || (local.contains(*path) && !uploaded.contains_key(*path))
        })
        .cloned()
        .collect();
    let cards: Vec<_> = annotations
        .into_iter()
        .enumerate()
        .map(|(index, annotation)| {
            annotation_card(index, annotation, &preview, on_remove_annotation.clone())
        })
        .collect();
    let row: Vec<_> = files
        .iter()
        .enumerate()
        .map(|(index, path)| {
            let left = closing.get(path).copied();
            let open_local = local.contains(path) && !uploaded.contains_key(path);
            let file = TrayFile {
                index,
                sent,
                path,
                gallery: crate::image_viewer::is_image(path).then_some(if open_local {
                    &local_gallery
                } else {
                    &gallery
                }),
                readiness: readiness.get(path),
                local: local.contains(path),
                uploaded: uploaded.get(path),
                live: left.is_none(),
            };
            let chip = file_chip(file, &preview, on_remove.clone(), on_retry.clone(), on_draw.clone());
            match left {
                Some(left) => slipping(path, left, theme::S2, chip),
                None => grown(&added, path, chip),
            }
        })
        .collect();
    let review = (review > 0).then(|| review_chip(review, on_drop_review));
    let has_row = !row.is_empty() || review.is_some();
    div()
        .id(id)
        .when(island, |shelf| {
            shelf.debug_selector(|| "attachment-island-content".into())
        })
        .flex()
        .flex_col()
        .when(sent, |shelf| shelf.items_end())
        .gap(px(theme::S2))
        .min_w_0()
        .max_w_full()
        .when(!cards.is_empty(), |shelf| {
            shelf.child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(theme::S4))
                    .min_w_0()
                    .max_w_full()
                    .children(cards),
            )
        })
        .when(has_row, |shelf| {
            shelf.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .when(sent, |row| row.justify_end())
                    .gap(px(if sent { theme::S3 } else { theme::S2 }))
                    .min_w_0()
                    .max_w_full()
                    .children(row)
                    .children(review),
            )
        })
        .into_any_element()
}

/// One file of the tray, as `file_chip` draws it.
struct TrayFile<'a> {
    index: usize,
    /// In a sent prompt's tray (`sent-image-0`), not a draft's
    /// (`tray-image-0`).
    sent: bool,
    path: &'a Path,
    /// The images a click steps among, for an image; None for any other
    /// file.
    gallery: Option<&'a Arc<[PathBuf]>>,
    readiness: Option<&'a Readiness>,
    local: bool,
    uploaded: Option<&'a PathBuf>,
    /// False while it closes its place: no controls.
    live: bool,
}

/// A file in the tray, the prototype's `.chip.file` (`components::chip`):
/// its mark — an image's own picture (`.chip.img`'s `.mini`,
/// `image_mini`), any other file's `FILE` — then the name in `TEXT` cut at
/// `ATTACH_CHIP_MAX_W` (a file name is machine text), its state, a retry
/// where a look again may help, and on a draft its remove. A click opens an
/// image in the lightbox among the tray's images, flying out of the chip
/// (a failed one is looked at again instead), any other file in the Pane's
/// preview.
fn file_chip(
    file: TrayFile,
    preview: &Preview,
    on_remove: Option<Remove>,
    on_retry: Option<Retry>,
    on_draw: Option<Draw>,
) -> gpui::Stateful<gpui::Div> {
    use ferrite_ui::theme;
    use gpui::{div, rgb};
    let TrayFile {
        index,
        sent,
        path,
        gallery,
        readiness,
        local,
        uploaded,
        live,
    } = file;
    let kind = match (sent, gallery.is_some()) {
        (false, true) => "tray-image",
        (false, false) => "tray-file",
        (true, true) => "sent-image",
        (true, false) => "sent-file",
    };
    let name = ferrite_core::attachment_transfer::file_name_any(path)
        .map(str::to_string)
        .unwrap_or_else(|| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string()
        });
    let open = uploaded.cloned().unwrap_or_else(|| path.to_path_buf());
    let open_local = local && uploaded.is_none();
    let retry = retry_of(readiness, on_retry);
    let repair = gallery.is_some()
        && matches!(
            readiness,
            Some(Readiness::Failed(Failure::Missing | Failure::Gone | Failure::Unreadable(_)))
        );
    let draw = on_draw.filter(|_| {
        live && !repair
            && gallery.is_some()
            && crate::drawing_board::flatten::drawable(path)
            && (local || !preview.remote_files() || preview.attachment_local(path).is_some())
    });
    let mark = match gallery {
        Some(_) => image_mini(path, preview, local).into_any_element(),
        None => {
            let glyph = if path.is_dir() {
                ferrite_ui::icons::FOLDER
            } else {
                ferrite_ui::icons::FILE
            };
            ferrite_ui::icons::icon(glyph, theme::ICON_SM, theme::TEXT_2).into_any_element()
        }
    };
    let upload_fraction = match readiness {
        Some(Readiness::Pending) => Some(0.0_f32),
        Some(Readiness::Uploading { sent, total }) => Some(if *total > 0 {
            (*sent as f32 / *total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        }),
        _ => None,
    };
    let host = preview.clone();
    let gallery = gallery.cloned();
    let repaired = path.to_path_buf();
    let repair = repair.then(|| retry.clone()).flatten();
    // Where the chip stands, for the lightbox to fly out of.
    let rect = Rc::new(std::cell::Cell::new(None));
    let measured = rect.clone();
    let chip = ferrite_ui::components::chip()
        .id(("attachment", index))
        .debug_selector(move || format!("{kind}-{index}"))
        .relative()
        .overflow_hidden()
        .when(gallery.is_some(), |chip| {
            chip.pl(px((theme::CTL_SM - theme::ATTACH_MINI) / 2.))
        })
        .when_some(
            readiness.and_then(Readiness::explanation).filter(|_| live),
            |chip, why| chip.tooltip(ferrite_ui::menu::tooltip(why)),
        )
        .max_w(px(theme::ATTACH_CHIP_MAX_W))
        .when(on_remove.is_none(), |chip| chip.pr(px(theme::S4)))
        .when(live, |chip| chip.cursor_pointer())
        .child(mark)
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(rgb(theme::TEXT))
                .child(SharedString::from(name.clone())),
        )
        .children(readiness.and_then(|state| status_label(("attachment-status", index), state)))
        .when_some(retry, |chip, retry| {
            let retried = path.to_path_buf();
            let button = retry_button(("retry-attachment", index))
                .debug_selector(move || format!("{kind}-{index}-retry"))
                .tab_stop(live)
                .accessibility_label(format!("Retry {name}"));
            chip.child(if live {
                button.on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    retry(&retried, window, cx);
                })
            } else {
                button
            })
        })
        .when_some(draw, |chip, draw| {
            let drawn = path.to_path_buf();
            chip.child(
                ferrite_ui::components::chip_button(("draw-on-attachment", index), ferrite_ui::icons::PENCIL)
                    .key_context("PromptAttachment")
                    .debug_selector(move || format!("{kind}-{index}-draw"))
                    .accessibility_label(format!("Draw on {name}"))
                    .tip("Draw on image")
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        draw(&drawn, window, cx);
                    }),
            )
        })
        .when_some(on_remove, |chip, remove| {
            let removed = path.to_path_buf();
            let button = remove_button(("remove-attachment", index))
                .tab_stop(live)
                .accessibility_label(format!("Remove {name}"));
            chip.child(if live {
                button
                    .debug_selector(move || format!("{kind}-{index}-remove"))
                    .tooltip_builder(ferrite_ui::menu::tooltip(format!(
                        "Remove {}",
                        removed.display()
                    )))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        remove(&removed, window, cx);
                    })
            } else {
                button
            })
        })
        .when_some(upload_fraction, |chip, fraction| {
            chip.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(theme::ICON_STROKE))
                    .bg(theme::GLASS)
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative(fraction))
                            .bg(theme::PRIMARY_RING),
                    ),
            )
        })
        .when(live, |chip| {
            chip.on_click(move |_, window, cx| {
                cx.stop_propagation();
                let gallery = gallery.as_deref().unwrap_or(&[]);
                if let Some(repair) = &repair {
                    repair(&repaired, window, cx);
                } else if open_local {
                    host.open_local(open.clone(), None, gallery, rect.get(), window, cx);
                } else {
                    host.open(open.clone(), None, gallery, rect.get(), window, cx);
                }
            })
        });
    ferrite_ui::components::on_bounds(chip, move |bounds, _, _| measured.set(Some(bounds)))
}

/// An image's own picture in its chip, the prototype's `.mini`: covering an
/// `ATTACH_MINI` square at `R_CAP`, `CHIP_PREVIEW` until there is one to
/// draw (a remote file not yet fetched, a file that cannot be read).
fn image_mini(path: &Path, preview: &Preview, local: bool) -> gpui::Div {
    use ferrite_ui::theme;
    let source = if local || !preview.remote_files() {
        Some(path.to_path_buf())
    } else {
        preview.attachment_local(path)
    };
    gpui::div()
        .flex_shrink_0()
        .size(px(theme::ATTACH_MINI))
        .rounded(px(theme::R_CAP))
        .border_1()
        .border_color(theme::CHIP_PREVIEW)
        .overflow_hidden()
        .bg(theme::CHIP_PREVIEW)
        .children(
            source
                .filter(|source| crate::pane::prompt::image_facts(source).is_some())
                .map(|source| {
                    gpui::img(source)
                        .size_full()
                        .object_fit(gpui::ObjectFit::Cover)
                }),
        )
}

/// A Browser annotation stays distinct from an ordinary file or source Review.
/// Its captured URL and comment remain visible even when its page has gone.
fn annotation_card(
    index: usize,
    annotation: Annotation,
    preview: &Preview,
    remove: Option<RemoveAnnotation>,
) -> gpui::AnyElement {
    use ferrite_ui::{pointer::Pointer as _, theme};
    let image = annotation.original().filter(|path| path.is_file()).map(Path::to_path_buf)
        .or_else(|| annotation.cached_image());
    let host = preview.clone();
    let id = annotation.id().to_owned();
    let comment = annotation.comment().to_owned();
    let url = annotation.capture().url.clone();
    gpui::div()
        .id(SharedString::from(format!("browser-annotation-{id}")))
        .debug_selector(|| "browser-annotation-attachment".into())
        .flex()
        .items_center()
        .gap(px(theme::S4))
        .min_w_0()
        .max_w(px(theme::ATTACH_CHIP_MAX_W))
        .p(px(theme::S4))
        .rounded(px(theme::R_CARD))
        .bg(theme::SEL)
        .child(
            ferrite_ui::components::button(("review-browser-annotation", index))
                .debug_selector(move || format!("review-browser-annotation-{index}"))
                .tab_stop(true)
                .key_context("PromptAttachment")
                .accessibility_label("Review browser annotation")
                .p_0()
                .flex()
                .items_center()
                .gap(px(theme::S4))
                .min_w_0()
                .cursor_pointer()
                .hover_carried(format!("browser-annotation-{id}"))
                .when_some(image, |card, image| {
                    card.child(thumbnail(
                        ("browser-annotation-image", index),
                        &image,
                        (64.0, 48.0),
                    ))
                })
                .child(
                    gpui::div()
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .font_family(theme::FONT_UI)
                        .text_size(px(theme::T_SM))
                        .text_color(gpui::rgb(theme::TEXT_2))
                        .child("Browser annotation")
                        .child(
                            gpui::div()
                                .truncate()
                                .text_color(gpui::rgb(theme::TEXT))
                                .child(comment),
                        )
                        .child(gpui::div().truncate().child(url)),
                )
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    host.review_annotation(annotation.clone(), window);
                }),
        )
        .when_some(remove, |card, remove| {
            card.child(
                remove_button(("remove-browser-annotation", index))
                    .debug_selector(move || format!("remove-browser-annotation-{index}"))
                    .accessibility_label("Remove browser annotation")
                    .tooltip_builder(ferrite_ui::menu::tooltip("Remove browser annotation"))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        remove(&id, window, cx);
                    }),
            )
        })
        .into_any_element()
}

pub(crate) fn remote_thumbnail(
    id: impl Into<ElementId>,
    path: &Path,
    preview: &Preview,
    (width, height): (f32, f32),
) -> gpui::Stateful<gpui::Div> {
    if let Some(local) = preview.attachment_local(path) {
        return thumbnail(id, &local, (width, height));
    }
    use ferrite_ui::theme;
    let label = if preview.attachment_failed(path) {
        "Preview unavailable"
    } else if Preview::fetches(path) {
        "Loading preview"
    } else {
        "Remote image"
    };
    gpui::div()
        .id(id)
        .debug_selector(|| "attachment-preview-pending".into())
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .w(px(width))
        .h(px(height))
        .rounded(px(theme::R_CARD))
        .border_1()
        .border_color(theme::LINE)
        .bg(theme::SEL)
        .text_size(px(theme::T_MD))
        .text_color(gpui::rgb(theme::TEXT_2))
        .child(label)
}

/// An image as a card, in the tray and over a sent prompt (Claude's): the
/// picture covering `width` × `height` at `R_CARD` in a 1px `LINE` ring,
/// its caption (`name · W×H · 41 KB`, `pane::image_caption`) its tooltip.
/// The caller wires what a click does.
pub(crate) fn thumbnail(
    id: impl Into<ElementId>,
    path: &Path,
    (width, height): (f32, f32),
) -> gpui::Stateful<gpui::Div> {
    use ferrite_ui::theme;
    let name = ferrite_core::attachment_transfer::file_name_any(path)
        .map(str::to_string)
        .unwrap_or_else(|| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string()
        });
    let facts = crate::pane::prompt::image_facts(path);
    let caption = crate::pane::prompt::image_caption(&name, facts);
    // A file that cannot be read is Codex's failed tile: a red hairline and
    // a word, not a blank card. A readable one is drawn, whether or not its
    // header says how big it is.
    if facts.is_none() {
        return failed_tile(id, (width, height), "Missing", false);
    }
    gpui::div()
        .id(id)
        .flex_shrink_0()
        .rounded(px(theme::R_CARD))
        .border_1()
        .border_color(theme::LINE)
        .overflow_hidden()
        .tooltip(ferrite_ui::menu::tooltip(caption))
        .child(
            gpui::img(path.to_path_buf())
                .w(px(width))
                .h(px(height))
                .rounded(px(theme::R_CARD - theme::HAIRLINE_W))
                .object_fit(gpui::ObjectFit::Cover),
        )
}

/// An image's place when it cannot be shown: the same size, so the tray does
/// not move, saying why, and `Retry` under it when a look again may help.
fn failed_tile(
    id: impl Into<ElementId>,
    (width, height): (f32, f32),
    label: &'static str,
    retry: bool,
) -> gpui::Stateful<gpui::Div> {
    use ferrite_ui::theme;
    gpui::div()
        .id(id)
        .debug_selector(|| "attachment-failed".into())
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(theme::S2))
        .w(px(width))
        .h(px(height))
        .rounded(px(theme::R_CARD))
        .border_1()
        .border_color(ferrite_ui::theme::Paint::solid(theme::DANGER))
        .overflow_hidden()
        .text_size(px(theme::T_MD))
        .text_color(gpui::rgb(theme::DANGER))
        .child(label)
        .when(retry, |tile| {
            tile.child(
                gpui::div()
                    .text_color(gpui::rgb(theme::TEXT_2))
                    .child("Retry"),
            )
        })
}

/// A quoted passage as Claude draws one over the sent prompt's bubble: the
/// word Quote in `TEXT_2`, then the passage cut at `QUOTE_ROW_LINES`
/// lines, behind a `QUOTE_RULE_W` `LINE` rule (Markdown's quote rule), and
/// under it the words the operator replied with, when there are any.
pub fn quote_row(
    index: usize,
    reply: Reply,
    source: Option<QuoteSource>,
) -> gpui::Stateful<gpui::Div> {
    use ferrite_ui::theme;
    use gpui::{div, rgb, SharedString};
    div()
        .id(("quote", index))
        .debug_selector(move || format!("quote-row-{index}"))
        .flex()
        .flex_col()
        .min_w_0()
        .border_l(px(theme::QUOTE_RULE_W))
        .border_color(theme::LINE)
        .pl(px(theme::S4))
        .font_family(theme::FONT_UI)
        .text_size(px(theme::T_SM))
        .line_height(px(theme::LH_SM))
        .font_weight(theme::W_BODY)
        .child(
            div()
                .text_color(rgb(theme::TEXT_2))
                .child(SharedString::from("Quote")),
        )
        .child(
            div()
                .text_color(rgb(theme::TEXT))
                .line_clamp(theme::QUOTE_ROW_LINES)
                .text_ellipsis()
                .child(SharedString::from(reply.quote)),
        )
        .when(!reply.text.is_empty(), |row| {
            row.child(
                div()
                    .debug_selector(move || format!("quote-row-{index}-words"))
                    .text_color(rgb(theme::TEXT))
                    .line_clamp(theme::QUOTE_ROW_LINES)
                    .text_ellipsis()
                    .child(SharedString::from(reply.text)),
            )
        })
        .children(source.map(|source| quote_source(index, source)))
}

/// Where a sent quote was cited from, when Ferrite kept it: the Block's
/// Go to source, or that it is no longer in this transcript.
pub struct QuoteSource {
    pub missing: bool,
    pub go: std::rc::Rc<dyn Fn(&mut Window, &mut App)>,
}

fn quote_source(index: usize, source: QuoteSource) -> gpui::Div {
    use ferrite_ui::theme;
    use gpui::{div, rgb};
    let row = div().debug_selector(move || format!("quote-row-{index}-source"));
    if source.missing {
        return row
            .text_color(rgb(theme::TEXT_2))
            .child("Source unavailable");
    }
    row.child(
        ferrite_ui::components::button(("quote-source", index))
            .debug_selector(move || format!("quote-row-{index}-go"))
            .p_0()
            .h(px(theme::LH_SM))
            .text_color(rgb(theme::TEXT))
            .child("Go to source")
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                (source.go)(window, cx);
            }),
    )
}

/// The draft's review comments as one `.att` chip: the pencil, `N review
/// comments` in `TEXT`, and a quiet `×` that drops them all.
fn review_chip(comments: usize, on_drop: Option<DropReview>) -> gpui::Div {
    use ferrite_ui::theme;
    use gpui::SharedString;
    let label = format!(
        "{comments} review comment{}",
        if comments == 1 { "" } else { "s" }
    );
    ferrite_ui::components::chip()
        .debug_selector(|| "review-attachment".into())
        .when(on_drop.is_none(), |chip| chip.pr(px(theme::S4)))
        .child(ferrite_ui::icons::icon(
            ferrite_ui::icons::PENCIL,
            theme::ICON_SM,
            theme::TEXT_2,
        ))
        .child(SharedString::from(label))
        .when_some(on_drop, |chip, on_drop| {
            chip.child(
                remove_button("drop-review-comments")
                    .debug_selector(|| "drop-review-comments".into())
                    .accessibility_label("Remove the review comments")
                    .tooltip_builder(ferrite_ui::menu::tooltip("Remove the review comments"))
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        on_drop(window, cx);
                    }),
            )
        })
}

fn retry_button(id: impl Into<ElementId>) -> gpui::component::button::Button {
    use ferrite_ui::theme;
    ferrite_ui::components::button(id)
        .tab_stop(true)
        .px(px(theme::S2))
        .flex_shrink_0()
        .h(px(theme::ATTACH_CHIP_H))
        .rounded(px(theme::R_TIGHT))
        .key_context("PromptAttachment")
        .child(
            gpui::div()
                .text_size(px(theme::T_SM))
                .text_color(gpui::rgb(theme::TEXT))
                .child("Retry"),
        )
}

/// A file's state in words, in the place the file is: red when it blocks the
/// send, quiet when it only goes as a path.
fn status_label(id: impl Into<ElementId>, state: &Readiness) -> Option<gpui::Stateful<gpui::Div>> {
    use ferrite_ui::theme;
    if matches!(state, Readiness::Pending | Readiness::Uploading { .. }) {
        let pct = match state {
            Readiness::Uploading { sent, total } if *total > 0 => sent
                .saturating_mul(100)
                .checked_div(*total)
                .unwrap_or(0)
                .min(100),
            _ => 0,
        };
        return Some(
            gpui::div()
                .id(id)
                .debug_selector(|| "attachment-upload-progress".into())
                .flex()
                .flex_shrink_0()
                .justify_end()
                .min_w(px(theme::CTL_SM))
                .text_size(px(theme::T_XS))
                .line_height(px(theme::LH_XS))
                .text_color(gpui::rgb(theme::TEXT_2))
                .child(ferrite_ui::components::tabular(
                    gpui::div().child(SharedString::from(format!("{pct}%"))),
                )),
        );
    }
    let label = state.label()?.to_string();
    let failed = matches!(state, Readiness::Failed(_));
    let selector = match state {
        Readiness::Failed(_) => "attachment-failed",
        _ => "attachment-status",
    };
    let ink = if failed { theme::DANGER } else { theme::TEXT_2 };
    Some(
        gpui::div()
            .id(id)
            .debug_selector(move || selector.into())
            .flex_shrink_0()
            .text_color(gpui::rgb(ink))
            .child(SharedString::from(label)),
    )
}

/// The retry a failed file offers: its callback, when a look again could
/// change what it says. A file that is on the wrong machine stays so.
fn retry_of(state: Option<&Readiness>, retry: Option<Retry>) -> Option<Retry> {
    match state {
        Some(Readiness::Failed(
            Failure::Missing | Failure::Gone | Failure::Unreadable(_) | Failure::Upload(_),
        )) => {
            retry
        }
        _ => None,
    }
}

/// A chip's remove control (`components::chip_remove`) in the
/// `PromptAttachment` context, so its Enter never sends.
pub(crate) fn remove_button(id: impl Into<ElementId>) -> gpui::component::button::Button {
    ferrite_ui::components::chip_remove(id).key_context("PromptAttachment")
}

impl RenderOnce for Attachments {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        // The draft's shelf and the delivered prompt's files are one recipe;
        // only the draft can remove, or grow a file in.
        chips(self)
    }
}

/// A file link in prose (the prototype's `.fchip`, `link_chip`): the
/// file's icon and the path as the prose wrote it, a `:line` suffix in
/// `TEXT_2`. It is a path target (`file_links::wire_inline`):
/// ⌘-click opens the Thread's preview, and a plain click opens it in the
/// Pane's preview too, at its `:line`. The native Markdown flow reserves the
/// returned size and wraps the link atomically, so the width is measured in
/// the face and size it is drawn in (the prose's).
pub fn inline_file(
    file: crate::file_links::FileLink,
    label: &str,
    preview: Option<&Preview>,
    scope: Option<gpui::SharedString>,
    window: &mut Window,
    cx: &mut App,
) -> (gpui::Size<gpui::Pixels>, gpui::AnyElement) {
    use ferrite_ui::theme;
    use gpui::component::button::ButtonVariants as _;
    use gpui::rgb;

    let base = ferrite_core::attachment_transfer::file_name_any(&file.path)
        .map(str::to_string)
        .unwrap_or_else(|| {
            file.path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string()
        });
    let location = file
        .location
        .as_ref()
        .map(|line| format!(":{line}"))
        .unwrap_or_default();
    // The path as the prose wrote it, its `:line` drawn apart.
    let label = label.trim();
    let label = label.strip_suffix(location.as_str()).unwrap_or(label);
    let name = if label.is_empty() {
        base.clone()
    } else {
        label.to_string()
    };
    let image = crate::image_viewer::is_image(&file.path);
    let size_px = window.text_style().font_size.to_pixels(window.rem_size());
    let chip = crate::link_chip::Chip {
        icon: if image {
            ferrite_ui::icons::IMAGE
        } else {
            ferrite_ui::icons::FILE
        },
        ink: theme::TEXT,
        name: &name,
        location: &location,
    };
    let link_w = chip.width(size_px, window);
    let line_h = crate::link_chip::Chip::line(size_px, window.line_height());
    let size = gpui::size(link_w, line_h);
    let host = preview.cloned();
    let selector = format!("file-attachment-{}", file.path.display());
    let accessibility = format!("Open {name}");
    let mut target = crate::file_links::PathTarget::new(file.path.clone()).at_line(
        file.location
            .as_deref()
            .and_then(crate::file_links::location_line),
    );
    if let Some(scope) = scope {
        target = target.in_scope(scope);
    }
    let reader = target.clone();
    let open = move |event: &gpui::ClickEvent, window: &mut Window, cx: &mut App| {
        gpui::base::TextSelection::end(window, cx);
        cx.stop_propagation();
        if let Some(host) = host.as_ref().filter(|host| host.remote_files()) {
            host.open(file.path.clone(), file.line(), &[], None, window, cx);
            return;
        }
        if event.modifiers().secondary() {
            crate::file_links::open_target(&reader, window, cx);
            return;
        }
        match &host {
            Some(host) if file.path.exists() => {
                let line = file
                    .location
                    .as_deref()
                    .and_then(crate::file_links::location_line);
                host.open(file.path.clone(), line, &[], None, window, cx);
            }
            _ => file.open(window, cx),
        }
    };
    let link = chip.face(size_px, link_w, line_h).id("inline-file-chip");
    // The click and keyboard target lies over the link and draws nothing but
    // the focus ring.
    let clear: gpui::Hsla = gpui::transparent_black();
    let button = ferrite_ui::components::button("inline-file-action")
        .custom(ferrite_ui::pointer::button_variant(
            clear,
            rgb(theme::TEXT).into(),
            clear,
            cx,
        ))
        .tab_stop(true)
        .key_context("PromptAttachment")
        .accessibility_label(accessibility)
        .absolute()
        .top_0()
        .left_0()
        .w_full()
        .h(crate::link_chip::Chip::height(size_px))
        .min_w_0()
        .p_0()
        .rounded(px(theme::R_CHIP))
        .on_click(open);
    let element = gpui::div()
        .id("inline-file")
        .debug_selector(move || selector.clone())
        .relative()
        .w(link_w)
        .max_w_full()
        .h(size.height)
        .child(link)
        .child(button);
    (
        size,
        crate::file_links::wire_inline(element, target).into_any_element(),
    )
}
