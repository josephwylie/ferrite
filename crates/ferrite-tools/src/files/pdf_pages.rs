//! A PDF's pages as images, drawn by the reader the system ships:
//! Windows.Data.Pdf, or Core Graphics. Linux ships none, so a PDF there
//! stays a note.

use std::sync::Arc;

use gpui::RenderImage;

/// Whether this platform draws a PDF.
pub(super) const DRAWS: bool = cfg!(any(windows, target_os = "macos"));

/// The most pages shown, and the most pieces they are cut in, so a file that
/// claims millions is not measured.
const MOST_PAGES: usize = 5_000;
const MOST_PIECES: usize = 10_000;
/// How many times taller than wide a piece is at most: an ordinary page is one.
const TALLEST: f64 = 2.;
/// The most pixels a piece is drawn in, and the most to a side, which is what
/// a graphics card takes: the atlas makes a texture for a larger image on
/// each paint, cannot place it, and keeps the texture.
const MOST_PIXELS: f64 = 12e6;
const MOST_SIDE: f64 = 16_384.;

/// A page, or one of the equal pieces of a page far taller than wide, the
/// page's own width each: `part` of `parts` from its top. In the reader's
/// own unit.
#[derive(Clone, Copy)]
pub(super) struct Piece {
    pub(super) page: usize,
    pub(super) part: usize,
    parts: usize,
    across: f64,
    down: f64,
}

impl Piece {
    /// How tall it stands, `width` wide.
    pub(super) fn height(&self, width: f32) -> f32 {
        (f64::from(width) * self.down / self.across) as f32
    }

    pub(super) fn ends_page(&self) -> bool {
        self.part + 1 == self.parts
    }

    /// How far down its page it starts.
    fn top(&self) -> f64 {
        self.part as f64 * self.down
    }

    /// The pixels it is drawn in, asked to be `width` wide.
    fn pixels(&self, width: u32) -> (u32, u32) {
        let scale = (f64::from(width) / self.across)
            .min((MOST_PIXELS / self.across / self.down).sqrt())
            .min(MOST_SIDE / self.across.max(self.down));
        let side = |points: f64| (points * scale).round().max(1.) as u32;
        (side(self.across), side(self.down))
    }
}

/// Why a PDF shows no page.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Refused {
    /// It opens only with a password.
    Locked,
    /// No PDF the reader can open, or one of its pages has no area.
    Broken,
}

/// The PDF's pages in reading order, each in as few pieces as it takes.
pub(super) fn pieces(bytes: &[u8]) -> Result<Vec<Piece>, Refused> {
    let sizes = platform::sizes(bytes)?;
    let sane = |side: f64| side.is_finite() && side > 0.;
    if sizes.is_empty() || !sizes.iter().all(|&(across, down)| sane(across) && sane(down)) {
        return Err(Refused::Broken);
    }
    let pieces = sizes.into_iter().enumerate().flat_map(|(page, (across, down))| {
        let parts = (down / across / TALLEST).ceil().clamp(1., MOST_PIECES as f64) as usize;
        (0..parts).map(move |part| Piece { page, part, parts, across, down: down / parts as f64 })
    });
    Ok(pieces.take(MOST_PIECES).collect())
}

/// `piece` on white, `width` pixels wide unless that is too many.
pub(super) fn draw(bytes: &[u8], piece: Piece, width: u32) -> Option<Arc<RenderImage>> {
    let image = platform::draw(bytes, piece, piece.pixels(width))?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(image)])))
}

#[cfg(windows)]
mod platform {
    use windows::core::{Result, HRESULT};
    use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
    use windows::Foundation::Rect;
    use windows::Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream};

    use super::{Piece, Refused};

    /// `ERROR_WRONG_PASSWORD`.
    const LOCKED: HRESULT = HRESULT(0x8007_052B_u32 as i32);

    fn open(bytes: &[u8]) -> Result<PdfDocument> {
        let stream = InMemoryRandomAccessStream::new()?;
        let writer = DataWriter::CreateDataWriter(&stream)?;
        writer.WriteBytes(bytes)?;
        writer.StoreAsync()?.join()?;
        writer.DetachStream()?;
        PdfDocument::LoadFromStreamAsync(&stream)?.join()
    }

    pub(super) fn sizes(bytes: &[u8]) -> std::result::Result<Vec<(f64, f64)>, Refused> {
        let sizes = || {
            let document = open(bytes)?;
            (0..document.PageCount()?.min(super::MOST_PAGES as u32))
                .map(|index| {
                    let size = document.GetPage(index)?.Size()?;
                    Ok((size.Width.into(), size.Height.into()))
                })
                .collect::<Result<_>>()
        };
        sizes().map_err(|error| if error.code() == LOCKED { Refused::Locked } else { Refused::Broken })
    }

    fn png(bytes: &[u8], piece: Piece, (width, height): (u32, u32)) -> Result<Vec<u8>> {
        let page = open(bytes)?.GetPage(piece.page as u32)?;
        let options = PdfPageRenderOptions::new()?;
        options.SetSourceRect(Rect {
            X: 0.,
            Y: piece.top() as f32,
            Width: piece.across as f32,
            Height: piece.down as f32,
        })?;
        options.SetDestinationWidth(width)?;
        options.SetDestinationHeight(height)?;
        let stream = InMemoryRandomAccessStream::new()?;
        page.RenderWithOptionsToStreamAsync(&stream, &options)?
            .join()?;
        let size = stream.Size()? as u32;
        let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
        reader.LoadAsync(size)?.join()?;
        let mut png = vec![0; size as usize];
        reader.ReadBytes(&mut png)?;
        Ok(png)
    }

    pub(super) fn draw(bytes: &[u8], piece: Piece, size: (u32, u32)) -> Option<image::RgbaImage> {
        let png = png(bytes, piece, size).ok()?;
        let mut page = image::load_from_memory(&png).ok()?.into_rgba8();
        // `RenderImage` holds BGRA.
        for pixel in page.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        Some(page)
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use objc2_core_foundation::{CFData, CFRetained, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGColorSpace, CGContext, CGDataProvider, CGImageAlphaInfo, CGImageByteOrderInfo,
        CGPDFBox, CGPDFDocument, CGPDFPage,
    };

    use super::{Piece, Refused};

    fn open(bytes: &[u8]) -> Result<CFRetained<CGPDFDocument>, Refused> {
        let data = CFData::from_bytes(bytes);
        let provider = CGDataProvider::with_cf_data(Some(&data)).ok_or(Refused::Broken)?;
        let document = CGPDFDocument::with_provider(Some(&provider)).ok_or(Refused::Broken)?;
        if CGPDFDocument::is_unlocked(Some(&document)) { Ok(document) } else { Err(Refused::Locked) }
    }

    /// As the page is read: its crop box, turned by its rotation.
    fn size(page: &CGPDFPage) -> (f64, f64) {
        let CGSize { width, height } =
            CGPDFPage::box_rect(Some(page), CGPDFBox::CropBox).size;
        if CGPDFPage::rotation_angle(Some(page)) % 180 == 0 {
            (width, height)
        } else {
            (height, width)
        }
    }

    pub(super) fn sizes(bytes: &[u8]) -> Result<Vec<(f64, f64)>, Refused> {
        let document = open(bytes)?;
        (1..=CGPDFDocument::number_of_pages(Some(&document)).min(super::MOST_PAGES))
            .map(|number| CGPDFDocument::page(Some(&document), number).map(|page| size(&page)).ok_or(Refused::Broken))
            .collect()
    }

    pub(super) fn draw(bytes: &[u8], piece: Piece, (width, height): (u32, u32)) -> Option<image::RgbaImage> {
        let document = open(bytes).ok()?;
        let page = CGPDFDocument::page(Some(&document), piece.page + 1)?;
        let (across, down) = size(&page);
        let mut pixels = vec![0_u8; width as usize * height as usize * 4];
        let space = CGColorSpace::new_device_rgb()?;
        // Safety: `pixels` holds `height` rows of `width * 4` bytes, and
        // outlives the context, which ends with this function.
        let context = unsafe {
            CGBitmapContextCreate(
                pixels.as_mut_ptr().cast(),
                width as usize,
                height as usize,
                8,
                width as usize * 4,
                Some(&space),
                // BGRA in memory, as `RenderImage` holds it.
                CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::PremultipliedFirst.0,
            )
        }?;
        let context = Some(&*context);
        let whole = |width, height| CGRect {
            origin: CGPoint { x: 0.0, y: 0.0 },
            size: CGSize { width, height },
        };
        CGContext::set_rgb_fill_color(context, 1.0, 1.0, 1.0, 1.0);
        CGContext::fill_rect(context, whole(f64::from(width), f64::from(height)));
        CGContext::scale_ctm(context, f64::from(width) / piece.across, f64::from(height) / piece.down);
        // Up from the page's foot, where the context starts, to the piece's.
        CGContext::translate_ctm(context, 0.0, piece.top() + piece.down - down);
        // At the page's own size, which the transform never enlarges past.
        CGContext::concat_ctm(
            context,
            CGPDFPage::drawing_transform(Some(&page), CGPDFBox::CropBox, whole(across, down), 0, true),
        );
        CGContext::draw_pdf_page(context, Some(&page));
        image::RgbaImage::from_raw(width, height, pixels)
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
mod platform {
    use super::{Piece, Refused};

    pub(super) fn sizes(_: &[u8]) -> Result<Vec<(f64, f64)>, Refused> {
        Err(Refused::Broken)
    }

    pub(super) fn draw(_: &[u8], _: Piece, _: (u32, u32)) -> Option<image::RgbaImage> {
        None
    }
}

/// A PDF of `pages`, each so many points wide and high, with a blue block
/// 100 by 50 points at its lower left.
#[cfg(any(test, feature = "test-support"))]
pub fn sample(pages: &[(u32, u32)]) -> Vec<u8> {
    let block = "0 0 1 rg 0 0 100 50 re f";
    let kids: String = (0..pages.len()).map(|at| format!("{} 0 R ", at + 4)).collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", pages.len()),
        format!("<< /Length {} >>\nstream\n{block}\nendstream", block.len()),
    ];
    objects.extend(pages.iter().map(|(across, down)| {
        format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {across} {down}] /Contents 3 0 R /Resources << >> >>")
    }));
    let mut file = String::from("%PDF-1.4\n");
    let mut table = String::new();
    for (at, object) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", file.len());
        file += &format!("{} 0 obj\n{object}\nendobj\n", at + 1);
    }
    let start = file.len();
    let count = objects.len() + 1;
    file += &format!(
        "xref\n0 {count}\n0000000000 65535 f \n{table}trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n"
    );
    file.into_bytes()
}

#[cfg(all(test, any(windows, target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_drawn_upright_on_white_at_the_width_asked_for() {
        let file = sample(&[(200, 100), (300, 100)]);
        let pages = pieces(&file).unwrap();
        assert_eq!(pages.iter().map(|page| page.height(600.).round()).collect::<Vec<_>>(), [300., 200.]);
        // At twice its size, to show it is drawn at the width asked for.
        let page = draw(&file, pages[0], 400).unwrap();
        let size = page.size(0);
        assert_eq!((size.width.0, size.height.0), (400, 200));
        let bytes = page.as_bytes(0).unwrap();
        let bgra = |x: usize, y: usize| bytes[(y * 400 + x) * 4..][..4].to_vec();
        assert_eq!(bgra(50, 150), [255, 0, 0, 255], "the block, at the lower left");
        assert_eq!(bgra(50, 50), [255; 4]);
        assert_eq!(bgra(300, 150), [255; 4]);
        assert_eq!(pieces(b"no pdf").err(), Some(Refused::Broken));
        assert_eq!(pieces(&file[..file.len() / 2]).err(), Some(Refused::Broken), "cut off");
    }

    /// Stacked, a tall page's pieces are the page: the block that stands 50
    /// points up from its foot is in the last one alone, at that size.
    #[test]
    fn a_tall_page_is_drawn_in_pieces_that_make_it_up() {
        let file = sample(&[(200, 14_000), (200, 100)]);
        let pieces = pieces(&file).unwrap();
        let tall: Vec<_> = pieces.iter().filter(|piece| piece.page == 0).collect();
        assert_eq!(tall.iter().map(|piece| piece.height(200.)).sum::<f32>().round(), 14_000.);
        assert!(tall.last().unwrap().ends_page() && !tall[0].ends_page());
        let blue_rows = |piece: &Piece| {
            let image = draw(&file, *piece, 200).unwrap();
            let width = image.size(0).width.0 as usize;
            let rows: Vec<bool> = image.as_bytes(0).unwrap().chunks(width * 4).map(|row| row[..4] == [255, 0, 0, 255]).collect();
            (rows.iter().filter(|blue| **blue).count(), *rows.last().unwrap())
        };
        let (last, others) = tall.split_last().unwrap();
        assert_eq!(blue_rows(last), (50, true));
        assert_eq!(blue_rows(others[0]), (0, false));
        assert_eq!(blue_rows(others[others.len() - 1]), (0, false));
    }

    /// Whatever a file claims, no image outgrows what a graphics card takes.
    #[test]
    fn no_piece_is_drawn_larger_than_a_texture() {
        for (across, down) in [(595, 842), (600, 8_000), (1, 14_400), (14_400, 1), (14_400, 14_400)] {
            for piece in pieces(&sample(&[(across, down)])).unwrap() {
                let (width, height) = piece.pixels(5_000);
                assert!(width.max(height) <= 16_384 && width * height <= 12_100_000, "{across} by {down}: {width} by {height}");
            }
        }
    }
}
