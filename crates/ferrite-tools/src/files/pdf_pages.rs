//! A PDF's pages as images, drawn by the reader the system ships:
//! Windows.Data.Pdf, or Core Graphics. Linux ships none, so a PDF there
//! stays a note.

use std::sync::Arc;

use gpui::RenderImage;

/// Whether this platform draws a PDF.
pub(super) const DRAWS: bool = cfg!(any(windows, target_os = "macos"));

/// The most pages shown, so a file that claims millions is not measured.
const MOST_PAGES: usize = 5_000;
/// The most pixels one page is drawn in: a page far taller than wide is
/// drawn coarser, not in gigabytes.
const MOST_PIXELS: f64 = 24e6;

/// Each page's width and height, in the reader's own unit. `None` when the bytes are no
/// PDF this can open, it wants a password, or a page has no area.
pub(super) fn sizes(bytes: &[u8]) -> Option<Vec<(f32, f32)>> {
    let sizes = platform::sizes(bytes)?;
    let sane = |side: f32| side.is_finite() && side > 0.;
    let shown = !sizes.is_empty() && sizes.iter().all(|&(across, down)| sane(across) && sane(down));
    shown.then_some(sizes)
}

/// How wide a page `across` by `down` is drawn, asked for `width` pixels.
fn width_within(width: u32, across: f64, down: f64) -> u32 {
    let most = (MOST_PIXELS * across / down).sqrt();
    f64::from(width).min(most).max(1.) as u32
}

/// Page `index` on white, `width` pixels wide unless that is too many.
pub(super) fn draw(bytes: &[u8], index: usize, width: u32) -> Option<Arc<RenderImage>> {
    let page = platform::draw(bytes, index, width)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(page)])))
}

#[cfg(windows)]
mod platform {
    use windows::core::Result;
    use windows::Data::Pdf::{PdfDocument, PdfPageRenderOptions};
    use windows::Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream};

    fn open(bytes: &[u8]) -> Result<PdfDocument> {
        let stream = InMemoryRandomAccessStream::new()?;
        let writer = DataWriter::CreateDataWriter(&stream)?;
        writer.WriteBytes(bytes)?;
        writer.StoreAsync()?.join()?;
        writer.DetachStream()?;
        PdfDocument::LoadFromStreamAsync(&stream)?.join()
    }

    pub(super) fn sizes(bytes: &[u8]) -> Option<Vec<(f32, f32)>> {
        let document = open(bytes).ok()?;
        (0..document.PageCount().ok()?.min(super::MOST_PAGES as u32))
            .map(|index| {
                let size = document.GetPage(index)?.Size()?;
                Ok((size.Width, size.Height))
            })
            .collect::<Result<_>>()
            .ok()
    }

    fn png(bytes: &[u8], index: u32, width: u32) -> Result<Vec<u8>> {
        let page = open(bytes)?.GetPage(index)?;
        let size = page.Size()?;
        let width = super::width_within(width, size.Width.into(), size.Height.into());
        let options = PdfPageRenderOptions::new()?;
        options.SetDestinationWidth(width)?;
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

    pub(super) fn draw(bytes: &[u8], index: usize, width: u32) -> Option<image::RgbaImage> {
        let png = png(bytes, index as u32, width).ok()?;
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

    fn open(bytes: &[u8]) -> Option<CFRetained<CGPDFDocument>> {
        let data = CFData::from_bytes(bytes);
        let provider = CGDataProvider::with_cf_data(Some(&data))?;
        let document = CGPDFDocument::with_provider(Some(&provider))?;
        CGPDFDocument::is_unlocked(Some(&document)).then_some(document)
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

    pub(super) fn sizes(bytes: &[u8]) -> Option<Vec<(f32, f32)>> {
        let document = open(bytes)?;
        (1..=CGPDFDocument::number_of_pages(Some(&document)).min(super::MOST_PAGES))
            .map(|number| {
                let page = CGPDFDocument::page(Some(&document), number)?;
                let (width, height) = size(&page);
                Some((width as f32, height as f32))
            })
            .collect()
    }

    pub(super) fn draw(bytes: &[u8], index: usize, width: u32) -> Option<image::RgbaImage> {
        let document = open(bytes)?;
        let page = CGPDFDocument::page(Some(&document), index + 1)?;
        let (across, down) = size(&page);
        let width = super::width_within(width, across, down);
        let scale = f64::from(width) / across;
        let height = (down * scale).round().max(1.0) as u32;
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
        CGContext::scale_ctm(context, scale, scale);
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
    pub(super) fn sizes(_: &[u8]) -> Option<Vec<(f32, f32)>> {
        None
    }

    pub(super) fn draw(_: &[u8], _: usize, _: u32) -> Option<image::RgbaImage> {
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
        let shapes: Vec<f32> = sizes(&file).unwrap().iter().map(|(across, down)| (across / down * 100.).round()).collect();
        assert_eq!(shapes, [200., 300.]);
        // At twice its size, to show it is drawn at the width asked for.
        let page = draw(&file, 0, 400).unwrap();
        let size = page.size(0);
        assert_eq!((size.width.0, size.height.0), (400, 200));
        let bytes = page.as_bytes(0).unwrap();
        let bgra = |x: usize, y: usize| bytes[(y * 400 + x) * 4..][..4].to_vec();
        assert_eq!(bgra(50, 150), [255, 0, 0, 255], "the block, at the lower left");
        assert_eq!(bgra(50, 50), [255; 4]);
        assert_eq!(bgra(300, 150), [255; 4]);
        assert!(sizes(b"no pdf").is_none());
        assert!(sizes(&file[..file.len() / 2]).is_none(), "cut off");
    }
}
