//! The marks on an image, put into its pixels: what an agent is sent.
use super::{color, outline, words, LABEL_LINE, LABEL_SIZE};
use ferrite_core::browser_annotations::Drawing;
use ferrite_ui::theme;
use gpui::{AssetSource, SharedString, SvgRenderer};
use image::{imageops, metadata::Orientation, DynamicImage, ImageDecoder, ImageFormat, RgbaImage};
use std::{
    borrow::Cow,
    fmt::Write as _,
    io::{self, Cursor},
    path::Path,
    sync::{Arc, LazyLock},
};

/// The least an image's longer side is as it is sent: a smaller one is
/// enlarged by a whole factor, or no mark on it could be read.
const LEAST: u32 = 640;
/// The longer side, in pixels, a CSS pixel of ink is one pixel of.
const PLAIN: f64 = 1200.;
/// The marks are drawn a tile at a time: the rasterizer takes 8192 a side.
const TILE: u32 = 4096;
/// Where a line of Inter stands in its line box, in text sizes.
const BASELINE: f64 = 0.964;

const JPEG_QUALITY: u8 = 95;

/// The formats an image is drawn on in: those `image` reads here.
const FORMATS: [ImageFormat; 5] = [
    ImageFormat::Png,
    ImageFormat::Jpeg,
    ImageFormat::Gif,
    ImageFormat::WebP,
    ImageFormat::Bmp,
];

/// Whether `path` is an image marks can be put into.
pub fn drawable(path: &Path) -> bool {
    ImageFormat::from_path(path).is_ok_and(|format| FORMATS.contains(&format))
}

/// How many times larger an image `width` by `height` is sent.
fn enlarged(width: u32, height: u32) -> u32 {
    LEAST.div_ceil(width.max(height).max(1)).max(1)
}

/// The image at `file` as a board shows it: its marks are in the pixels it
/// is sent in.
pub fn picture(file: &Path) -> io::Result<super::Picture> {
    let mut decoder = reader(file)?.into_decoder().map_err(io::Error::other)?;
    let (mut width, mut height) = decoder.dimensions();
    if turned(decoder.orientation().map_err(io::Error::other)?) {
        std::mem::swap(&mut width, &mut height);
    }
    let larger = enlarged(width, height);
    let (width, height) = (width * larger, height * larger);
    Ok(super::Picture {
        file: file.to_path_buf(),
        width: width.into(),
        height: height.into(),
        unit: unit(width, height),
        highlight: None,
    })
}

/// Whether a photo's width and height change places to show it upright, as
/// gpui does and as it is sent.
fn turned(orientation: Orientation) -> bool {
    matches!(
        orientation,
        Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH
    )
}

fn unit(width: u32, height: u32) -> f64 {
    f64::from(width.max(height)) / PLAIN
}

fn reader(file: &Path) -> io::Result<image::ImageReader<io::BufReader<std::fs::File>>> {
    image::ImageReader::open(file)?.with_guessed_format()
}

/// The bytes of the image at `file` with `drawings` in its pixels, and
/// their extension: a JPEG stays one, anything else is a PNG. A label's line
/// is as wide as `width` says of it at a text size: the renderer here falls
/// back to other faces than the window for what Inter lacks.
pub fn flatten(
    file: &Path,
    drawings: &[Drawing],
    width: impl Fn(&str, f64) -> f64,
) -> io::Result<(Vec<u8>, &'static str)> {
    let reader = reader(file)?;
    let jpeg = reader.format() == Some(ImageFormat::Jpeg);
    let mut decoder = reader.into_decoder().map_err(io::Error::other)?;
    let orientation = decoder.orientation().map_err(io::Error::other)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(io::Error::other)?;
    image.apply_orientation(orientation);
    let mut image = image.into_rgba8();
    let larger = enlarged(image.width(), image.height());
    if larger > 1 {
        let (width, height) = (image.width() * larger, image.height() * larger);
        image = imageops::resize(&image, width, height, imageops::FilterType::Nearest);
    }
    ink(&mut image, drawings, width)?;
    let mut bytes = Cursor::new(Vec::new());
    if jpeg {
        let image = DynamicImage::ImageRgba8(image).into_rgb8();
        image
            .write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(
                &mut bytes,
                JPEG_QUALITY,
            ))
            .map_err(io::Error::other)?;
        return Ok((bytes.into_inner(), "jpg"));
    }
    image
        .write_to(&mut bytes, ImageFormat::Png)
        .map_err(io::Error::other)?;
    Ok((bytes.into_inner(), "png"))
}

fn ink(image: &mut RgbaImage, drawings: &[Drawing], width: impl Fn(&str, f64) -> f64) -> io::Result<()> {
    let marks = marks(drawings, unit(image.width(), image.height()), width);
    for top in (0..image.height()).step_by(TILE as usize) {
        for left in (0..image.width()).step_by(TILE as usize) {
            let width = TILE.min(image.width() - left);
            let height = TILE.min(image.height() - top);
            let svg = format!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="{left} {top} {width} {height}">{marks}</svg>"#
            );
            let tile = RENDERER
                .render_single_frame(svg.as_bytes(), 1.)
                .map_err(io::Error::other)?;
            let pixels = tile.as_bytes(0).unwrap_or_default().chunks_exact(4);
            for (at, over) in pixels.enumerate() {
                if over[3] > 0 {
                    let at = at as u32;
                    let pixel = image.get_pixel_mut(left + at % width, top + at / width);
                    // The renderer's pixels are BGRA.
                    image::Pixel::blend(pixel, &image::Rgba([over[2], over[1], over[0], over[3]]));
                }
            }
        }
    }
    Ok(())
}

/// `drawings` as SVG, in the picture's own space.
fn marks(drawings: &[Drawing], unit: f64, width: impl Fn(&str, f64) -> f64) -> String {
    let mut svg = String::new();
    for drawing in drawings {
        if let Some((points, ink)) = outline(drawing, unit) {
            let points: String = points
                .iter()
                .map(|point| format!("{:.2},{:.2} ", point.x, point.y))
                .collect();
            let _ = write!(
                svg,
                r##"<polyline points="{}" fill="none" stroke="#{:06x}" stroke-width="{:.2}"/>"##,
                points.trim_end(),
                color(ink),
                ink.width,
            );
        }
        if let Some((at, words, ink)) = words(drawing) {
            let size = LABEL_SIZE * unit;
            for (line, words) in words.lines().enumerate() {
                let _ = write!(
                    svg,
                    r##"<text x="{:.2}" y="{:.2}" font-family="{}" font-weight="500" font-size="{size:.2}" textLength="{:.2}" fill="#{:06x}">{}</text>"##,
                    at.x,
                    at.y + (BASELINE + line as f64 * LABEL_LINE) * size,
                    theme::FONT_UI,
                    width(words, size),
                    color(&ink),
                    escaped(words),
                );
            }
        }
    }
    svg
}

fn escaped(words: &str) -> String {
    words
        .chars()
        .filter(|ch| !ch.is_control())
        .collect::<String>()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
}

/// gpui's renderer over the faces this app bundles, so a label is sent in
/// the face it was typed in.
static RENDERER: LazyLock<SvgRenderer> = LazyLock::new(|| SvgRenderer::new(Arc::new(LabelFace)));

struct LabelFace;

impl AssetSource for LabelFace {
    /// Inter Medium, for each of the faces the renderer asks its source for.
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        Ok(path
            .ends_with(".ttf")
            .then_some(Cow::Borrowed(ferrite_ui::UI_FACES[2])))
    }

    fn list(&self, _: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

#[cfg(test)]
mod tests;
