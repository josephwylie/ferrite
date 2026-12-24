use crate::{
    FontId, GlyphId, Pixels, PlatformTextSystem, Point, SharedString, Size, TextWrap, point, px,
};
use collections::FxHashMap;
use parking_lot::{Mutex, RwLock, RwLockUpgradableReadGuard};
use smallvec::SmallVec;
use std::{
    borrow::Borrow,
    hash::{Hash, Hasher},
    ops::Range,
    sync::Arc,
};

use super::LineWrapper;

/// A laid out and styled line of text
#[derive(Clone, Default, Debug)]
pub struct LineLayout {
    /// The font size for this line
    pub font_size: Pixels,
    /// The width of the line
    pub width: Pixels,
    /// The ascent of the line
    pub ascent: Pixels,
    /// The descent of the line
    pub descent: Pixels,
    /// The shaped runs that make up this line
    pub runs: Vec<ShapedRun>,
    /// The length of the line in utf-8 bytes
    pub len: usize,
}

/// A run of text that has been shaped .
#[derive(Debug, Clone)]
pub struct ShapedRun {
    /// The font id for this run
    pub font_id: FontId,
    /// The glyphs that make up this run
    pub glyphs: Vec<ShapedGlyph>,
}

/// A single glyph, ready to paint.
#[derive(Clone, Debug)]
pub struct ShapedGlyph {
    /// The ID for this glyph, as determined by the text system.
    pub id: GlyphId,

    /// The position of this glyph in its containing line.
    pub position: Point<Pixels>,

    /// The index of this glyph in the original text.
    pub index: usize,

    /// Whether this glyph is an emoji
    pub is_emoji: bool,
}

impl LineLayout {
    /// The index for the character at the given x coordinate
    pub fn index_for_x(&self, x: Pixels) -> Option<usize> {
        if x >= self.width {
            None
        } else {
            for run in self.runs.iter().rev() {
                for glyph in run.glyphs.iter().rev() {
                    if glyph.position.x <= x {
                        return Some(glyph.index);
                    }
                }
            }
            Some(0)
        }
    }

    /// closest_index_for_x returns the character boundary closest to the given x coordinate
    /// (e.g. to handle aligning up/down arrow keys)
    pub fn closest_index_for_x(&self, x: Pixels) -> usize {
        let mut prev_index = 0;
        let mut prev_x = px(0.);

        for run in self.runs.iter() {
            for glyph in run.glyphs.iter() {
                if glyph.position.x >= x {
                    if glyph.position.x - x < x - prev_x {
                        return glyph.index;
                    } else {
                        return prev_index;
                    }
                }
                prev_index = glyph.index;
                prev_x = glyph.position.x;
            }
        }

        if self.len == 1 {
            if x > self.width / 2. {
                return 1;
            } else {
                return 0;
            }
        }

        self.len
    }

    /// The byte index of the glyph a wrapped line starts at.
    fn index_at(&self, boundary: &WrapBoundary) -> usize {
        self.runs[boundary.run_ix].glyphs[boundary.glyph_ix].index
    }

    /// The x position of the character at the given index
    pub fn x_for_index(&self, index: usize) -> Pixels {
        for run in &self.runs {
            for glyph in &run.glyphs {
                if glyph.index >= index {
                    return glyph.position.x;
                }
            }
        }
        self.width
    }

    /// The corresponding Font at the given index
    pub fn font_id_for_index(&self, index: usize) -> Option<FontId> {
        for run in &self.runs {
            for glyph in &run.glyphs {
                if glyph.index >= index {
                    return Some(run.font_id);
                }
            }
        }
        None
    }

    /// Split this layout at a byte index, returning `(prefix, suffix)`.
    ///
    /// - `prefix` contains glyphs for bytes `[0, byte_index)` with original positions.
    ///   Its width equals the x-advance up to the split point.
    /// - `suffix` contains glyphs for bytes `[byte_index, len)` with positions
    ///   shifted left so the first glyph starts at x=0, and byte indices rebased to 0.
    /// - `font_size`, `ascent`, and `descent` are copied to both halves.
    pub fn split_at(&self, byte_index: usize) -> (LineLayout, LineLayout) {
        let x_offset = self.x_for_index(byte_index);

        // Partition glyph runs. A single run may contribute glyphs to both halves.
        let mut left_runs = Vec::new();
        let mut right_runs = Vec::new();

        for run in &self.runs {
            let split_pos = run.glyphs.partition_point(|g| g.index < byte_index);

            if split_pos > 0 {
                left_runs.push(ShapedRun {
                    font_id: run.font_id,
                    glyphs: run.glyphs[..split_pos].to_vec(),
                });
            }

            if split_pos < run.glyphs.len() {
                let right_glyphs = run.glyphs[split_pos..]
                    .iter()
                    .map(|g| ShapedGlyph {
                        id: g.id,
                        position: point(g.position.x - x_offset, g.position.y),
                        index: g.index - byte_index,
                        is_emoji: g.is_emoji,
                    })
                    .collect();
                right_runs.push(ShapedRun {
                    font_id: run.font_id,
                    glyphs: right_glyphs,
                });
            }
        }

        let left = LineLayout {
            font_size: self.font_size,
            width: x_offset,
            ascent: self.ascent,
            descent: self.descent,
            runs: left_runs,
            len: byte_index,
        };

        let right = LineLayout {
            font_size: self.font_size,
            width: self.width - x_offset,
            ascent: self.ascent,
            descent: self.descent,
            runs: right_runs,
            len: self.len - byte_index,
        };

        (left, right)
    }

    fn compute_wrap_boundaries(
        &self,
        text: &str,
        pads: &[RunPadding],
        wrap_width: Pixels,
        text_wrap: TextWrap,
        max_lines: Option<usize>,
    ) -> SmallVec<[WrapBoundary; 1]> {
        let mut boundaries = SmallVec::new();
        let mut first_non_whitespace_ix = None;
        let mut last_candidate = None;
        // Ferrite's patch (`TextWrap::Pretty`): the line's break candidate
        // before its last, and the last word of the line before this one.
        let mut candidate_before_last = None;
        let mut last_word_of_line_before = None;
        let mut last_boundary = WrapBoundary {
            run_ix: 0,
            glyph_ix: 0,
            x: px(0.),
        };
        let mut prev_ch = '\0';
        let mut glyphs = self
            .runs
            .iter()
            .enumerate()
            .flat_map(move |(run_ix, run)| {
                run.glyphs.iter().enumerate().map(move |(glyph_ix, glyph)| {
                    let character = text[glyph.index..].chars().next().unwrap();
                    (run_ix, glyph_ix, glyph, character)
                })
            })
            .peekable();

        while let Some((run_ix, glyph_ix, glyph, ch)) = glyphs.next() {
            if ch == '\n' {
                continue;
            }
            let pad = pad_at(pads, glyph.index);
            let boundary = WrapBoundary {
                run_ix,
                glyph_ix,
                x: glyph.position.x - pad.map_or(px(0.), |pad| pad.pad),
            };

            // Here is very similar to `LineWrapper::wrap_line` to determine text wrapping,
            // but there are some differences, so we have to duplicate the code here.
            let is_candidate = if LineWrapper::is_word_char(ch) {
                prev_ch == ' ' && first_non_whitespace_ix.is_some()
            } else {
                ch != ' ' && first_non_whitespace_ix.is_some()
            };
            if is_candidate {
                candidate_before_last = last_candidate.replace(boundary);
            }

            if ch != ' ' && first_non_whitespace_ix.is_none() {
                first_non_whitespace_ix = Some(boundary);
            }

            let next = glyphs.peek().map(|(_, _, glyph, _)| glyph);
            // The room a padded range needs if the line ends inside it. Past
            // its last glyph the next one stands clear of it already.
            let room = pad
                .filter(|pad| next.is_some_and(|next| next.index < pad.range.end))
                .map_or(px(0.), |pad| pad.pad);
            let next_x = next.map_or(self.width, |next| next.position.x);
            let width = next_x + room - last_boundary.x;
            // Ferrite's patch: a space after the line's first word hangs, as
            // in `LineWrapper::wrap_line`, but not one on a padded range's
            // ground.
            let hangs = ch == ' ' && first_non_whitespace_ix.is_some() && pad.is_none();

            if width > wrap_width && boundary > last_boundary && !hangs {
                // When used line_clamp, we should limit the number of lines.
                if let Some(max_lines) = max_lines
                    && boundaries.len() >= max_lines.saturating_sub(1)
                {
                    break;
                }

                last_word_of_line_before = candidate_before_last.take();
                last_boundary = last_candidate.take().unwrap_or(boundary);
                boundaries.push(last_boundary);
            }
            prev_ch = ch;
        }

        // A last line with no break candidate holds one word; it starts on
        // the line before's last word instead, if the two fit.
        if text_wrap == TextWrap::Pretty
            && last_candidate.is_none()
            && let Some(word) = last_word_of_line_before
            && self.width - word.x <= wrap_width
            && let Some(last) = boundaries.last_mut()
        {
            *last = word;
        }

        boundaries
    }
}

/// A line of text that has been wrapped to fit a given width
#[derive(Default, Debug)]
pub struct WrappedLineLayout {
    /// The line layout, pre-wrapping.
    pub unwrapped_layout: Arc<LineLayout>,

    /// The boundaries at which the line was wrapped
    pub wrap_boundaries: SmallVec<[WrapBoundary; 1]>,

    /// The width of the line, if it was wrapped
    pub wrap_width: Option<Pixels>,
}

/// A boundary at which a line was wrapped
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct WrapBoundary {
    /// The index in the run just before the line was wrapped
    pub run_ix: usize,
    /// The index of the glyph just before the line was wrapped
    pub glyph_ix: usize,
    /// Ferrite's patch: where the unwrapped line is cut, the left edge of the
    /// line that starts here. Its first glyph stands there, or a pad past it
    /// in a padded range (`RunPadding`).
    pub x: Pixels,
}

impl WrappedLineLayout {
    /// The length of the underlying text, in utf8 bytes.
    #[allow(clippy::len_without_is_empty)]
    pub fn len(&self) -> usize {
        self.unwrapped_layout.len
    }

    /// The width of this line, in pixels, whether or not it was wrapped.
    pub fn width(&self) -> Pixels {
        self.wrap_width
            .unwrap_or(Pixels::MAX)
            .min(self.unwrapped_layout.width)
    }

    /// The size of the whole wrapped text, for the given line_height.
    /// can span multiple lines if there are multiple wrap boundaries.
    pub fn size(&self, line_height: Pixels) -> Size<Pixels> {
        Size {
            width: self.width(),
            height: line_height * (self.wrap_boundaries.len() + 1),
        }
    }

    /// The ascent of a line in this layout
    pub fn ascent(&self) -> Pixels {
        self.unwrapped_layout.ascent
    }

    /// The descent of a line in this layout
    pub fn descent(&self) -> Pixels {
        self.unwrapped_layout.descent
    }

    /// The wrap boundaries in this layout
    pub fn wrap_boundaries(&self) -> &[WrapBoundary] {
        &self.wrap_boundaries
    }

    /// The font size of this layout
    pub fn font_size(&self) -> Pixels {
        self.unwrapped_layout.font_size
    }

    /// The runs in this layout, sans wrapping
    pub fn runs(&self) -> &[ShapedRun] {
        &self.unwrapped_layout.runs
    }

    /// The index corresponding to a given position in this layout for the given line height.
    ///
    /// See also [`Self::closest_index_for_position`].
    pub fn index_for_position(
        &self,
        position: Point<Pixels>,
        line_height: Pixels,
    ) -> Result<usize, usize> {
        self._index_for_position(position, line_height, false)
    }

    /// The closest index to a given position in this layout for the given line height.
    ///
    /// Closest means the character boundary closest to the given position.
    ///
    /// See also [`LineLayout::closest_index_for_x`].
    pub fn closest_index_for_position(
        &self,
        position: Point<Pixels>,
        line_height: Pixels,
    ) -> Result<usize, usize> {
        self._index_for_position(position, line_height, true)
    }

    fn _index_for_position(
        &self,
        mut position: Point<Pixels>,
        line_height: Pixels,
        closest: bool,
    ) -> Result<usize, usize> {
        let wrapped_line_ix = (position.y / line_height) as usize;

        let wrapped_line_start_index;
        let wrapped_line_start_x;
        if wrapped_line_ix > 0 {
            let Some(line_start_boundary) = self.wrap_boundaries.get(wrapped_line_ix - 1) else {
                return Err(0);
            };
            wrapped_line_start_index = self.unwrapped_layout.index_at(line_start_boundary);
            wrapped_line_start_x = line_start_boundary.x;
        } else {
            wrapped_line_start_index = 0;
            wrapped_line_start_x = Pixels::ZERO;
        };

        let wrapped_line_end_index;
        let wrapped_line_end_x;
        if wrapped_line_ix < self.wrap_boundaries.len() {
            let next_wrap_boundary = &self.wrap_boundaries[wrapped_line_ix];
            wrapped_line_end_index = self.unwrapped_layout.index_at(next_wrap_boundary);
            wrapped_line_end_x = next_wrap_boundary.x;
        } else {
            wrapped_line_end_index = self.unwrapped_layout.len;
            wrapped_line_end_x = self.unwrapped_layout.width;
        };

        let mut position_in_unwrapped_line = position;
        position_in_unwrapped_line.x += wrapped_line_start_x;
        if position_in_unwrapped_line.x < wrapped_line_start_x {
            Err(wrapped_line_start_index)
        } else if position_in_unwrapped_line.x >= wrapped_line_end_x {
            Err(wrapped_line_end_index)
        } else {
            let index = if closest {
                self.unwrapped_layout
                    .closest_index_for_x(position_in_unwrapped_line.x)
            } else {
                self.unwrapped_layout
                    .index_for_x(position_in_unwrapped_line.x)
                    .unwrap()
            };
            // The room before a line's first glyph is that glyph's.
            Ok(index.max(wrapped_line_start_index))
        }
    }

    /// Returns the pixel position for the given byte index: where the text
    /// before it ends, so at a wrap the end of the earlier line.
    pub fn position_for_index(&self, index: usize, line_height: Pixels) -> Option<Point<Pixels>> {
        if index > self.len() {
            return None;
        }
        let line = self
            .wrap_boundaries
            .partition_point(|boundary| self.unwrapped_layout.index_at(boundary) < index);
        let x = match self.wrap_boundaries.get(line) {
            Some(next) if self.unwrapped_layout.index_at(next) == index => next.x,
            _ => self.unwrapped_layout.x_for_index(index),
        };
        Some(self.position_on_line(line, x, line_height))
    }

    /// Ferrite's patch: where the glyph at the given byte index is drawn, so
    /// at a wrap on the later line.
    pub fn glyph_position(&self, index: usize, line_height: Pixels) -> Option<Point<Pixels>> {
        if index > self.len() {
            return None;
        }
        let line = self
            .wrap_boundaries
            .partition_point(|boundary| self.unwrapped_layout.index_at(boundary) <= index);
        let x = self.unwrapped_layout.x_for_index(index);
        Some(self.position_on_line(line, x, line_height))
    }

    /// `x` of the unwrapped line, on the wrapped line `line`.
    fn position_on_line(&self, line: usize, x: Pixels, line_height: Pixels) -> Point<Pixels> {
        let start = match line.checked_sub(1) {
            Some(boundary) => self.wrap_boundaries[boundary].x,
            None => px(0.),
        };
        point(x - start, line as f32 * line_height)
    }
}

pub(crate) struct LineLayoutCache {
    previous_frame: Mutex<FrameCache>,
    current_frame: RwLock<FrameCache>,
    platform_text_system: Arc<dyn PlatformTextSystem>,
}

#[derive(Default)]
struct FrameCache {
    lines: FxHashMap<Arc<CacheKey>, Arc<LineLayout>>,
    wrapped_lines: FxHashMap<Arc<CacheKey>, Arc<WrappedLineLayout>>,
    used_lines: Vec<Arc<CacheKey>>,
    used_wrapped_lines: Vec<Arc<CacheKey>>,

    // Content-addressable caches keyed by caller-provided text hash + layout params.
    // These allow cache hits without materializing a contiguous `SharedString`.
    //
    // IMPORTANT: To support allocation-free lookups, we store these maps using a key type
    // (`HashedCacheKeyRef`) that can be computed without building a contiguous `&str`/`SharedString`.
    // On miss, we allocate once and store under an owned `HashedCacheKey`.
    lines_by_hash: FxHashMap<Arc<HashedCacheKey>, Arc<LineLayout>>,
    wrapped_lines_by_hash: FxHashMap<Arc<HashedCacheKey>, Arc<WrappedLineLayout>>,
    used_lines_by_hash: Vec<Arc<HashedCacheKey>>,
    used_wrapped_lines_by_hash: Vec<Arc<HashedCacheKey>>,
}

#[derive(Clone, Default, Debug)]
pub(crate) struct LineLayoutIndex {
    lines_index: usize,
    wrapped_lines_index: usize,
    lines_by_hash_index: usize,
    wrapped_lines_by_hash_index: usize,
}

impl LineLayoutIndex {
    /// Ferrite's patch: this index, inside a subtree reused from `from` to
    /// `to` (each list copied in order), where it now lies.
    pub(crate) fn moved(&self, from: &Self, to: &Self) -> Self {
        let shift = crate::window::shift_index;
        Self {
            lines_index: shift(self.lines_index, from.lines_index, to.lines_index),
            wrapped_lines_index: shift(
                self.wrapped_lines_index,
                from.wrapped_lines_index,
                to.wrapped_lines_index,
            ),
            lines_by_hash_index: shift(
                self.lines_by_hash_index,
                from.lines_by_hash_index,
                to.lines_by_hash_index,
            ),
            wrapped_lines_by_hash_index: shift(
                self.wrapped_lines_by_hash_index,
                from.wrapped_lines_by_hash_index,
                to.wrapped_lines_by_hash_index,
            ),
        }
    }
}

impl LineLayoutCache {
    pub fn new(platform_text_system: Arc<dyn PlatformTextSystem>) -> Self {
        Self {
            previous_frame: Mutex::default(),
            current_frame: RwLock::default(),
            platform_text_system,
        }
    }

    pub fn layout_index(&self) -> LineLayoutIndex {
        let frame = self.current_frame.read();
        LineLayoutIndex {
            lines_index: frame.used_lines.len(),
            wrapped_lines_index: frame.used_wrapped_lines.len(),
            lines_by_hash_index: frame.used_lines_by_hash.len(),
            wrapped_lines_by_hash_index: frame.used_wrapped_lines_by_hash.len(),
        }
    }

    pub fn reuse_layouts(&self, range: Range<LineLayoutIndex>) {
        let mut previous_frame = &mut *self.previous_frame.lock();
        let mut current_frame = &mut *self.current_frame.write();

        for key in &previous_frame.used_lines[range.start.lines_index..range.end.lines_index] {
            if let Some((key, line)) = previous_frame.lines.remove_entry(key) {
                current_frame.lines.insert(key, line);
            }
            current_frame.used_lines.push(key.clone());
        }

        for key in &previous_frame.used_wrapped_lines
            [range.start.wrapped_lines_index..range.end.wrapped_lines_index]
        {
            if let Some((key, line)) = previous_frame.wrapped_lines.remove_entry(key) {
                current_frame.wrapped_lines.insert(key, line);
            }
            current_frame.used_wrapped_lines.push(key.clone());
        }

        for key in &previous_frame.used_lines_by_hash
            [range.start.lines_by_hash_index..range.end.lines_by_hash_index]
        {
            if let Some((key, line)) = previous_frame.lines_by_hash.remove_entry(key) {
                current_frame.lines_by_hash.insert(key, line);
            }
            current_frame.used_lines_by_hash.push(key.clone());
        }

        for key in &previous_frame.used_wrapped_lines_by_hash
            [range.start.wrapped_lines_by_hash_index..range.end.wrapped_lines_by_hash_index]
        {
            if let Some((key, line)) = previous_frame.wrapped_lines_by_hash.remove_entry(key) {
                current_frame.wrapped_lines_by_hash.insert(key, line);
            }
            current_frame.used_wrapped_lines_by_hash.push(key.clone());
        }
    }

    pub fn truncate_layouts(&self, index: LineLayoutIndex) {
        let mut current_frame = &mut *self.current_frame.write();
        current_frame.used_lines.truncate(index.lines_index);
        current_frame
            .used_wrapped_lines
            .truncate(index.wrapped_lines_index);
        current_frame
            .used_lines_by_hash
            .truncate(index.lines_by_hash_index);
        current_frame
            .used_wrapped_lines_by_hash
            .truncate(index.wrapped_lines_by_hash_index);
    }

    pub fn finish_frame(&self) {
        let mut prev_frame = self.previous_frame.lock();
        let mut curr_frame = self.current_frame.write();
        std::mem::swap(&mut *prev_frame, &mut *curr_frame);
        curr_frame.lines.clear();
        curr_frame.wrapped_lines.clear();
        curr_frame.used_lines.clear();
        curr_frame.used_wrapped_lines.clear();

        curr_frame.lines_by_hash.clear();
        curr_frame.wrapped_lines_by_hash.clear();
        curr_frame.used_lines_by_hash.clear();
        curr_frame.used_wrapped_lines_by_hash.clear();
    }

    /// Lay out a line that wraps at `wrap_width`. Ferrite: with room either
    /// side of some ranges (`RunPadding`), breaking as `text_wrap` says.
    pub fn layout_wrapped_line<Text>(
        &self,
        text: Text,
        font_size: Pixels,
        runs: &[FontRun],
        pads: &[RunPadding],
        wrap_width: Option<Pixels>,
        text_wrap: TextWrap,
        max_lines: Option<usize>,
    ) -> Arc<WrappedLineLayout>
    where
        Text: AsRef<str>,
        SharedString: From<Text>,
    {
        let key = &CacheKeyRef {
            text: text.as_ref(),
            font_size,
            runs,
            pads,
            wrap_width,
            text_wrap,
            force_width: None,
        } as &dyn AsCacheKeyRef;

        let current_frame = self.current_frame.upgradable_read();
        if let Some(layout) = current_frame.wrapped_lines.get(key) {
            return layout.clone();
        }

        let previous_frame_entry = self.previous_frame.lock().wrapped_lines.remove_entry(key);
        if let Some((key, layout)) = previous_frame_entry {
            let mut current_frame = RwLockUpgradableReadGuard::upgrade(current_frame);
            current_frame
                .wrapped_lines
                .insert(key.clone(), layout.clone());
            current_frame.used_wrapped_lines.push(key);
            layout
        } else {
            drop(current_frame);
            let text = SharedString::from(text);
            let mut unwrapped_layout =
                self.layout_line_padded::<&SharedString>(&text, font_size, runs, pads, None);
            let mut wrap_boundaries = SmallVec::new();
            if let Some(wrap_width) = wrap_width {
                wrap_boundaries = unwrapped_layout.compute_wrap_boundaries(
                    text.as_ref(),
                    pads,
                    wrap_width,
                    text_wrap,
                    max_lines,
                );
                pad_broken_ranges(&mut unwrapped_layout, pads, &mut wrap_boundaries);
            }
            let layout = Arc::new(WrappedLineLayout {
                unwrapped_layout,
                wrap_boundaries,
                wrap_width,
            });
            let key = Arc::new(CacheKey {
                text,
                font_size,
                runs: SmallVec::from(runs),
                pads: pads.iter().cloned().collect(),
                wrap_width,
                text_wrap,
                force_width: None,
            });

            let mut current_frame = self.current_frame.write();
            current_frame
                .wrapped_lines
                .insert(key.clone(), layout.clone());
            current_frame.used_wrapped_lines.push(key);

            layout
        }
    }

    pub fn layout_line<Text>(
        &self,
        text: Text,
        font_size: Pixels,
        runs: &[FontRun],
        force_width: Option<Pixels>,
    ) -> Arc<LineLayout>
    where
        Text: AsRef<str>,
        SharedString: From<Text>,
    {
        self.layout_line_padded(text, font_size, runs, &[], force_width)
    }

    fn layout_line_padded<Text>(
        &self,
        text: Text,
        font_size: Pixels,
        runs: &[FontRun],
        pads: &[RunPadding],
        force_width: Option<Pixels>,
    ) -> Arc<LineLayout>
    where
        Text: AsRef<str>,
        SharedString: From<Text>,
    {
        let key = &CacheKeyRef {
            text: text.as_ref(),
            font_size,
            runs,
            pads,
            wrap_width: None,
            text_wrap: TextWrap::Greedy,
            force_width,
        } as &dyn AsCacheKeyRef;

        let current_frame = self.current_frame.upgradable_read();
        if let Some(layout) = current_frame.lines.get(key) {
            return layout.clone();
        }

        let mut current_frame = RwLockUpgradableReadGuard::upgrade(current_frame);
        if let Some((key, layout)) = self.previous_frame.lock().lines.remove_entry(key) {
            current_frame.lines.insert(key.clone(), layout.clone());
            current_frame.used_lines.push(key);
            layout
        } else {
            let text = SharedString::from(text);
            let mut layout = self
                .platform_text_system
                .layout_line(&text, font_size, runs);

            if let Some(force_width) = force_width {
                apply_force_width_to_layout(&mut layout, force_width);
            }
            apply_padding_to_layout(&mut layout, pads);

            let key = Arc::new(CacheKey {
                text,
                font_size,
                runs: SmallVec::from(runs),
                pads: pads.iter().cloned().collect(),
                wrap_width: None,
                text_wrap: TextWrap::Greedy,
                force_width,
            });
            let layout = Arc::new(layout);
            current_frame.lines.insert(key.clone(), layout.clone());
            current_frame.used_lines.push(key);
            layout
        }
    }

    /// Try to retrieve a previously-shaped line layout using a caller-provided content hash.
    ///
    /// This is a *non-allocating* cache probe: it does not materialize any text. If the layout
    /// is not already cached in either the current frame or previous frame, returns `None`.
    ///
    /// Contract (caller enforced):
    /// - Same `text_hash` implies identical text content (collision risk accepted by caller).
    /// - `text_len` should be the UTF-8 byte length of the text (helps reduce accidental collisions).
    pub fn try_layout_line_by_hash(
        &self,
        text_hash: u64,
        text_len: usize,
        font_size: Pixels,
        runs: &[FontRun],
        force_width: Option<Pixels>,
    ) -> Option<Arc<LineLayout>> {
        let key_ref = HashedCacheKeyRef {
            text_hash,
            text_len,
            font_size,
            runs,
            wrap_width: None,
            force_width,
        };

        let current_frame = self.current_frame.read();
        if let Some((_, layout)) = current_frame.lines_by_hash.iter().find(|(key, _)| {
            HashedCacheKeyRef {
                text_hash: key.text_hash,
                text_len: key.text_len,
                font_size: key.font_size,
                runs: key.runs.as_slice(),
                wrap_width: key.wrap_width,
                force_width: key.force_width,
            } == key_ref
        }) {
            return Some(layout.clone());
        }

        let previous_frame = self.previous_frame.lock();
        if let Some((_, layout)) = previous_frame.lines_by_hash.iter().find(|(key, _)| {
            HashedCacheKeyRef {
                text_hash: key.text_hash,
                text_len: key.text_len,
                font_size: key.font_size,
                runs: key.runs.as_slice(),
                wrap_width: key.wrap_width,
                force_width: key.force_width,
            } == key_ref
        }) {
            return Some(layout.clone());
        }

        None
    }

    /// Layout a line of text using a caller-provided content hash as the cache key.
    ///
    /// This enables cache hits without materializing a contiguous `SharedString` for `text`.
    /// If the cache misses, `materialize_text` is invoked to produce the `SharedString` for shaping.
    ///
    /// Contract (caller enforced):
    /// - Same `text_hash` implies identical text content (collision risk accepted by caller).
    /// - `text_len` should be the UTF-8 byte length of the text (helps reduce accidental collisions).
    pub fn layout_line_by_hash(
        &self,
        text_hash: u64,
        text_len: usize,
        font_size: Pixels,
        runs: &[FontRun],
        force_width: Option<Pixels>,
        materialize_text: impl FnOnce() -> SharedString,
    ) -> Arc<LineLayout> {
        let key_ref = HashedCacheKeyRef {
            text_hash,
            text_len,
            font_size,
            runs,
            wrap_width: None,
            force_width,
        };

        // Fast path: already cached (no allocation).
        let current_frame = self.current_frame.upgradable_read();
        if let Some((_, layout)) = current_frame.lines_by_hash.iter().find(|(key, _)| {
            HashedCacheKeyRef {
                text_hash: key.text_hash,
                text_len: key.text_len,
                font_size: key.font_size,
                runs: key.runs.as_slice(),
                wrap_width: key.wrap_width,
                force_width: key.force_width,
            } == key_ref
        }) {
            return layout.clone();
        }

        let mut current_frame = RwLockUpgradableReadGuard::upgrade(current_frame);

        // Try to reuse from previous frame without allocating; do a linear scan to find a matching key.
        // (We avoid `drain()` here because it would eagerly move all entries.)
        let mut previous_frame = self.previous_frame.lock();
        if let Some(existing_key) = previous_frame
            .used_lines_by_hash
            .iter()
            .find(|key| {
                HashedCacheKeyRef {
                    text_hash: key.text_hash,
                    text_len: key.text_len,
                    font_size: key.font_size,
                    runs: key.runs.as_slice(),
                    wrap_width: key.wrap_width,
                    force_width: key.force_width,
                } == key_ref
            })
            .cloned()
        {
            if let Some((key, layout)) = previous_frame.lines_by_hash.remove_entry(&existing_key) {
                current_frame
                    .lines_by_hash
                    .insert(key.clone(), layout.clone());
                current_frame.used_lines_by_hash.push(key);
                return layout;
            }
        }

        let text = materialize_text();
        let mut layout = self
            .platform_text_system
            .layout_line(&text, font_size, runs);

        if let Some(force_width) = force_width {
            apply_force_width_to_layout(&mut layout, force_width);
        }

        let key = Arc::new(HashedCacheKey {
            text_hash,
            text_len,
            font_size,
            runs: SmallVec::from(runs),
            wrap_width: None,
            force_width,
        });
        let layout = Arc::new(layout);
        current_frame
            .lines_by_hash
            .insert(key.clone(), layout.clone());
        current_frame.used_lines_by_hash.push(key);
        layout
    }
}

// Combining marks (e.g. Thai vowel signs, Arabic diacritics) are shaped by
// HarfBuzz at the same x position as their base character. The force-width
// loop must not advance the cell counter for these zero-advance glyphs,
// otherwise they get displaced into the next cell. We detect them by checking
// whether shaped x has advanced by at least half a cell beyond the last base.
fn apply_force_width_to_layout(layout: &mut LineLayout, force_width: Pixels) {
    let mut glyph_pos: usize = 0;
    // NEG_INFINITY ensures the first glyph is always classified as a base.
    let mut last_base_shaped_x = px(f32::NEG_INFINITY);
    let mut last_base_actual_x = px(0.);

    for run in layout.runs.iter_mut() {
        for glyph in run.glyphs.iter_mut() {
            let shaped_x = glyph.position.x;

            if shaped_x > last_base_shaped_x + force_width * 0.5 {
                let forced_x = glyph_pos * force_width;
                if (shaped_x - forced_x).abs() > px(1.) {
                    glyph.position.x = forced_x;
                }
                last_base_shaped_x = shaped_x;
                last_base_actual_x = glyph.position.x;
                glyph_pos += 1;
            } else {
                glyph.position.x = last_base_actual_x + (shaped_x - last_base_shaped_x);
            }
        }
    }
}

/// Ferrite: room laid out either side of a byte range of a line, as CSS
/// inline padding is (an inline-code chip's): the range's glyphs move `pad`
/// right, everything after it `2 × pad`, and the line grows by `2 × pad`.
/// Wrapping, hit testing and `x_for_index` all read the moved glyphs; the
/// text itself is unchanged, so a copy never gains a character. A range a
/// wrap breaks has the room at both ends of each of its lines.
#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct RunPadding {
    /// The padded byte range, in the line's text. A line's ranges are in
    /// order and apart.
    pub range: Range<usize>,
    /// The room on each side.
    pub pad: Pixels,
}

/// Move a shaped line's glyphs by its paddings (`RunPadding`).
fn apply_padding_to_layout(layout: &mut LineLayout, pads: &[RunPadding]) {
    let pads: SmallVec<[&RunPadding; 2]> = pads
        .iter()
        .filter(|pad| !pad.range.is_empty() && pad.range.start < layout.len)
        .collect();
    if pads.is_empty() {
        return;
    }
    let shift = |index: usize| {
        pads.iter()
            .map(|pad| {
                let mut shift = px(0.);
                if index >= pad.range.start {
                    shift += pad.pad;
                }
                if index >= pad.range.end {
                    shift += pad.pad;
                }
                shift
            })
            .fold(px(0.), |sum, shift| sum + shift)
    };
    shift_glyphs(layout, shift);
}

/// Move each glyph right by `shift` of its byte index, and the line's end.
fn shift_glyphs(layout: &mut LineLayout, shift: impl Fn(usize) -> Pixels) {
    for run in layout.runs.iter_mut() {
        for glyph in run.glyphs.iter_mut() {
            glyph.position.x += shift(glyph.index);
        }
    }
    layout.width += shift(layout.len);
}

/// The padding whose range holds `index`.
fn pad_at(pads: &[RunPadding], index: usize) -> Option<&RunPadding> {
    let pad = pads.get(pads.partition_point(|pad| pad.range.end <= index))?;
    (pad.range.start <= index).then_some(pad)
}

/// Lay out the room at the wraps that break a padded range: the range's at
/// the end of the one line and at the start of the next.
fn pad_broken_ranges(
    layout: &mut Arc<LineLayout>,
    pads: &[RunPadding],
    boundaries: &mut [WrapBoundary],
) {
    let mut added = px(0.);
    let mut breaks: SmallVec<[(usize, Pixels); 2]> = SmallVec::new();
    for boundary in boundaries {
        let index = layout.index_at(boundary);
        if let Some(pad) = pad_at(pads, index).filter(|pad| pad.range.start < index) {
            added += pad.pad * 2.;
            breaks.push((index, added));
        }
        boundary.x += added;
    }
    if breaks.is_empty() {
        return;
    }
    shift_glyphs(Arc::make_mut(layout), |index| {
        let passed = breaks.partition_point(|(at, _)| *at <= index);
        passed.checked_sub(1).map_or(px(0.), |last| breaks[last].1)
    });
}

/// A run of text with a single font.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
#[expect(missing_docs)]
pub struct FontRun {
    pub len: usize,
    pub font_id: FontId,
}

trait AsCacheKeyRef {
    fn as_cache_key_ref(&self) -> CacheKeyRef<'_>;
}

#[derive(Clone, Debug, Eq)]
struct CacheKey {
    text: SharedString,
    font_size: Pixels,
    runs: SmallVec<[FontRun; 1]>,
    pads: SmallVec<[RunPadding; 1]>,
    wrap_width: Option<Pixels>,
    text_wrap: TextWrap,
    force_width: Option<Pixels>,
}

#[derive(Copy, Clone, PartialEq, Eq, Hash)]
struct CacheKeyRef<'a> {
    text: &'a str,
    font_size: Pixels,
    runs: &'a [FontRun],
    pads: &'a [RunPadding],
    wrap_width: Option<Pixels>,
    text_wrap: TextWrap,
    force_width: Option<Pixels>,
}

#[derive(Clone, Debug)]
struct HashedCacheKey {
    text_hash: u64,
    text_len: usize,
    font_size: Pixels,
    runs: SmallVec<[FontRun; 1]>,
    wrap_width: Option<Pixels>,
    force_width: Option<Pixels>,
}

#[derive(Copy, Clone)]
struct HashedCacheKeyRef<'a> {
    text_hash: u64,
    text_len: usize,
    font_size: Pixels,
    runs: &'a [FontRun],
    wrap_width: Option<Pixels>,
    force_width: Option<Pixels>,
}

impl PartialEq for dyn AsCacheKeyRef + '_ {
    fn eq(&self, other: &dyn AsCacheKeyRef) -> bool {
        self.as_cache_key_ref() == other.as_cache_key_ref()
    }
}

impl PartialEq for HashedCacheKey {
    fn eq(&self, other: &Self) -> bool {
        self.text_hash == other.text_hash
            && self.text_len == other.text_len
            && self.font_size == other.font_size
            && self.runs.as_slice() == other.runs.as_slice()
            && self.wrap_width == other.wrap_width
            && self.force_width == other.force_width
    }
}

impl Eq for HashedCacheKey {}

impl Hash for HashedCacheKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.text_hash.hash(state);
        self.text_len.hash(state);
        self.font_size.hash(state);
        self.runs.as_slice().hash(state);
        self.wrap_width.hash(state);
        self.force_width.hash(state);
    }
}

impl PartialEq for HashedCacheKeyRef<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.text_hash == other.text_hash
            && self.text_len == other.text_len
            && self.font_size == other.font_size
            && self.runs == other.runs
            && self.wrap_width == other.wrap_width
            && self.force_width == other.force_width
    }
}

impl Eq for HashedCacheKeyRef<'_> {}

impl Hash for HashedCacheKeyRef<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.text_hash.hash(state);
        self.text_len.hash(state);
        self.font_size.hash(state);
        self.runs.hash(state);
        self.wrap_width.hash(state);
        self.force_width.hash(state);
    }
}

impl Eq for dyn AsCacheKeyRef + '_ {}

impl Hash for dyn AsCacheKeyRef + '_ {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_cache_key_ref().hash(state)
    }
}

impl AsCacheKeyRef for CacheKey {
    fn as_cache_key_ref(&self) -> CacheKeyRef<'_> {
        CacheKeyRef {
            text: &self.text,
            font_size: self.font_size,
            runs: self.runs.as_slice(),
            pads: self.pads.as_slice(),
            wrap_width: self.wrap_width,
            text_wrap: self.text_wrap,
            force_width: self.force_width,
        }
    }
}

impl PartialEq for CacheKey {
    fn eq(&self, other: &Self) -> bool {
        self.as_cache_key_ref().eq(&other.as_cache_key_ref())
    }
}

impl Hash for CacheKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.as_cache_key_ref().hash(state);
    }
}

impl<'a> Borrow<dyn AsCacheKeyRef + 'a> for Arc<CacheKey> {
    fn borrow(&self) -> &(dyn AsCacheKeyRef + 'a) {
        self.as_ref() as &dyn AsCacheKeyRef
    }
}

impl AsCacheKeyRef for CacheKeyRef<'_> {
    fn as_cache_key_ref(&self) -> CacheKeyRef<'_> {
        *self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GlyphId;

    fn glyph_at(x: f32, index: usize) -> ShapedGlyph {
        ShapedGlyph {
            id: GlyphId(0),
            position: point(px(x), px(0.)),
            index,
            is_emoji: false,
        }
    }

    fn make_layout(glyphs: Vec<ShapedGlyph>) -> LineLayout {
        LineLayout {
            font_size: px(16.),
            width: px(100.),
            ascent: px(12.),
            descent: px(4.),
            runs: vec![ShapedRun {
                font_id: FontId(0),
                glyphs,
            }],
            len: 0,
        }
    }

    fn glyph_x_positions(layout: &LineLayout) -> Vec<f32> {
        layout.runs[0]
            .glyphs
            .iter()
            .map(|g| f32::from(g.position.x))
            .collect()
    }

    #[test]
    fn test_force_width_latin_unchanged() {
        let cell_width = px(8.);
        let mut layout = make_layout(vec![glyph_at(0., 0), glyph_at(8., 1), glyph_at(16., 2)]);

        apply_force_width_to_layout(&mut layout, cell_width);

        let positions = glyph_x_positions(&layout);
        assert_eq!(positions, vec![0., 8., 16.]);
    }

    #[test]
    fn test_force_width_combining_marks_not_advanced() {
        let cell_width = px(8.);
        // Simulates Thai "กี" — base consonant at x=0, combining vowel also at x=0
        let mut layout = make_layout(vec![
            glyph_at(0., 0), // ก (base)
            glyph_at(0., 3), // ี (combining mark, same x)
        ]);

        apply_force_width_to_layout(&mut layout, cell_width);

        let positions = glyph_x_positions(&layout);
        assert_eq!(positions, vec![0., 0.]);
    }

    #[test]
    fn test_force_width_base_after_combining_mark() {
        let cell_width = px(8.);
        let mut layout = make_layout(vec![glyph_at(0., 0), glyph_at(0., 3), glyph_at(8., 6)]);

        apply_force_width_to_layout(&mut layout, cell_width);

        let positions = glyph_x_positions(&layout);
        assert_eq!(positions, vec![0., 0., 8.]);
    }

    #[test]
    fn test_force_width_multiple_combining_marks() {
        let cell_width = px(8.);
        // Simulates "ก้" — base + vowel + tone mark (two combining marks stacked)
        let mut layout = make_layout(vec![
            glyph_at(0., 0), // ก (base)
            glyph_at(0., 3), // vowel (combining)
            glyph_at(0., 6), // tone mark (combining)
            glyph_at(8., 9), // next base
        ]);

        apply_force_width_to_layout(&mut layout, cell_width);

        let positions = glyph_x_positions(&layout);
        assert_eq!(positions, vec![0., 0., 0., 8.]);
    }

    #[test]
    fn test_force_width_corrects_drifted_base_positions() {
        let cell_width = px(8.);
        // Font metrics don't perfectly match cell grid — glyphs drift >1px from cell boundary
        let mut layout = make_layout(vec![
            glyph_at(0.5, 0),  // within 1px tolerance, kept as-is
            glyph_at(10.2, 1), // >1px off from 8.0, corrected
            glyph_at(19.8, 2), // >1px off from 16.0, corrected
        ]);

        apply_force_width_to_layout(&mut layout, cell_width);

        let positions = glyph_x_positions(&layout);
        assert_eq!(positions, vec![0.5, 8., 16.]);
    }

    #[test]
    fn test_force_width_combining_mark_after_within_tolerance_base() {
        let cell_width = px(8.);
        // Base glyph is within 1px of grid so it keeps its shaped position.
        // The combining mark must align to the base's actual position, not the grid slot.
        let mut layout = make_layout(vec![glyph_at(0.5, 0), glyph_at(0.5, 3)]);

        apply_force_width_to_layout(&mut layout, cell_width);

        let positions = glyph_x_positions(&layout);
        assert_eq!(positions, vec![0.5, 0.5]);
    }

    /// `text` on one line, set 10px a character.
    fn set_solid(text: &str) -> LineLayout {
        LineLayout {
            width: px(10. * text.chars().count() as f32),
            runs: vec![ShapedRun {
                font_id: FontId(0),
                glyphs: text
                    .char_indices()
                    .enumerate()
                    .map(|(n, (index, _))| glyph_at(10. * n as f32, index))
                    .collect(),
            }],
            len: text.len(),
            ..LineLayout::default()
        }
    }

    /// A press lands on the glyph drawn under it, on every line a padded
    /// range is broken over, and the room before a line's first glyph is that
    /// glyph's.
    #[test]
    fn a_broken_padded_range_is_pressed_where_it_is_drawn() {
        let text = "a bc de fg hi j";
        let pads = [RunPadding {
            range: 2..13,
            pad: px(6.),
        }];
        let line_height = px(20.);
        let mut layout = set_solid(text);
        apply_padding_to_layout(&mut layout, &pads);
        let mut boundaries =
            layout.compute_wrap_boundaries(text, &pads, px(62.), TextWrap::Greedy, None);
        let mut layout = Arc::new(layout);
        pad_broken_ranges(&mut layout, &pads, &mut boundaries);
        let line = WrappedLineLayout {
            unwrapped_layout: layout,
            wrap_boundaries: boundaries,
            wrap_width: Some(px(62.)),
        };

        let drawn = |index| line.glyph_position(index, line_height).unwrap();
        assert_eq!(drawn(2), point(px(26.), px(0.)), "`bc` after `a `");
        assert_eq!(drawn(5), point(px(6.), px(20.)), "`de` in its room");
        assert_eq!(drawn(8), point(px(6.), px(40.)), "`fg` in its room");
        assert_eq!(drawn(11), point(px(36.), px(40.)), "`hi` on the same line");
        assert_eq!(drawn(14), point(px(0.), px(60.)), "`j` past the range");
        assert_eq!(
            line.position_for_index(5, line_height),
            Some(point(px(62.), px(0.))),
            "the first line ends past the range's room"
        );
        for index in 0..text.len() {
            let under = drawn(index) + point(px(1.), px(1.));
            assert_eq!(line.index_for_position(under, line_height), Ok(index));
        }
        let room = point(px(1.), px(21.));
        assert_eq!(line.index_for_position(room, line_height), Ok(5));
    }

    /// `text`'s lines, wrapped `width` characters wide.
    fn wrap(text: &str, width: usize, text_wrap: TextWrap) -> Vec<&str> {
        let layout = set_solid(text);
        let mut start = 0;
        let mut lines: Vec<&str> = layout
            .compute_wrap_boundaries(text, &[], px(10. * width as f32), text_wrap, None)
            .iter()
            .map(|boundary| {
                let end = layout.runs[boundary.run_ix].glyphs[boundary.glyph_ix].index;
                let line = text[start..end].trim_end();
                start = end;
                line
            })
            .collect();
        lines.push(&text[start..]);
        lines
    }

    #[test]
    fn pretty_wrap_pulls_the_word_before_a_lone_last_word_down() {
        assert_eq!(
            wrap(
                "nine greys became four surfaces and three corners.",
                23,
                TextWrap::Pretty
            ),
            ["nine greys became four", "surfaces and", "three corners."]
        );
    }

    #[test]
    fn pretty_wrap_leaves_a_last_line_of_two_words() {
        assert_eq!(
            wrap("four surfaces and three corners.", 20, TextWrap::Pretty),
            ["four surfaces and", "three corners."]
        );
    }

    #[test]
    fn pretty_wrap_leaves_a_one_line_paragraph() {
        assert_eq!(wrap("corners.", 20, TextWrap::Pretty), ["corners."]);
    }

    #[test]
    fn pretty_wrap_keeps_a_lone_last_word_after_a_line_of_one_word() {
        assert_eq!(
            wrap("surfaces corners.", 10, TextWrap::Pretty),
            ["surfaces", "corners."]
        );
    }

    #[test]
    fn pretty_wrap_skips_the_pull_when_the_last_line_would_not_fit() {
        assert_eq!(
            wrap("to overwhelmingly verbose", 18, TextWrap::Pretty),
            ["to overwhelmingly", "verbose"]
        );
    }

    #[test]
    fn greedy_wrap_keeps_a_lone_last_word() {
        assert_eq!(
            wrap(
                "nine greys became four surfaces and three corners.",
                23,
                TextWrap::Greedy
            ),
            ["nine greys became four", "surfaces and three", "corners."]
        );
    }
}
