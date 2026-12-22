//! An open PDF: its pages down one column, each as wide as the column.
//! Only the pages near the reader are drawn. The file is not to be trusted:
//! it is read and drawn off the interface thread, within a size and a time,
//! and one that does not make it says so.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use ferrite_ui::theme::*;
use futures::future::{select, Either};
use gpui::component::ElementExt as _;
use gpui::prelude::*;
use gpui::{div, img, list, px, rgb, App, Context, ListAlignment, ListState, RenderImage, Window};

use super::editor::OVERDRAW;
use super::pdf_pages;
use super::tab::Unshown;

/// How many pages either side of the newest one keep their image.
const KEPT: usize = 8;
/// The largest file read, in bytes.
const MOST_BYTES: u64 = 200 << 20;
/// How long the system's reader has for the file, and for each page.
const READ_TIMEOUT: Duration = Duration::from_secs(20);

const TOO_LARGE: Unshown = Unshown::Pdf("This PDF is too large to show here");
const TOO_SLOW: Unshown = Unshown::Pdf("This PDF takes too long to show here");
const BROKEN: Unshown = Unshown::Pdf("This PDF could not be read");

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
    /// Each page's width and height, for their shape.
    sizes: Vec<(f32, f32)>,
    /// Why no page shows: not read yet, or not readable.
    unshown: Option<Unshown>,
    /// Which read `bytes` is: an image of an older one is drawn again.
    read: u64,
    list: ListState,
    images: HashMap<usize, Drawn>,
    drawing: bool,
    reading: bool,
    /// How wide a page was last laid out; 0 before the first frame.
    column: f32,
}

/// A file's bytes and its pages' sizes.
type Read = (Arc<[u8]>, Vec<(f32, f32)>);

struct Drawn {
    /// None for a page the reader could not draw.
    image: Option<Arc<RenderImage>>,
    width: u32,
    read: u64,
}

impl Pdf {
    pub(super) fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        cx.on_release(|pdf, cx| {
            let images = pdf.images.drain().filter_map(|(_, drawn)| drawn.image).collect();
            release(images, cx);
        })
        .detach();
        let mut pdf = Self {
            path,
            bytes: Arc::default(),
            sizes: Vec::new(),
            unshown: Some(Unshown::Loading),
            read: 0,
            list: ListState::new(0, ListAlignment::Top, px(OVERDRAW)),
            images: HashMap::new(),
            drawing: false,
            reading: false,
            column: 0.,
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
            Ok(Some((bytes, sizes))) => {
                self.bytes = bytes;
                self.sizes = sizes;
                self.read += 1;
                self.unshown = None;
                let at = self.list.logical_scroll_top();
                self.list.reset(self.sizes.len());
                self.list.scroll_to(at);
            }
            Err(why) => {
                self.bytes = Arc::default();
                self.unshown = Some(why);
            }
        }
        cx.notify();
    }

    /// Draw page `at`, `width` pixels wide, unless one is being drawn: the
    /// frame after it lands asks again for what is still missing.
    fn draw(&mut self, at: usize, width: u32, cx: &mut Context<Self>) {
        if self.drawing {
            return;
        }
        self.drawing = true;
        let (bytes, read) = (self.bytes.clone(), self.read);
        let image = in_time(cx, move || pdf_pages::draw(&bytes, at, width));
        cx.spawn(async move |pdf, cx| {
            let image = image.await.flatten();
            let _ = pdf.update(cx, |pdf, cx| {
                pdf.drawing = false;
                let mut let_go = Vec::new();
                pdf.images.retain(|page, drawn| {
                    let keep = *page != at && page.abs_diff(at) <= KEPT;
                    if !keep {
                        let_go.extend(drawn.image.take());
                    }
                    keep
                });
                pdf.images.insert(at, Drawn { image, width, read });
                release(let_go, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn page(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some((across, down)) = self.sizes.get(at).copied() else {
            return div().into_any_element();
        };
        if self.column > 0. {
            let width = (self.column * window.scale_factor()).round() as u32;
            let drawn = self.images.get(&at);
            if !drawn.is_some_and(|drawn| drawn.width == width && drawn.read == self.read) {
                self.draw(at, width, cx);
            }
        }
        let drawn = self.images.get(&at);
        let failed = drawn.is_some_and(|drawn| drawn.image.is_none());
        let image = drawn.and_then(|drawn| drawn.image.clone());
        div()
            .w_full()
            .px(px(S4))
            .pb(px(S4))
            .child(
                div()
                    .debug_selector(move || format!("files-pdf-page-{at}"))
                    .w_full()
                    .aspect_ratio(across / down)
                    .bg(HOVER)
                    .children(image.map(|image| img(image).size_full()))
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
    let sizes = pdf_pages::sizes(&bytes).ok_or(BROKEN)?;
    Ok(Some((bytes.into(), sizes)))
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
fn release(images: Vec<Arc<RenderImage>>, cx: &mut App) {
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
        let pdf = cx.entity().downgrade();
        div()
            .on_prepaint(move |bounds, _, cx| {
                let column = f32::from(bounds.size.width) - 2. * S4;
                // After the frame, which cannot ask for another itself.
                let pdf = pdf.clone();
                cx.defer(move |cx| {
                    let _ = pdf.update(cx, |pdf, cx| {
                        if pdf.column != column {
                            pdf.column = column;
                            cx.notify();
                        }
                    });
                });
            })
            .debug_selector(|| "files-pdf".into())
            .size_full()
            .child(list(self.list.clone(), cx.processor(|pdf, at, window, cx| pdf.page(at, window, cx))).size_full())
    }
}
