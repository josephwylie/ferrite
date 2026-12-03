//! The prototype's art field (`flair()` in `docs/design/look/prototype.html`),
//! in f64 as the browser computes it: the hash is `fract(sin(..) * 43758.5453)`,
//! which only double precision reproduces, so every hashed value the GPU
//! needs comes from here as a table.

/// The glyphs, read cyclically along each row.
pub const STREAM: &str =
    "ferrite.thread.worktree.agent.async.await.diff.const.let.return.build.commit.branch.<>/{}[]=+:;@";

/// The prototype's still washes paint once at this time.
pub const STILL_TIME: f64 = 7.0;

pub fn hash(x: f64, y: f64) -> f64 {
    let n = (x * 127.1 + y * 311.7).sin() * 43758.5453;
    n - n.floor()
}

/// Smoothstep from `a` to `b`; falling when `a > b`.
pub fn smooth(a: f64, b: f64, x: f64) -> f64 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Which ink a stream glyph takes on a hot row: 1 for `ferrite`, 2 for
/// `build.commit.`, 0 for the rest.
pub fn tone(k: usize) -> u32 {
    if k < 7 {
        1
    } else if (64..77).contains(&k) {
        2
    } else {
        0
    }
}

/// What the magnet leaves clear around its centre.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Clear {
    /// A 660 x 148 box 6px above the centre, then a 6px gap and a 26px ramp:
    /// the composer on New thread and the empty board.
    Composer,
    /// An ellipse around the wordmark on the launch screen.
    Wordmark,
}

impl Clear {
    pub fn at(self, dx: f64, dy: f64) -> f64 {
        match self {
            Clear::Composer => {
                let outside = (dx.abs() - 330.0)
                    .max(0.0)
                    .hypot(((dy + 6.0).abs() - 74.0).max(0.0));
                smooth(0.0, 1.0, (outside - 6.0) / 26.0)
            }
            Clear::Wordmark => smooth(0.0, 1.0, ((dx * 0.5).hypot(dy) - 90.0) / 50.0),
        }
    }
}

/// The field a canvas paints.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Field {
    /// One point dipole: thin loops leave the centre, run off the edges and
    /// come back. `cy` is the centre's height in the canvas; `reveal` is the
    /// launch screen's growing front (seconds since the canvas first painted).
    Magnet {
        cy: f64,
        clear: Clear,
        reveal: Option<f64>,
    },
    /// No shape: a sheet of code text in soft drifts, worn through in places.
    Sheet,
}

impl Field {
    /// The magnet behind New thread and the empty board (`field`), in a
    /// canvas `height` tall in a window `viewport` tall: centred 8vh above
    /// the canvas's middle, where the Composer sits, its rings clear of it.
    pub fn composer(height: f64, viewport: f64) -> Self {
        Field::Magnet {
            cy: (height - 0.08 * viewport) * 0.5,
            clear: Clear::Composer,
            reveal: None,
        }
    }

    /// The launch screen's magnet (`boot`), clear of the wordmark, its
    /// front grown for `age` seconds; `None` draws it whole.
    pub fn launch(height: f64, age: Option<f64>) -> Self {
        Field::Magnet {
            cy: height * 0.5,
            clear: Clear::Wordmark,
            reveal: age,
        }
    }
}

/// A canvas in CSS pixels and its glyph size (`data-s`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Canvas {
    pub width: f64,
    pub height: f64,
    pub glyph: f64,
}

impl Canvas {
    pub fn cell_width(&self) -> f64 {
        self.glyph * 0.66
    }

    pub fn cell_height(&self) -> f64 {
        self.glyph * 1.2
    }

    pub fn cols(&self) -> usize {
        (self.width / self.cell_width()).ceil() as usize
    }

    pub fn rows(&self) -> usize {
        ((self.height / self.cell_height() + 0.2).floor() as usize).max(1)
    }
}

/// The magnet at `(x, y)`: its brightness and its field-line label `c`.
pub fn magnet(x: f64, y: f64, canvas: Canvas, t: f64, cy: f64, clear: Clear) -> (f64, f64) {
    let w = canvas.width;
    let dx = x - w * 0.5;
    let y0 = y - cy;
    let dy = y0 * 0.78;
    let r = dx.hypot(dy) + 1.0;
    let c = r * r * r / (dx * dx + 40.0);
    let g = w * 0.17;
    let dx2 = dx.abs() + 7.0;
    let c2 = (dx2 * dx2 + dy * dy).powf(1.5) / (dx2 * dx2 + 40.0);
    let line = (0.5 + 0.5 * (c / g * 6.283 - t * 0.35).cos()).powi(9)
        * smooth(0.42, 0.2, (c2 - c).abs() / g);
    let flicker = 0.75 + 0.25 * hash((x / 7.0).floor(), (y / 12.0).floor() + (t * 0.6).floor());
    let a = (line * smooth(2.4, 0.1, c / w) * clear.at(dx, y0) * 1.15).min(1.0) * flicker;
    (a, c)
}

fn noise(fx: f64, fy: f64) -> f64 {
    let (ix, iy) = (fx.floor(), fy.floor());
    let (u, v) = (fx - ix, fy - iy);
    let (a, b) = (u * u * (3.0 - 2.0 * u), v * v * (3.0 - 2.0 * v));
    (hash(ix, iy) * (1.0 - a) + hash(ix + 1.0, iy) * a) * (1.0 - b)
        + (hash(ix, iy + 1.0) * (1.0 - a) + hash(ix + 1.0, iy + 1.0) * a) * b
}

pub fn sheet(x: f64, y: f64, t: f64) -> f64 {
    let drift =
        noise(x / 90.0 + t * 0.02, y / 70.0) * 0.65 + noise(x / 34.0 + 5.0, y / 26.0 + 2.0) * 0.35;
    let worn =
        noise(x / 22.0 + 9.0, y / 15.0 + 4.0) * 0.7 + noise(x / 9.0 + 2.0, y / 7.0 + 6.0) * 0.3;
    (0.18 + 0.82 * smooth(0.25, 0.8, drift)) * smooth(0.3, 0.48, worn)
}

/// The brightness of the cell whose top-left is `(x, y)`.
pub fn brightness(field: Field, x: f64, y: f64, canvas: Canvas, t: f64) -> f64 {
    match field {
        Field::Magnet { cy, clear, reveal } => {
            let (a, c) = magnet(x, y, canvas, t, cy, clear);
            match reveal {
                Some(age) => a * smooth(0.0, 1.0, (age * canvas.width * 0.6 - c * 0.6) / 140.0),
                None => a,
            }
        }
        Field::Sheet => sheet(x, y, t),
    }
}

/// Where row `y` starts in the stream.
pub fn row_offset(y: usize) -> usize {
    (hash(y as f64, 9.0) * STREAM.len() as f64).floor() as usize
}

/// Whether row `y` may carry colour.
pub fn row_hot(y: usize) -> bool {
    hash(y as f64, 4.0) < 0.34
}

/// One glyph to paint: its cell, stream index, ink and alpha (before the
/// canvas's own opacity).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cell {
    pub col: usize,
    pub row: usize,
    pub glyph: usize,
    pub tone: u32,
    pub alpha: f64,
}

/// Every cell bright enough to paint, as the prototype's `paint` walks them.
pub fn cells(field: Field, canvas: Canvas, t: f64) -> impl Iterator<Item = Cell> {
    let (cw, ch) = (canvas.cell_width(), canvas.cell_height());
    let len = STREAM.len();
    (0..canvas.rows()).flat_map(move |row| {
        let off = row_offset(row);
        let hot = row_hot(row);
        (0..canvas.cols()).filter_map(move |col| {
            let a = brightness(field, col as f64 * cw, row as f64 * ch, canvas, t);
            if a < 0.05 {
                return None;
            }
            let glyph = (col + off) % len;
            let tone = if hot && a > 0.3 { tone(glyph) } else { 0 };
            let b = a.powf(0.75);
            let alpha = if tone != 0 { (b * 1.2).min(1.0) } else { b };
            Some(Cell {
                col,
                row,
                glyph,
                tone,
                alpha,
            })
        })
    })
}

/// `hash(i, j0 + j)` for `i` in `0..width`, `j` in `0..height`, row-major by `j`.
pub fn hash_table(width: usize, j0: f64, height: usize) -> Vec<f32> {
    let mut table = Vec::with_capacity(width * height);
    for j in 0..height {
        for i in 0..width {
            table.push(hash(i as f64, j0 + j as f64) as f32);
        }
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values the prototype's own JavaScript computes for the same inputs.
    #[test]
    fn the_field_matches_the_prototype() {
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-9, "{a} != {b}");
        close(hash(3., 9.), 0.16847361961117713);
        close(hash(10., 4.), 0.35795153270009905);
        close(sheet(100., 50., 7.), 0.002019497102552756);
        let canvas = Canvas {
            width: 1192.,
            height: 884.,
            glyph: 10.,
        };
        // The New thread pane in the prototype's 1440 x 900 window.
        let field = Field::composer(884., 900.);
        let cw = canvas.cell_width();
        close(
            brightness(field, 3. * cw, 0., canvas, 3.),
            0.5321462107071745,
        );
        close(
            brightness(field, 4. * cw, 0., canvas, 3.),
            0.6089955586424466,
        );
    }
}
