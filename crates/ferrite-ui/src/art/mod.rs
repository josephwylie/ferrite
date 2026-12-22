//! The prototype's code-glyph art (`flair()` in
//! `docs/design/look/prototype.html`): rows of code text lit by a field.
//! Animated, the magnet behind New thread, the empty board and the launch
//! screen; still, the washes behind the sidebar, the floats and the veil.
//!
//! The GPU evaluates the field, one instance per cell (`art.metal`), from
//! tables the CPU hashes in double precision (`field`), so a frame is the
//! browser's cell for cell. Where the renderer runs no application shader
//! (DirectX, wgpu), each lit cell is a glyph sprite instead, the field on
//! the CPU: the same picture for more CPU.
//!
//! An animated canvas repaints on the prototype's cadence (`clock`) from a
//! view of its own, never from the view it sits in (`layer`).

mod clock;
pub(crate) mod field;
mod layer;

use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    rc::Rc,
    sync::{Arc, LazyLock, Mutex},
};

use field::{Canvas, Cell, Field, STREAM};
use gpui::{
    font, px, rgb, AtlasTextureId, AtlasTextureKind, AtlasTile, Bounds, ContentMask, CustomShader,
    DevicePixels, Font, FontId, GlyphId, Hsla, Pixels, Point, SharedString, Styled, TextRun,
    Window, WindowId,
};

#[cfg(any(test, feature = "test-support"))]
pub use clock::testing;
pub(crate) use clock::{held, ArtClock, ArtTime};
pub use layer::{begin, magnet, ArtLayer};

use crate::theme::{self, ArtCanvas};

/// A still wash filling its parent: the sheet of code text at the
/// prototype's still moment, under `canvas`'s glyph size and opacity
/// (`theme::ART.nav`, `.pop`, `.palette`, `.menu`, `.veil`). Put it first,
/// so the surface's content paints over it; inset it where the surface's
/// box is not its parent's.
pub fn wash(canvas: ArtCanvas) -> gpui::Canvas<()> {
    gpui::canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            GlyphArt {
                field: Field::Sheet,
                canvas,
                time: field::STILL_TIME,
                zoom: 1.0,
            }
            .paint(bounds, window)
        },
    )
    .absolute()
    .inset_0()
}

/// One canvas of art at a moment: its field, its glyph size and opacity,
/// the field's time in seconds, and how far it is zoomed about its centre
/// (the launch screen pulling it away as it leaves).
#[derive(Clone, Copy, Debug)]
pub(crate) struct GlyphArt {
    pub field: Field,
    pub canvas: ArtCanvas,
    pub time: f64,
    pub zoom: f32,
}

impl GlyphArt {
    /// Paints the art over `bounds`, clipped to them.
    pub fn paint(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        let paint = |window: &mut Window| {
            if !self.paint_shader(bounds, window) {
                self.paint_sprites(bounds, window);
            }
        };
        if self.zoom == 1.0 {
            return window.with_content_mask(Some(ContentMask { bounds }), paint);
        }
        // A CSS `scale` inside a clipping box: the zoom scales the clip with
        // the glyphs, so the clip is the box shrunk by it.
        let centre = bounds.center();
        let clip = window.content_mask().bounds.intersect(&bounds);
        let shrunk = Bounds {
            origin: centre + (clip.origin - centre).map(|at| at / self.zoom),
            size: clip.size.map(|length| length / self.zoom),
        };
        window.with_element_scale(centre, Some(self.zoom), |window| {
            window.with_content_mask(Some(ContentMask { bounds: shrunk }), paint)
        });
    }

    fn grid(&self, bounds: Bounds<Pixels>) -> Canvas {
        Canvas {
            width: f64::from(bounds.size.width),
            height: f64::from(bounds.size.height),
            glyph: f64::from(self.canvas.glyph),
        }
    }

    fn opacity(&self) -> f32 {
        self.canvas.opacity * theme::ART.ink_weight
    }

    /// One `paint_shader` draw per atlas texture the stream's glyphs sit
    /// in. False, having drawn nothing, where the renderer cannot run it.
    fn paint_shader(&self, bounds: Bounds<Pixels>, window: &mut Window) -> bool {
        let font_size = px(self.canvas.glyph);
        let tiles = tiles(window, font_size);
        let grid = self.grid(bounds);
        let (uniforms, data) = shader_inputs(self, grid, window.scale_factor(), &tiles);
        let data = bytes_of(&data);
        let instances = (grid.cols() * grid.rows()) as u32;
        let mut textures: Vec<u32> = tiles
            .iter()
            .filter(|tile| tile[7] > 0.5)
            .map(|tile| tile[6] as u32)
            .collect();
        textures.sort_unstable();
        textures.dedup();
        for texture in textures {
            let uniforms = ArtUniforms {
                texture_index: texture,
                ..uniforms
            };
            let drawn = window.paint_shader(
                bounds,
                &ART_SHADER,
                instances,
                bytes_of(&[uniforms]),
                data.clone(),
                Some(AtlasTextureId {
                    index: texture,
                    kind: AtlasTextureKind::Monochrome,
                }),
            );
            if !drawn {
                return false;
            }
        }
        true
    }

    /// The field on the CPU, one glyph sprite per lit cell, in one layer:
    /// the glyphs of a canvas need no order among themselves, and finding
    /// each one's costs more than painting it.
    fn paint_sprites(&self, bounds: Bounds<Pixels>, window: &mut Window) {
        let font_size = px(self.canvas.glyph);
        let (font_id, glyphs) = stream_glyphs(window, font_size);
        let grid = self.grid(bounds);
        let (cw, ch) = (grid.cell_width(), grid.cell_height());
        let baseline = baseline(grid.glyph);
        let inks: [Hsla; 3] = theme::ART.inks.map(|ink| rgb(ink).into());
        let opacity = self.opacity();
        let cells = self.cells(grid);
        window.paint_layer(bounds, |window| {
            for cell in cells.iter() {
                let origin = Point::new(
                    bounds.origin.x + px((cell.col as f64 * cw) as f32),
                    bounds.origin.y + px((cell.row as f64 * ch + baseline) as f32),
                );
                let color = inks[cell.tone as usize].opacity(cell.alpha as f32 * opacity);
                let _ = window.paint_glyph(origin, font_id, glyphs[cell.glyph], font_size, color);
            }
        });
    }

    /// The lit cells over `grid`. The last few used are kept: a still wash
    /// asks for the same ones every frame.
    fn cells(&self, grid: Canvas) -> Rc<[Cell]> {
        type Key = (Field, Canvas, f64);
        const KEPT: usize = 8;
        thread_local! {
            static MEMO: RefCell<VecDeque<(Key, Rc<[Cell]>)>> = RefCell::default();
        }
        let key = (self.field, grid, self.time);
        MEMO.with_borrow_mut(|memo| {
            let cells = memo
                .iter()
                .position(|(kept, _)| *kept == key)
                .and_then(|at| memo.remove(at))
                .map_or_else(
                    || field::cells(self.field, grid, self.time).collect(),
                    |(_, cells)| cells,
                );
            memo.push_front((key, cells.clone()));
            memo.truncate(KEPT);
            cells
        })
    }
}

fn art_font() -> Font {
    Font {
        weight: theme::W_LABEL,
        ..font(theme::FONT_CODE)
    }
}

/// Chrome's distance from `textBaseline = "top"` to the alphabetic baseline
/// for the art's face at its sizes (measured with `measureText`).
fn baseline(glyph: f64) -> f64 {
    match glyph as u32 {
        8 => 6.1875,
        9 => 6.953125,
        10 => 7.734375,
        _ => (glyph * 0.7734375 * 64.).floor() / 64.,
    }
}

/// The stream's glyph ids in the art's face, one per character, shaped one
/// character at a time as the canvas draws them (no ligatures).
fn stream_glyphs(window: &mut Window, font_size: Pixels) -> (FontId, Vec<GlyphId>) {
    thread_local! {
        static GLYPHS: RefCell<HashMap<u32, (FontId, Vec<GlyphId>)>> = RefCell::default();
    }
    let key = f32::from(font_size).to_bits();
    if let Some(found) = GLYPHS.with(|glyphs| glyphs.borrow().get(&key).cloned()) {
        return found;
    }
    let font = art_font();
    let font_id = window.text_system().resolve_font(&font);
    let glyphs: Vec<GlyphId> = STREAM
        .chars()
        .map(|ch| {
            let text = SharedString::from(ch.to_string());
            let run = TextRun {
                len: text.len(),
                font: font.clone(),
                color: Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = window
                .text_system()
                .shape_line(text, font_size, &[run], None);
            line.runs[0].glyphs[0].id
        })
        .collect();
    GLYPHS.with(|cache| cache.borrow_mut().insert(key, (font_id, glyphs.clone())));
    (font_id, glyphs)
}

static ART_SHADER: CustomShader = CustomShader {
    label: "glyph_art",
    msl: include_str!("art.metal"),
    vertex_function: "art_vertex",
    fragment_function: "art_fragment",
};

/// The uniforms `art.metal` reads (`ArtUniforms`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct ArtUniforms {
    cols: u32,
    rows: u32,
    stream_len: u32,
    field: u32,
    clear: u32,
    reveal: u32,
    texture_index: u32,
    flicker_width: u32,
    tiles_at: u32,
    rows_at: u32,
    cols_at: u32,
    flicker_at: u32,
    lattice_at: u32,
    lattice_width: u32,
    pad0: u32,
    pad1: u32,
    scale: f32,
    cell_w: f32,
    cell_h: f32,
    width: f32,
    height: f32,
    t: f32,
    cy: f32,
    age: f32,
    opacity: f32,
    baseline: f32,
    pad2: f32,
    pad3: f32,
    inks: [[f32; 4]; 3],
}

/// The hashed tables for one grid and moment: per row (offset, hot,
/// flicker row), per column (flicker column), the flicker hashes and the
/// sheet's noise lattice. Memoized: they change only with the grid and
/// when the flicker re-rolls (every 1.67s).
fn tables(grid: Canvas, field: Field, t: f64) -> Arc<Vec<f32>> {
    type Key = (usize, usize, u64, i64, bool);
    static MEMO: LazyLock<Mutex<HashMap<Key, Arc<Vec<f32>>>>> = LazyLock::new(Default::default);
    let sheet = matches!(field, Field::Sheet);
    let j0 = if sheet { 0. } else { (t * 0.6).floor() };
    let key = (
        grid.cols(),
        grid.rows(),
        grid.glyph.to_bits(),
        j0 as i64,
        sheet,
    );
    let mut memo = MEMO.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(tables) = memo.get(&key) {
        return tables.clone();
    }
    let (cw, ch) = (grid.cell_width(), grid.cell_height());
    let mut data = Vec::new();
    let mut flicker_rows = 0usize;
    for row in 0..grid.rows() {
        let j = (row as f64 * ch / 12.).floor() as usize;
        flicker_rows = flicker_rows.max(j + 1);
        data.extend([
            field::row_offset(row) as f32,
            field::row_hot(row) as u32 as f32,
            j as f32,
            0.,
        ]);
    }
    let mut flicker_cols = 0usize;
    for col in 0..grid.cols() {
        let i = (col as f64 * cw / 7.).floor() as usize;
        flicker_cols = flicker_cols.max(i + 1);
        data.push(i as f32);
    }
    data.extend(field::hash_table(flicker_cols, j0, flicker_rows));
    if sheet {
        let (width, height) = lattice_size(grid);
        data.extend(field::hash_table(width, 0., height));
    }
    let tables = Arc::new(data);
    if memo.len() > 32 {
        memo.clear();
    }
    memo.insert(key, tables.clone());
    tables
}

fn lattice_size(grid: Canvas) -> (usize, usize) {
    (
        (grid.width / 9.).ceil() as usize + 5,
        (grid.height / 7.).ceil() as usize + 9,
    )
}

/// A stream glyph's tile at one quarter-pixel offset: atlas x, y, width,
/// height, raster x, y, texture index, and whether it has ink.
type Tile = [f32; 8];

/// Every stream glyph's tile at every quarter-pixel offset, in `window`'s
/// atlas at its scale.
fn tiles(window: &mut Window, font_size: Pixels) -> Vec<Tile> {
    type Key = (WindowId, u32, u32);
    thread_local! {
        static TILES: RefCell<HashMap<Key, Vec<Tile>>> = RefCell::default();
    }
    let key = (
        window.window_handle().window_id(),
        f32::from(font_size).to_bits(),
        window.scale_factor().to_bits(),
    );
    if let Some(tiles) = TILES.with(|tiles| tiles.borrow().get(&key).cloned()) {
        return tiles;
    }
    let (font_id, glyphs) = stream_glyphs(window, font_size);
    let mut tiles = Vec::with_capacity(glyphs.len() * 4);
    for glyph in glyphs {
        for variant in 0..4u8 {
            let tile = window
                .rasterized_glyph(font_id, glyph, font_size, variant)
                .ok()
                .flatten();
            tiles.push(match tile {
                Some((tile, origin)) => tile_entry(&tile, origin),
                None => [0.; 8],
            });
        }
    }
    TILES.with(|cache| cache.borrow_mut().insert(key, tiles.clone()));
    tiles
}

fn tile_entry(tile: &AtlasTile, origin: Point<DevicePixels>) -> Tile {
    [
        tile.bounds.origin.x.0 as f32,
        tile.bounds.origin.y.0 as f32,
        tile.bounds.size.width.0 as f32,
        tile.bounds.size.height.0 as f32,
        origin.x.0 as f32,
        origin.y.0 as f32,
        tile.texture_id.index as f32,
        1.,
    ]
}

/// The uniforms and data for one draw of `art` over `grid`, with the
/// tiles given.
fn shader_inputs(
    art: &GlyphArt,
    grid: Canvas,
    scale: f32,
    tiles: &[Tile],
) -> (ArtUniforms, Vec<f32>) {
    let tables = tables(grid, art.field, art.time);
    let rows_at = tiles.len() * 8;
    let cols_at = rows_at + grid.rows() * 4;
    let flicker_at = cols_at + grid.cols();
    let flicker_width = tables[grid.rows() * 4..]
        .iter()
        .take(grid.cols())
        .fold(0f32, |max, &i| max.max(i)) as usize
        + 1;
    let flicker_rows = (0..grid.rows())
        .map(|row| tables[row * 4 + 2] as usize)
        .max()
        .unwrap_or(0)
        + 1;
    let lattice_at = flicker_at + flicker_width * flicker_rows;
    let mut data = Vec::with_capacity(lattice_at + tables.len());
    for tile in tiles {
        data.extend_from_slice(tile);
    }
    data.extend_from_slice(&tables);

    let (field, clear, reveal, cy, age) = match art.field {
        Field::Magnet { cy, clear, reveal } => (
            0,
            match clear {
                field::Clear::Composer => 0,
                field::Clear::Wordmark => 1,
            },
            reveal.is_some() as u32,
            cy,
            reveal.unwrap_or(0.),
        ),
        Field::Sheet => (1, 0, 0, 0., 0.),
    };
    let inks = theme::ART.inks.map(|ink| {
        let rgba: gpui::Rgba = rgb(ink);
        [rgba.r, rgba.g, rgba.b, 1.]
    });
    let uniforms = ArtUniforms {
        cols: grid.cols() as u32,
        rows: grid.rows() as u32,
        stream_len: STREAM.len() as u32,
        field,
        clear,
        reveal,
        texture_index: 0,
        flicker_width: flicker_width as u32,
        tiles_at: 0,
        rows_at: rows_at as u32,
        cols_at: cols_at as u32,
        flicker_at: flicker_at as u32,
        lattice_at: lattice_at as u32,
        lattice_width: lattice_size(grid).0 as u32,
        scale,
        cell_w: grid.cell_width() as f32,
        cell_h: grid.cell_height() as f32,
        width: grid.width as f32,
        height: grid.height as f32,
        t: art.time as f32,
        cy: cy as f32,
        age: age as f32,
        opacity: art.opacity(),
        baseline: baseline(grid.glyph) as f32,
        inks,
        ..Default::default()
    };
    (uniforms, data)
}

fn bytes_of<T: Copy>(values: &[T]) -> Arc<[u8]> {
    let len = std::mem::size_of_val(values);
    // Safety: plain-old-data structs and floats, read as bytes.
    unsafe { std::slice::from_raw_parts(values.as_ptr() as *const u8, len) }.into()
}
