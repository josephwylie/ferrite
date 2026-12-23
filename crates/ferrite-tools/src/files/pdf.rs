//! An open PDF: its pages down one column, each as wide as the column.
//! Only the pages near the reader are drawn, and only one open PDF holds any
//! image. The file is not to be trusted: it is read and drawn off the
//! interface thread, within a size and a time, and one that does not make it
//! says so.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use ferrite_ui::theme::*;
use futures::future::{select, Either};
use gpui::component::ElementExt as _;
use gpui::prelude::*;
use gpui::{
    div, img, list, px, rgb, App, Context, Global, ListAlignment, ListState, ObjectFit, RenderImage, Task,
    WeakEntity, Window,
};

use super::PAGE_OVERDRAW;
use super::pdf_pages::{self, Piece, Refused};
use super::tab::Unshown;

/// The bytes of images kept for pages out of view, nearest the newest first.
/// The graphics card holds as much again.
const MOST_KEPT: usize = 96 << 20;
/// The largest file read, in bytes.
const MOST_BYTES: u64 = 200 << 20;
/// How long the system's reader has for the file, and for each page.
const READ_TIMEOUT: Duration = Duration::from_secs(20);
/// How long the column keeps one width before the pages are drawn at it.
const SETTLE: Duration = Duration::from_millis(150);

const TOO_LARGE: Unshown = Unshown::Pdf("This PDF is too large to show here");
const TOO_SLOW: Unshown = Unshown::Pdf("This PDF takes too long to show here");
const BROKEN: Unshown = Unshown::Pdf("This PDF could not be read");
const LOCKED: Unshown = Unshown::Pdf("This PDF needs a password");

/// Whether `path` is a PDF this platform draws.
pub(super) fn draws(path: &Path) -> bool {
    pdf_pages::DRAWS
        && path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
}

pub(super) struct Pdf {
    path: PathBuf,
    bytes: Arc<[u8]>,
    /// Its pages in order, each one item of the list, or several when it is
    /// far taller than wide.
    pieces: Vec<Piece>,
    /// Why no page shows: not read yet, or not readable.
    unshown: Option<Unshown>,
    /// Which read `bytes` is: an image of an older one is drawn again.
    read: u64,
    pub(super) list: ListState,
    images: HashMap<usize, Drawn>,
    /// The pieces the last frame laid out.
    laid: HashSet<usize>,
    drawing: bool,
    reading: bool,
    /// How wide a page was last laid out; 0 before the first frame.
    column: f32,
    /// Until the column keeps its width. A drawn page stretches meanwhile.
    settling: Option<Task<()>>,
}

/// A file's bytes and its pages.
type Read = (Arc<[u8]>, Vec<Piece>);

struct Drawn {
    /// None for a page the reader could not draw.
    image: Option<Arc<RenderImage>>,
    width: u32,
    read: u64,
}

impl Drawn {
    fn bytes(&self) -> usize {
        self.image.as_ref().and_then(|image| image.as_bytes(0)).map_or(0, <[u8]>::len)
    }
}

/// The PDF drawn last. The Panel shows one at a time, so the others' images
/// are out of view.
struct LastDrawn(WeakEntity<Pdf>);

impl Global for LastDrawn {}

impl Pdf {
    pub(super) fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        cx.on_release(|pdf, cx| pdf.let_go(cx)).detach();
        let mut pdf = Self {
            path,
            bytes: Arc::default(),
            pieces: Vec::new(),
            unshown: Some(Unshown::Loading),
            read: 0,
            list: ListState::new(0, ListAlignment::Top, px(PAGE_OVERDRAW)),
            images: HashMap::new(),
            laid: HashSet::new(),
            drawing: false,
            reading: false,
            column: 0.,
            settling: None,
        };
        pdf.follow_disk(cx);
        pdf
    }

    /// Why it shows no page.
    pub(super) fn unshown(&self) -> Option<&Unshown> {
        self.unshown.as_ref()
    }

    /// Read the file again. The pages shown stand until the new ones are in.
    pub(super) fn follow_disk(&mut self, cx: &mut Context<Self>) {
        if self.reading {
            return;
        }
        self.reading = true;
        let (path, held) = (self.path.clone(), self.bytes.clone());
        let read = in_time(cx, move || read(&path, &held));
        cx.spawn(async move |pdf, cx| {
            let read = read.await.unwrap_or(Err(TOO_SLOW));
            let _ = pdf.update(cx, |pdf, cx| pdf.land(read, cx));
        })
        .detach();
    }

    fn land(&mut self, read: Result<Option<Read>, Unshown>, cx: &mut Context<Self>) {
        self.reading = false;
        match read {
            Ok(None) => {}
            Ok(Some((bytes, pieces))) => {
                self.bytes = bytes;
                self.pieces = pieces;
                self.read += 1;
                self.unshown = None;
                let at = self.list.logical_scroll_top();
                self.list.reset(self.pieces.len());
                self.list.scroll_to(at);
            }
            Err(why) => {
                self.bytes = Arc::default();
                self.unshown = Some(why);
            }
        }
        cx.notify();
    }

    fn widen(&mut self, column: f32, cx: &mut Context<Self>) {
        self.column = column;
        self.list.remeasure();
        self.settling = Some(cx.spawn(async move |pdf, cx| {
            cx.background_executor().timer(SETTLE).await;
            let _ = pdf.update(cx, |pdf, cx| {
                pdf.settling = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Draw piece `at`, `width` pixels wide, unless one is being drawn: the
    /// frame after it lands asks again for what is still missing.
    fn draw(&mut self, at: usize, width: u32, cx: &mut Context<Self>) {
        if self.drawing {
            return;
        }
        self.drawing = true;
        let (bytes, piece, read) = (self.bytes.clone(), self.pieces[at], self.read);
        let image = in_time(cx, move || pdf_pages::draw(&bytes, piece, width));
        cx.spawn(async move |pdf, cx| {
            let image = image.await.flatten();
            let _ = pdf.update(cx, |pdf, cx| {
                pdf.drawing = false;
                let before = pdf.images.insert(at, Drawn { image, width, read });
                release(before.into_iter().collect(), cx);
                pdf.trim(at, cx);
                pdf.hold_alone(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Let go of the images out of view past `MOST_KEPT`, the farthest from
    /// `at` first. One in view would be drawn again at once.
    fn trim(&mut self, at: usize, cx: &mut App) {
        let mut out_of_view: Vec<usize> = self.images.keys().copied().filter(|piece| !self.laid.contains(piece)).collect();
        out_of_view.sort_by_key(|piece| piece.abs_diff(at));
        let mut kept = 0;
        let past = out_of_view.into_iter().filter(|piece| {
            kept += self.images[piece].bytes();
            kept > MOST_KEPT
        });
        let past: Vec<usize> = past.collect();
        release(past.iter().filter_map(|piece| self.images.remove(piece)).collect(), cx);
    }

    /// The PDF drawn before this one lets its images go.
    fn hold_alone(&mut self, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let before = cx.try_global::<LastDrawn>().map(|last| last.0.clone()).filter(|last| *last != this);
        if let Some(before) = before {
            let _ = before.update(cx, |pdf, cx| pdf.let_go(cx));
        }
        cx.set_global(LastDrawn(this));
    }

    fn let_go(&mut self, cx: &mut App) {
        release(self.images.drain().map(|(_, drawn)| drawn).collect(), cx);
    }

    fn piece(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(piece) = self.pieces.get(at).copied() else {
            return div().into_any_element();
        };
        self.laid.insert(at);
        let scale = window.scale_factor();
        if self.column > 0. {
            let width = (self.column * scale).round() as u32;
            let drawn = self.images.get(&at);
            let fits = |drawn: &Drawn| drawn.width == width || self.settling.is_some();
            if !drawn.is_some_and(|drawn| drawn.read == self.read && fits(drawn)) {
                self.draw(at, width, cx);
            }
        }
        let drawn = self.images.get(&at);
        let failed = drawn.is_some_and(|drawn| drawn.image.is_none());
        let image = drawn.and_then(|drawn| drawn.image.clone());
        div()
            .w_full()
            .px(px(S4))
            .when(piece.ends_page(), |piece| piece.pb(px(S4)))
            .child(
                div()
                    .debug_selector(move || match piece.part {
                        0 => format!("files-pdf-page-{}", piece.page),
                        part => format!("files-pdf-page-{}-{part}", piece.page),
                    })
                    .w_full()
                    // Whole pixels, and the image fills them, so that no seam
                    // shows between two pieces.
                    .h(px((piece.height(self.column) * scale).round().max(1.) / scale))
                    .bg(HOVER)
                    .children(image.map(|image| img(image).size_full().object_fit(ObjectFit::Fill)))
                    .when(failed, |page| {
                        page.p(px(S4))
                            .text_size(px(T_SM))
                            .text_color(rgb(TEXT_2))
                            .child("This page could not be drawn")
                    }),
            )
            .into_any_element()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn drawn(&self) -> Vec<(i32, i32)> {
        let images = self.images.values().filter(|drawn| drawn.read == self.read);
        images.filter_map(|drawn| drawn.image.as_ref()).map(|image| image.size(0)).map(|size| (size.width.0, size.height.0)).collect()
    }
}

/// `file` as it is now, or `None` when it still holds `held`.
fn read(file: &Path, held: &[u8]) -> Result<Option<Read>, Unshown> {
    let size = std::fs::metadata(file).map_err(|_| Unshown::Unreadable)?.len();
    if size > MOST_BYTES {
        return Err(TOO_LARGE);
    }
    let bytes = std::fs::read(file).map_err(|_| Unshown::Unreadable)?;
    if !held.is_empty() && *held == *bytes {
        return Ok(None);
    }
    let pieces = pdf_pages::pieces(&bytes).map_err(|why| match why {
        Refused::Locked => LOCKED,
        Refused::Broken => BROKEN,
    })?;
    Ok(Some((bytes.into(), pieces)))
}

/// What `work` answers off the interface thread, or `None` once it has
/// taken `READ_TIMEOUT`. A reader that never returns costs its thread, not the
/// window.
fn in_time<T: Send + 'static>(
    cx: &App,
    work: impl FnOnce() -> T + Send + 'static,
) -> impl std::future::Future<Output = Option<T>> {
    let answered = cx.background_executor().spawn(async move { work() });
    let late = cx.background_executor().timer(READ_TIMEOUT);
    async move {
        match select(pin!(answered), pin!(late)).await {
            Either::Left((answer, _)) => Some(answer),
            Either::Right(_) => None,
        }
    }
}

/// Free the images' place in each window's sprite atlas.
fn release(drawn: Vec<Drawn>, cx: &mut App) {
    let images: Vec<_> = drawn.into_iter().filter_map(|drawn| drawn.image).collect();
    if images.is_empty() {
        return;
    }
    for window in cx.windows() {
        let _ = window.update(cx, |_, window, _| {
            for image in &images {
                let _ = window.drop_image(image.clone());
            }
        });
    }
}

impl Render for Pdf {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.laid.clear();
        let pdf = cx.entity().downgrade();
        div()
            .on_prepaint(move |bounds, _, cx| {
                let column = f32::from(bounds.size.width) - 2. * S4;
                // After the frame, which cannot ask for another itself.
                let pdf = pdf.clone();
                cx.defer(move |cx| {
                    let _ = pdf.update(cx, |pdf, cx| {
                        if pdf.column != column {
                            pdf.widen(column, cx);
                        }
                    });
                });
            })
            .debug_selector(|| "files-pdf".into())
            .size_full()
            .child(list(self.list.clone(), cx.processor(|pdf, at, window, cx| pdf.piece(at, window, cx))).size_full())
    }
}
