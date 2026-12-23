use super::*;
use ferrite_core::browser_annotations::{Ink, Point};
use image::Rgba;

const GROUND: Rgba<u8> = Rgba([20, 40, 60, 255]);

fn image(name: &str, width: u32, height: u32) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ferrite-flatten-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    let image = DynamicImage::ImageRgba8(RgbaImage::from_pixel(width, height, GROUND));
    match ImageFormat::from_path(&path).unwrap() {
        ImageFormat::Jpeg => image.into_rgb8().save(&path),
        _ => image.save(&path),
    }
    .unwrap();
    path
}

fn red(width: f64) -> Ink {
    Ink {
        color: "#ff0000".into(),
        width,
    }
}

fn marked(file: &Path, drawings: &[Drawing]) -> (RgbaImage, &'static str) {
    marked_at(file, drawings, |words, size| words.len() as f64 * size * 0.6)
}

fn marked_at(file: &Path, drawings: &[Drawing], width: impl Fn(&str, f64) -> f64) -> (RgbaImage, &'static str) {
    let (bytes, extension) = flatten(file, drawings, width).unwrap();
    (image::load_from_memory(&bytes).unwrap().into_rgba8(), extension)
}

fn is_red(pixel: &Rgba<u8>) -> bool {
    pixel[0] > 200 && pixel[1] < 60 && pixel[2] < 60
}

/// The marks land where they were drawn and every other pixel stands, past
/// the rasterizer's own limit and across its tiles.
#[test]
fn marks_land_on_a_large_image_at_its_own_size() {
    let file = image("large.png", 9000, 300);
    let line = Drawing::Line {
        from: Point { x: 100., y: 150. },
        to: Point { x: 8900., y: 150. },
        ink: red(20.),
    };
    let (sent, extension) = marked(&file, &[line]);
    assert_eq!((sent.dimensions(), extension), ((9000, 300), "png"));
    for x in [101, 4095, 4096, 8191, 8192, 8899] {
        assert!(is_red(sent.get_pixel(x, 150)), "at {x}");
        assert_eq!(sent.get_pixel(x, 170), &GROUND, "under it at {x}");
    }
    assert_eq!(sent.get_pixel(50, 150), &GROUND);
}

/// An icon is enlarged by a whole factor, so its marks have pixels to be in.
#[test]
fn a_tiny_image_is_enlarged_whole_to_carry_marks() {
    let file = image("tiny.png", 24, 12);
    let shown = picture(&file).unwrap();
    assert_eq!((shown.width, shown.height), (648., 324.));
    let step = Drawing::Step {
        at: Point { x: 300., y: 100. },
        number: 8,
        ink: red(3.),
    };
    let (sent, _) = marked(&file, &[step]);
    assert_eq!(sent.dimensions(), (648, 324));
    assert!(sent.pixels().any(is_red), "the number is on it");
}

/// A label is drawn in its colour, right of and under where it was put, and
/// markup in it is words.
#[test]
fn a_label_is_in_the_pixels() {
    let file = image("label.png", 1200, 800);
    let label = Drawing::Text {
        at: Point { x: 400., y: 300. },
        text: "a < b & c".into(),
        ink: red(3.),
    };
    let (sent, _) = marked(&file, &[label]);
    let inked: Vec<_> = sent
        .enumerate_pixels()
        .filter(|(_, _, pixel)| is_red(pixel))
        .map(|(x, y, _)| (x, y))
        .collect();
    assert!(inked.len() > 50, "{} pixels", inked.len());
    assert!(inked
        .iter()
        .all(|(x, y)| (400..500).contains(x) && (300..320).contains(y)));
}

/// However wide this renderer's own faces are, a line ends where it did on
/// the sheet.
#[test]
fn a_label_is_as_wide_as_it_was_on_the_sheet() {
    let file = image("wide.png", 1200, 800);
    let label = Drawing::Text {
        at: Point { x: 400., y: 300. },
        text: "wwwwwwww".into(),
        ink: red(3.),
    };
    for width in [70., 200.] {
        let (sent, _) = marked_at(&file, &[label.clone()], |_, _| width);
        let end = sent.enumerate_pixels().filter(|(_, _, pixel)| is_red(pixel)).map(|(x, ..)| x).max().unwrap();
        assert!((f64::from(end) - 400. - width).abs() < 5., "{end} for {width}");
    }
}

#[test]
fn a_labels_second_line_stands_under_its_first() {
    let file = image("lines.png", 1200, 800);
    let label = Drawing::Text {
        at: Point { x: 400., y: 300. },
        text: "one\ntwo".into(),
        ink: red(3.),
    };
    let (sent, _) = marked(&file, &[label]);
    let inked = |rows: std::ops::Range<u32>| {
        rows.flat_map(|y| (400..440).map(move |x| (x, y)))
            .filter(|(x, y)| is_red(sent.get_pixel(*x, *y)))
            .count()
    };
    assert!(inked(300..319) > 20, "{}", inked(300..319));
    assert!(inked(319..339) > 20, "{}", inked(319..339));
}

#[test]
fn a_jpeg_stays_a_jpeg() {
    let file = image("photo.jpg", 800, 600);
    let line = Drawing::Line {
        from: Point { x: 100., y: 100. },
        to: Point { x: 700., y: 100. },
        ink: red(12.),
    };
    let (sent, extension) = marked(&file, &[line]);
    assert_eq!(extension, "jpg");
    assert!(sent.get_pixel(400, 100)[0] > 200);
    assert!(drawable(Path::new("a.JPEG")) && !drawable(Path::new("a.svg")));
}

/// A phone's photo, stored on its side, is drawn on and sent upright.
#[test]
fn a_photo_on_its_side_is_sent_upright() {
    let file = image("side.jpg", 800, 600);
    let mut bytes = std::fs::read(&file).unwrap();
    // An EXIF block that says "rotate by 90 degrees", after the start marker.
    let exif = b"\xff\xe1\x00\x22Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
    bytes.splice(2..2, exif.iter().copied());
    std::fs::write(&file, bytes).unwrap();
    let shown = picture(&file).unwrap();
    assert_eq!((shown.width, shown.height), (600., 800.));
    let line = Drawing::Line {
        from: Point { x: 100., y: 700. },
        to: Point { x: 500., y: 700. },
        ink: red(12.),
    };
    let (sent, _) = marked(&file, &[line]);
    assert_eq!(sent.dimensions(), (600, 800));
    assert!(sent.get_pixel(300, 700)[0] > 200);
}
