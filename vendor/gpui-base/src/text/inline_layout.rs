//! Where a text's lines break, and where each of its characters is drawn.
//!
//! Every text a view draws is laid out here: a paragraph, a heading, a table
//! cell, a code block. A line is wrapped at the width of the pieces it is
//! drawn as, so it is never drawn wider than the column it was wrapped in.

use std::{cell::LazyCell, ops::Range, rc::Rc};

use gpui::{
    Bounds, LineWrapper, Pixels, Point, RunPadding, ShapedLine, SharedString, Size, TextAlign,
    TextRun, Window, point, px, size,
};
use unicode_segmentation::GraphemeCursor;

/// What is laid out: letters, and among them the elements drawn in place of
/// some of the text.
pub(super) struct InlineText {
    pub(super) text: SharedString,
    /// What `text` is shaped as, end to end.
    pub(super) spans: Vec<Span>,
    /// In order.
    pub(super) atoms: Vec<Atom>,
    pub(super) font_size: Pixels,
    pub(super) line_height: Pixels,
    /// The room either side of inline code, on each line it is on.
    pub(super) code_pad: Pixels,
    /// A last line of one word takes the word before it along, if the two fit
    /// (CSS `text-wrap: pretty`).
    pub(super) pretty: bool,
}

pub(super) struct Span {
    pub(super) range: Range<usize>,
    pub(super) run: TextRun,
    pub(super) code: bool,
}

/// An element drawn in place of `range` of the text.
pub(super) struct Atom {
    pub(super) range: Range<usize>,
    pub(super) size: Size<Pixels>,
    /// It is no wider than the column.
    pub(super) shrinks: bool,
}

/// The step a browser lays an inline box out in, 1/64px.
const LAYOUT_UNIT: Pixels = px(1. / 64.);

/// The most that kerning takes in for each character, in ems. The bundled
/// faces take in 0.105 over a long line of the pairs they kern most, and up to
/// 0.165 for one pair, so a line is allowed one character more than it has.
const MOST_KERNED: f32 = 0.11;

/// The most that `text` may draw narrower than its characters add up to, in
/// ems. None where they say too little: joined letters draw far narrower than
/// each does alone, a tab only reaches the next stop, and Inter sets `=>` and
/// its like as one arrow.
fn most_taken_in(text: &str) -> Option<f32> {
    let kerned = |c| matches!(c, b' '..=b'~') && !matches!(c, b'<' | b'>');
    text.bytes().all(kerned).then(|| MOST_KERNED * (text.len() + 1) as f32)
}

/// How far a piece pushes the next one, as a browser lays an inline box out:
/// its width rounded up to the layout unit.
fn layout_unit(width: Pixels) -> Pixels {
    LAYOUT_UNIT * (width / LAYOUT_UNIT).ceil()
}

impl InlineText {
    pub(super) fn layout(&self, wrap_width: Option<Pixels>, window: &Window) -> InlineLayout {
        let typesetter = Typesetter {
            text: self,
            wrap_width,
            window,
        };
        let mut layout = InlineLayout {
            text: self.text.clone(),
            wrap_width,
            size: Size::default(),
            lines: Vec::new(),
            line_height: self.line_height,
            ascent: px(0.),
            descent: px(0.),
        };
        let mut wrapped = false;
        for hard_line in self.hard_lines() {
            let first = layout.lines.len();
            for (range, drawn) in typesetter.lines(hard_line) {
                let mut height = self.line_height;
                for piece in &drawn.pieces {
                    match &piece.content {
                        PieceContent::Text(letters) => {
                            layout.ascent = layout.ascent.max(letters.ascent);
                            layout.descent = layout.descent.max(letters.descent);
                        }
                        PieceContent::Atom { height: atom, .. } => height = height.max(*atom),
                    }
                }
                layout.size.width = layout.size.width.max(drawn.width);
                layout.lines.push(Line {
                    range,
                    top: layout.size.height,
                    height,
                    drawn,
                });
                layout.size.height += height;
            }
            wrapped |= layout.lines.len() > first + 1;
        }
        if let Some(wrap_width) = wrap_width.filter(|_| wrapped) {
            layout.size.width = wrap_width;
        }
        layout
    }

    /// The text cut at its newlines, which are on no line. One in an atom's
    /// text cuts nothing.
    fn hard_lines(&self) -> Vec<Range<usize>> {
        let mut lines = Vec::new();
        let mut start = 0;
        for (newline, _) in self.text.match_indices('\n') {
            if self.atom_at(newline).is_none() {
                lines.push(start..newline);
                start = newline + 1;
            }
        }
        lines.push(start..self.text.len());
        lines
    }

    fn atom_at(&self, index: usize) -> Option<usize> {
        let ix = self.atoms.partition_point(|atom| atom.range.end <= index);
        (self.atoms.get(ix)?.range.start <= index).then_some(ix)
    }

    /// Whether `c`, at `at`, is drawn as part of the character before it, as
    /// an accent is, or the people of a family emoji.
    fn joins(&self, c: char, at: usize) -> bool {
        !c.is_ascii()
            && GraphemeCursor::new(at, self.text.len(), true).is_boundary(&self.text, 0)
                == Ok(false)
    }
}

/// A place a line may end and the next one start.
#[derive(Clone, Copy, Default)]
struct Break {
    at: usize,
    /// Where the line that ends here stops drawing: the spaces after it hang
    /// past the column, and a chip they are in ends before them.
    ink_end: usize,
    /// About how far into the unwrapped line the next line starts, and this
    /// one stops drawing: where to look for a line's end, not whether it fits.
    x: Pixels,
    ink_x: Pixels,
}

/// Where a line may end, in the order a line looks for one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum BreakKind {
    Word,
    /// Beside punctuation in a code word, for one wider than the column.
    CodeWord,
    /// Between any two characters, for a word wider than the column.
    Anywhere,
}

/// The breaks of one unwrapped line, collected character by character.
struct Breaks {
    found: Vec<Break>,
    finest: BreakKind,
    prev: Option<char>,
    ink_started: bool,
    ink_end: usize,
    ink_x: Pixels,
}

impl Breaks {
    /// An atom, as the character before the one after it.
    const ATOM: char = '\u{fffc}';

    /// `c`, drawn from `x`, is at `at`. A line that ends with it stops drawing
    /// at `ink_x`.
    fn push(&mut self, c: char, in_code: bool, at: usize, x: Pixels, ink_x: Pixels) {
        let after_space = self.prev == Some(' ');
        // No line starts with the space it was wrapped at.
        let kind = if c == ' ' {
            None
        } else if !self.ink_started {
            Some(BreakKind::Anywhere)
        } else if after_space {
            Some(BreakKind::Word)
        } else if c == Self::ATOM || LineWrapper::is_word_char(c) {
            Some(BreakKind::Anywhere)
        } else if in_code {
            Some(BreakKind::CodeWord)
        } else {
            Some(BreakKind::Word)
        };
        self.push_break(kind, at, x);
        self.prev = Some(c);
        if c != ' ' {
            self.ink_started = true;
            self.ink_x = ink_x;
        }
    }

    fn push_break(&mut self, kind: Option<BreakKind>, at: usize, x: Pixels) {
        if self.prev != Some(' ') {
            self.ink_end = at;
        }
        if self.prev.is_some() && kind.is_some_and(|kind| kind <= self.finest) {
            self.found.push(Break {
                at,
                ink_end: self.ink_end,
                x,
                ink_x: self.ink_x,
            });
        }
    }
}

struct Typesetter<'a> {
    text: &'a InlineText,
    wrap_width: Option<Pixels>,
    window: &'a Window,
}

impl Typesetter<'_> {
    /// The lines `hard_line` is drawn as, each with the text on it: all of
    /// `hard_line` between them.
    fn lines(&self, hard_line: Range<usize>) -> Vec<(Range<usize>, Drawn)> {
        match self.wrap_width {
            Some(_) if hard_line.is_empty() => vec![(hard_line, Drawn::default())],
            Some(width) => self.wrap(hard_line, width + LAYOUT_UNIT),
            None => {
                let drawn = self.draw(hard_line.clone());
                vec![(hard_line, drawn)]
            }
        }
    }

    /// `hard_line` broken into the longest lines that fit `width`.
    fn wrap(&self, hard_line: Range<usize>, width: Pixels) -> Vec<(Range<usize>, Drawn)> {
        let [words, code_words, anywhere] =
            [BreakKind::Word, BreakKind::CodeWord, BreakKind::Anywhere].map(|finest| {
                let hard_line = hard_line.clone();
                LazyCell::new(move || self.breaks(hard_line, finest))
            });
        let mut lines = Vec::new();
        let mut start = Break {
            at: hard_line.start,
            ..Break::default()
        };
        let mut starts = vec![start];
        while start.at < hard_line.end {
            let (end, drawn) = self
                .longest(start, &words, width)
                .or_else(|| self.longest(start, &code_words, width))
                .or_else(|| self.longest(start, &anywhere, width))
                .unwrap_or_else(|| {
                    let end = breaks_after(&anywhere, start)[0];
                    (end, self.draw(start.at..end.ink_end))
                });
            lines.push((start.at..end.at, drawn));
            starts.push(end);
            start = end;
        }
        if self.text.pretty
            && let [.., before, last, end] = starts[..]
            && breaks_after(&words, last).len() == 1
            && let Some(word) = breaks_after(&words, before)
                .iter()
                .take_while(|word| word.at < last.at)
                .last()
        {
            let two_words = self.draw(word.at..end.ink_end);
            if two_words.width <= width {
                lines.truncate(lines.len() - 2);
                lines.push((before.at..word.at, self.draw(before.at..word.ink_end)));
                lines.push((word.at..end.at, two_words));
            }
        }
        lines
    }

    /// The longest line from `start` that ends at one of `breaks` and fits.
    /// A break guessed over two column widths on is not tried: it does not
    /// fit, and shaping a long unbroken run to its end for each line of it
    /// costs its length squared. Nor is one past a line that fits, where the
    /// words between overrun the room left by more than shaping them could
    /// take in.
    fn longest(&self, start: Break, breaks: &[Break], width: Pixels) -> Option<(Break, Drawn)> {
        let ends = breaks_after(breaks, start);
        let ends = &ends[..ends.partition_point(|end| end.ink_x - start.x <= width * 2.)];
        let guess = ends.partition_point(|end| end.ink_x - start.x <= width);
        let em = self.text.font_size;
        let mut longest: Option<(Break, Drawn)> = None;
        last_fitting(ends.len(), guess.saturating_sub(1), |ix| {
            let end = ends[ix];
            if let Some((fitting, drawn)) = &longest
                && let Some(taken_in) = most_taken_in(&self.text.text[fitting.ink_end..end.ink_end])
                && drawn.width + (end.ink_x - fitting.ink_x) > width + em * taken_in
            {
                return false;
            }
            let drawn = self.draw(start.at..end.ink_end);
            let fits = drawn.width <= width;
            if fits {
                longest = Some((end, drawn));
            }
            fits
        });
        longest
    }

    /// Every place `hard_line` may break, up to its end, but for those finer
    /// than `finest`. Their `x`s add up each character's own width, so that a
    /// word streamed into a long line shapes none of the text before it.
    fn breaks(&self, hard_line: Range<usize>, finest: BreakKind) -> Vec<Break> {
        let text = self.text;
        let mut breaks = Breaks {
            found: Vec::new(),
            finest,
            prev: None,
            ink_started: false,
            ink_end: hard_line.start,
            ink_x: Pixels::ZERO,
        };
        let mut x = Pixels::ZERO;
        let mut atoms = text.atoms_in(&hard_line).peekable();
        for (span, range) in text.spans_in(&hard_line) {
            let pad = if span.code { text.code_pad } else { px(0.) };
            let mut face = self
                .window
                .text_system()
                .line_wrapper(span.run.font.clone(), text.font_size);
            x += pad;
            for (ix, c) in text.text[range.clone()].char_indices() {
                let at = range.start + ix;
                while atoms.next_if(|&atom| text.atoms[atom].range.end <= at).is_some() {}
                if let Some(&atom) = atoms.peek()
                    && text.atoms[atom].range.start <= at
                {
                    if text.atoms[atom].range.start == at {
                        let end = x + self.atom_size(atom).width;
                        breaks.push(Breaks::ATOM, false, at, x, end);
                        x = end;
                    }
                } else if !text.joins(c, at) {
                    let end = x + face.width_for_char(c);
                    breaks.push(c, span.code, at, x, end + pad);
                    x = end;
                }
            }
            x += pad;
        }
        breaks.push_break(Some(BreakKind::Word), hard_line.end, x);
        breaks.found
    }

    fn atom_size(&self, atom: usize) -> Size<Pixels> {
        let Atom { size, shrinks, .. } = self.text.atoms[atom];
        match self.wrap_width {
            Some(width) if shrinks => Size {
                width: size.width.min(width),
                ..size
            },
            _ => size,
        }
    }

    /// `range` as it is drawn when it is one line.
    fn draw(&self, range: Range<usize>) -> Drawn {
        let mut drawn = Drawn::default();
        let mut start = range.start;
        for ix in self.text.atoms_in(&range) {
            let atom = &self.text.atoms[ix];
            self.draw_text(start..atom.range.start, &mut drawn);
            let size = self.atom_size(ix);
            let content = PieceContent::Atom {
                ix,
                height: size.height,
            };
            drawn.push(atom.range.clone(), size.width, content);
            start = atom.range.end;
        }
        self.draw_text(start..range.end, &mut drawn);
        drawn
    }

    fn draw_text(&self, range: Range<usize>, drawn: &mut Drawn) {
        if range.is_empty() {
            return;
        }
        let mut runs = Vec::new();
        let mut pads = Vec::new();
        for (span, part) in self.text.spans_in(&range) {
            let part = part.start - range.start..part.end - range.start;
            runs.push(TextRun {
                len: part.len(),
                ..span.run.clone()
            });
            if span.code && self.text.code_pad > px(0.) {
                pads.push(RunPadding {
                    range: part,
                    pad: self.text.code_pad,
                });
            }
        }
        let line = self.window.text_system().shape_line_padded(
            SharedString::new(&self.text.text[range.clone()]),
            self.text.font_size,
            &runs,
            &pads,
        );
        drawn.push(range, line.width(), PieceContent::Text(line));
    }
}

impl InlineText {
    /// The atoms that `range` holds.
    fn atoms_in(&self, range: &Range<usize>) -> Range<usize> {
        self.atoms.partition_point(|atom| atom.range.start < range.start)
            ..self.atoms.partition_point(|atom| atom.range.start < range.end)
    }

    /// The spans `range` reaches, each with the part of it in `range`.
    fn spans_in(&self, range: &Range<usize>) -> impl Iterator<Item = (&Span, Range<usize>)> {
        let first = self.spans.partition_point(|span| span.range.end <= range.start);
        let range = range.clone();
        self.spans[first..]
            .iter()
            .take_while({
                let end = range.end;
                move |span| span.range.start < end
            })
            .map(move |span| {
                let part = span.range.start.max(range.start)..span.range.end.min(range.end);
                (span, part)
            })
    }
}

fn breaks_after(breaks: &[Break], start: Break) -> &[Break] {
    &breaks[breaks.partition_point(|end| end.at <= start.at)..]
}

/// The last of `0..len` that `fits`. All before it must fit too. The nearer
/// it is to `guess`, the fewer are tried.
fn last_fitting(len: usize, guess: usize, mut fits: impl FnMut(usize) -> bool) -> Option<usize> {
    let mut open = 0..len;
    let mut next = guess;
    let mut step = 1;
    while !open.is_empty() {
        if !open.contains(&next) {
            next = open.start + open.len() / 2;
        }
        if fits(next) {
            open.start = next + 1;
            next += step;
        } else {
            open.end = next;
            next = next.saturating_sub(step);
        }
        step *= 2;
    }
    open.start.checked_sub(1)
}

/// A text's lines, at one width.
pub(super) struct InlineLayout {
    text: SharedString,
    pub(super) wrap_width: Option<Pixels>,
    pub(super) size: Size<Pixels>,
    /// Between them, all of the text but its newlines.
    lines: Vec<Line>,
    line_height: Pixels,
    /// The tallest font's on any line: a line with code on it has the same
    /// baseline as one without.
    ascent: Pixels,
    descent: Pixels,
}

struct Line {
    /// The text on it, the spaces it was wrapped at included.
    range: Range<usize>,
    top: Pixels,
    height: Pixels,
    drawn: Drawn,
}

/// What a line draws, which is not the spaces it was wrapped at.
#[derive(Default)]
struct Drawn {
    width: Pixels,
    pieces: Vec<Piece>,
}

impl Drawn {
    fn push(&mut self, range: Range<usize>, width: Pixels, content: PieceContent) {
        self.pieces.push(Piece {
            range,
            x: self.width,
            width,
            content,
        });
        self.width += layout_unit(width);
    }
}

struct Piece {
    range: Range<usize>,
    x: Pixels,
    width: Pixels,
    content: PieceContent,
}

enum PieceContent {
    Text(ShapedLine),
    /// The atom at `ix`.
    Atom { ix: usize, height: Pixels },
}

impl Piece {
    /// How far into the piece the text at `index` starts.
    fn x_for_index(&self, index: usize) -> Pixels {
        match &self.content {
            PieceContent::Text(line) => line.x_for_index(index - self.range.start),
            PieceContent::Atom { .. } if index < self.range.end => px(0.),
            PieceContent::Atom { .. } => self.width,
        }
    }

    /// Each character with its left and right edge in the piece; an atom as
    /// one.
    fn characters(&self) -> Vec<(usize, Pixels, Pixels)> {
        let PieceContent::Text(line) = &self.content else {
            return vec![(self.range.start, px(0.), self.width)];
        };
        let mut characters: Vec<(usize, Pixels, Pixels)> = Vec::new();
        for glyph in line.runs.iter().flat_map(|run| &run.glyphs) {
            if let Some(last) = characters.last_mut() {
                last.2 = glyph.position.x;
            }
            characters.push((self.range.start + glyph.index, glyph.position.x, line.width()));
        }
        characters
    }
}

/// A layout, where it is drawn.
#[derive(Clone)]
pub(super) struct PlacedText {
    layout: Rc<InlineLayout>,
    pub(super) bounds: Bounds<Pixels>,
    align: TextAlign,
}

impl PlacedText {
    pub(super) fn new(layout: Rc<InlineLayout>, bounds: Bounds<Pixels>, align: TextAlign) -> Self {
        Self {
            layout,
            bounds,
            align,
        }
    }

    pub(super) fn line_height(&self) -> Pixels {
        self.layout.line_height
    }

    /// How tall the letters of its tallest font are.
    pub(super) fn letter_height(&self) -> Pixels {
        self.layout.ascent + self.layout.descent
    }

    /// How far below the top of a line's box its letters stand, in a font of
    /// this `ascent` and `descent`.
    fn baseline(&self, ascent: Pixels, descent: Pixels) -> Pixels {
        (self.layout.line_height - ascent - descent) / 2. + ascent
    }

    fn placed(&self, line: &Line) -> Bounds<Pixels> {
        let room = self.bounds.size.width - line.drawn.width;
        let indent = match self.align {
            TextAlign::Left => px(0.),
            TextAlign::Center => room / 2.,
            TextAlign::Right => room,
        };
        Bounds {
            origin: self.bounds.origin + point(indent, line.top),
            size: size(line.drawn.width, line.height),
        }
    }

    /// Each line's box, as wide as what it draws.
    pub(super) fn lines(&self) -> impl Iterator<Item = Bounds<Pixels>> + '_ {
        self.layout.lines.iter().map(|line| self.placed(line))
    }

    fn piece_box(&self, line: &Line, piece: &Piece, left: Pixels, right: Pixels) -> Bounds<Pixels> {
        let placed = self.placed(line);
        let height = match piece.content {
            PieceContent::Text(_) => self.layout.line_height,
            PieceContent::Atom { height, .. } => height,
        };
        Bounds {
            origin: placed.origin + point(piece.x + left, (line.height - height) / 2.),
            size: size(right - left, height),
        }
    }

    /// The letters drawn, a run of them with no atom between at a time, and
    /// where each starts.
    pub(super) fn letters(&self) -> impl Iterator<Item = (Point<Pixels>, &ShapedLine)> + '_ {
        let baseline = self.baseline(self.layout.ascent, self.layout.descent);
        self.layout.lines.iter().flat_map(move |line| {
            line.drawn.pieces.iter().filter_map(move |piece| match &piece.content {
                PieceContent::Text(letters) => {
                    let origin = self.piece_box(line, piece, px(0.), piece.width).origin;
                    let down = baseline - self.baseline(letters.ascent, letters.descent);
                    Some((origin + point(px(0.), down), letters))
                }
                PieceContent::Atom { .. } => None,
            })
        })
    }

    /// Where each atom is drawn, by its place in `InlineText::atoms`.
    pub(super) fn atoms(&self) -> impl Iterator<Item = (usize, Bounds<Pixels>)> + '_ {
        self.layout.lines.iter().flat_map(move |line| {
            line.drawn.pieces.iter().filter_map(move |piece| match piece.content {
                PieceContent::Atom { ix, .. } => {
                    Some((ix, self.piece_box(line, piece, px(0.), piece.width)))
                }
                PieceContent::Text(_) => None,
            })
        })
    }

    /// The boxes `range` is drawn in, a line at a time, and between atoms.
    pub(super) fn boxes(&self, range: Range<usize>) -> Vec<Bounds<Pixels>> {
        self.pieces(range).into_iter().map(|(drawn, _)| drawn).collect()
    }

    /// `boxes`, without the atoms'.
    pub(super) fn letter_boxes(&self, range: Range<usize>) -> Vec<Bounds<Pixels>> {
        self.pieces(range)
            .into_iter()
            .filter(|(_, content)| matches!(content, PieceContent::Text(_)))
            .map(|(drawn, _)| drawn)
            .collect()
    }

    /// Where a press begins a selection: the letters of the lines in `mask`.
    /// A line that breaks reaches half a line height past what it draws, so
    /// an empty one can be pressed too.
    pub(super) fn pressable(&self, mask: Bounds<Pixels>) -> Vec<Bounds<Pixels>> {
        let lines = &self.layout.lines;
        let bottom = |line: &Line| self.bounds.top() + line.top + line.height;
        let first = lines.partition_point(|line| bottom(line) <= mask.top());
        let mut boxes = Vec::new();
        for (ix, line) in lines.iter().enumerate().skip(first) {
            let placed = self.placed(line);
            if placed.top() >= mask.bottom() {
                break;
            }
            for piece in &line.drawn.pieces {
                if let PieceContent::Text(_) = piece.content {
                    boxes.push(self.piece_box(line, piece, px(0.), piece.width));
                }
            }
            if ix + 1 < lines.len() {
                let past = size(self.layout.line_height / 2., line.height);
                boxes.push(Bounds::new(point(placed.right(), placed.top()), past));
            }
        }
        boxes.retain_mut(|drawn| {
            *drawn = drawn.intersect(&mask);
            !drawn.is_empty()
        });
        boxes
    }

    /// The strokes an underline of `range` is drawn as: where each starts,
    /// and its length.
    pub(super) fn underlines(&self, range: Range<usize>) -> Vec<(Point<Pixels>, Pixels)> {
        let InlineLayout { ascent, descent, .. } = *self.layout;
        let below = point(px(0.), self.baseline(ascent, descent) + descent * 0.618);
        self.letter_boxes(range)
            .into_iter()
            .map(|drawn| (drawn.origin + below, drawn.size.width))
            .collect()
    }

    fn pieces(&self, range: Range<usize>) -> Vec<(Bounds<Pixels>, &PieceContent)> {
        let range = char_range(&self.layout.text, range);
        let lines = &self.layout.lines;
        let first = lines.partition_point(|line| line.range.end <= range.start);
        let mut boxes = Vec::new();
        for line in lines[first..].iter().take_while(|line| line.range.start < range.end) {
            for piece in &line.drawn.pieces {
                let start = range.start.max(piece.range.start);
                let end = range.end.min(piece.range.end);
                if start < end {
                    let (left, right) = match piece.content {
                        PieceContent::Text(_) => (piece.x_for_index(start), piece.x_for_index(end)),
                        PieceContent::Atom { .. } => (px(0.), piece.width),
                    };
                    boxes.push((self.piece_box(line, piece, left, right), &piece.content));
                }
            }
        }
        boxes
    }

    /// The character at `position`, or the nearest place in the text when
    /// none is there: an atom's nearer side, a line's end.
    pub(super) fn index_at(&self, position: Point<Pixels>) -> Result<usize, usize> {
        let y = position.y - self.bounds.top();
        let lines = &self.layout.lines;
        let Some(line) = lines.get(lines.partition_point(|line| line.top + line.height <= y))
        else {
            return Err(self.layout.text.len());
        };
        if y < line.top {
            return Err(0);
        }
        let x = position.x - self.placed(line).left();
        if x < px(0.) {
            return Err(line.range.start);
        }
        let Some(piece) = line.drawn.pieces.iter().find(|piece| x < piece.x + piece.width) else {
            return Err(line.drawn.pieces.last().map_or(line.range.start, |last| last.range.end));
        };
        match &piece.content {
            PieceContent::Text(letters) => {
                Ok(piece.range.start + letters.index_for_x(x - piece.x).unwrap_or(0))
            }
            PieceContent::Atom { .. } if x < piece.x + piece.width / 2. => Err(piece.range.start),
            PieceContent::Atom { .. } => Err(piece.range.end),
        }
    }

    /// The text a drag from `anchor` to `cursor` selects, drawn or clipped:
    /// the characters whose middles it passes.
    pub(super) fn selection_between(
        &self,
        anchor: Point<Pixels>,
        cursor: Point<Pixels>,
    ) -> Option<Range<usize>> {
        let (from, to) = if anchor.y < cursor.y {
            (anchor, cursor)
        } else {
            (cursor, anchor)
        };
        let top = |line: &Line| self.bounds.top() + line.top;
        let holds = |line: &Line, point: Point<Pixels>| {
            point.y >= top(line) && point.y < top(line) + line.height
        };
        let mut lines = self
            .layout
            .lines
            .iter()
            .filter(|line| top(line) + line.height > from.y && top(line) <= to.y);
        let first = lines.next()?;
        let last = lines.next_back().unwrap_or(first);
        // Two points on one line are the ends of the drag, whichever is lower.
        let (from_x, to_x) = if holds(first, from) && holds(first, to) {
            (from.x.min(to.x), from.x.max(to.x))
        } else {
            (from.x, to.x)
        };
        let start = if holds(first, from) {
            self.index_past(first, from_x)
        } else {
            first.range.start
        };
        let end = if holds(last, to) {
            self.index_past(last, to_x)
        } else {
            last.range.end
        };
        (start < end).then_some(start..end)
    }

    /// The first character of `line` whose middle is right of `x`.
    fn index_past(&self, line: &Line, x: Pixels) -> usize {
        let x = x - self.placed(line).left();
        line.drawn
            .pieces
            .iter()
            .flat_map(|piece| {
                piece
                    .characters()
                    .into_iter()
                    .map(|(index, left, right)| (index, piece.x + (left + right) / 2.))
            })
            .find(|(_, middle)| *middle > x)
            .map_or(line.range.end, |(index, _)| index)
    }

    /// The rectangles that mark `range` selected: its lines, each but the
    /// last to the right edge of the text.
    pub(super) fn selection_rects(&self, range: Range<usize>) -> Vec<Bounds<Pixels>> {
        let lines = &self.layout.lines;
        let first = lines.partition_point(|line| line.range.end <= range.start);
        let last = lines.partition_point(|line| line.range.end < range.end);
        let x = |line: &Line, index: usize| {
            let piece = line.drawn.pieces.iter().find(|piece| index <= piece.range.end);
            let x = piece.map_or(line.drawn.width, |piece| {
                piece.x + piece.x_for_index(index.max(piece.range.start))
            });
            self.placed(line).left() + x
        };
        let (Some(first_line), Some(last_line)) = (lines.get(first), lines.get(last)) else {
            return Vec::new();
        };
        let start = point(x(first_line, range.start), self.placed(first_line).top());
        let end = point(x(last_line, range.end), self.placed(last_line).bottom());
        if first >= last {
            return vec![Bounds::from_corners(start, end)];
        }
        let first_bottom = self.placed(first_line).bottom();
        let last_top = self.placed(last_line).top();
        let mut rects = vec![Bounds::from_corners(
            start,
            point(self.bounds.right(), first_bottom),
        )];
        if last_top > first_bottom {
            rects.push(Bounds::from_corners(
                point(self.bounds.left(), first_bottom),
                point(self.bounds.right(), last_top),
            ));
        }
        rects.push(Bounds::from_corners(point(self.bounds.left(), last_top), end));
        rects
    }
}

/// `range` clipped to `text` and moved back onto character boundaries. A
/// range counted against another frame's text (`FreshTally`'s runs are) can
/// start or end inside a character of this one's.
pub(super) fn char_range(text: &str, range: Range<usize>) -> Range<usize> {
    let end = text.floor_char_boundary(range.end);
    text.floor_char_boundary(range.start.min(end))..end
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, font, hsla};

    #[test]
    fn the_last_that_fits_is_found_from_any_guess_in_few_tries() {
        for len in 0..200 {
            for fitting in 0..=len {
                for guess in 0..len.max(1) {
                    let mut tries = 0;
                    let last = last_fitting(len, guess, |ix| {
                        tries += 1;
                        ix < fitting
                    });
                    assert_eq!(last, fitting.checked_sub(1));
                    let near = last.is_some_and(|last| last.abs_diff(guess) <= 1);
                    let most = if near { 4 } else { 16 };
                    assert!(tries <= most, "{tries} tries: {fitting} of {len} from {guess}");
                }
            }
        }
    }

    const LINE: f32 = 20.;
    /// How wide the test platform sets each character at 10px.
    const LETTER: Pixels = px(6.);

    /// `text` set `width` letters wide.
    fn set(text: &str, width: Option<usize>, pretty: bool, cx: &mut TestAppContext) -> PlacedText {
        let text = InlineText {
            text: text.to_owned().into(),
            spans: vec![Span {
                range: 0..text.len(),
                run: TextRun {
                    len: text.len(),
                    font: font("test"),
                    color: hsla(0., 0., 0., 1.),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                },
                code: false,
            }],
            atoms: Vec::new(),
            font_size: px(10.),
            line_height: px(LINE),
            code_pad: px(0.),
            pretty,
        };
        let window = cx.add_empty_window();
        window.update(|window, _| {
            let layout = text.layout(width.map(|width| LETTER * width as f32), window);
            let bounds = Bounds::new(Point::default(), layout.size);
            PlacedText::new(Rc::new(layout), bounds, TextAlign::Left)
        })
    }

    fn lines(placed: &PlacedText) -> Vec<&str> {
        let text = &placed.layout.text;
        let drawn = |line: &Line| line.drawn.pieces.last().map_or(0, |last| last.range.end);
        placed
            .layout
            .lines
            .iter()
            .map(|line| &text[line.range.start..drawn(line).max(line.range.start)])
            .collect()
    }

    #[gpui::test]
    fn a_pretty_last_line_takes_a_word_only_where_two_fit(cx: &mut TestAppContext) {
        for (text, width, wrapped) in [
            (
                "nine greys became four surfaces and three corners.",
                23,
                vec!["nine greys became four", "surfaces and", "three corners."],
            ),
            (
                "four surfaces and three corners.",
                20,
                vec!["four surfaces and", "three corners."],
            ),
            ("corners.", 20, vec!["corners."]),
            ("surfaces corners.", 10, vec!["surfaces", "corners."]),
            ("to overwhelmingly verbose", 18, vec!["to overwhelmingly", "verbose"]),
        ] {
            assert_eq!(lines(&set(text, Some(width), true, cx)), wrapped);
        }
        let greedy = set("four surfaces and corners.", Some(17), false, cx);
        assert_eq!(lines(&greedy), ["four surfaces and", "corners."]);
    }

    #[gpui::test]
    fn a_line_breaks_where_its_text_allows(cx: &mut TestAppContext) {
        for (text, width, wrapped) in [
            ("one\n\ntwo three", 5, vec!["one", "", "two", "three"]),
            ("ab   cd", 3, vec!["ab", "cd"]),
            ("abcdefgh", 3, vec!["abc", "def", "gh"]),
            ("e\u{301}e\u{301}e\u{301}", 1, vec!["e\u{301}"; 3]),
        ] {
            assert_eq!(lines(&set(text, Some(width), false, cx)), wrapped, "{text:?}");
        }
    }

    /// Three lines of nine letters: "aaaa bbbb", "cccc dddd", "eeee ffff".
    #[gpui::test]
    fn a_drag_selects_the_letters_whose_middles_it_passes(cx: &mut TestAppContext) {
        let text = "aaaa bbbb cccc dddd eeee ffff";
        let placed = set(text, Some(9), false, cx);
        // `column` letters along `line`, `down` of the way down it.
        let at = |line: usize, column: f32, down: f32| {
            point(LETTER * column, px(LINE * (line as f32 + down)))
        };
        let above = point(LETTER * 2., px(-5.));
        let below = point(LETTER * 2., px(LINE * 3. + 5.));
        for (anchor, cursor, selected) in [
            (at(0, 0., 0.5), at(0, 4., 0.5), "aaaa"),
            (at(0, 0.4, 0.5), at(0, 3.6, 0.5), "aaaa"),
            (at(0, 0.6, 0.5), at(0, 3.4, 0.5), "aa"),
            // One line, whichever end is the lower.
            (at(1, 0., 0.9), at(1, 4., 0.1), "cccc"),
            (at(1, 0., 0.1), at(1, 4., 0.9), "cccc"),
            (at(0, 5., 0.5), at(1, 4., 0.5), "bbbb cccc"),
            (at(1, 4., 0.5), at(0, 5., 0.5), "bbbb cccc"),
            (at(0, 5., 0.5), at(2, 4., 0.5), "bbbb cccc dddd eeee"),
            (above, at(1, 4., 0.5), "aaaa bbbb cccc"),
            (at(1, 5., 0.5), below, "dddd eeee ffff"),
            (above, below, text),
        ] {
            let range = placed.selection_between(anchor, cursor);
            assert_eq!(range.map(|range| &text[range]), Some(selected));
        }
        assert_eq!(placed.selection_between(above, above), None);
        assert_eq!(placed.selection_between(below, below), None);
        assert_eq!(placed.selection_between(at(1, 2., 0.5), at(1, 2., 0.5)), None);
    }

    #[gpui::test]
    fn a_press_begins_a_selection_on_the_lines_in_view(cx: &mut TestAppContext) {
        let placed = set("aaaa bb\n\ncc", Some(4), false, cx);
        let pressable = |top: f32, bottom: f32| {
            let mask = Bounds::from_corners(
                point(px(0.), px(LINE * top)),
                point(px(500.), px(LINE * bottom)),
            );
            let mut rows: Vec<Bounds<Pixels>> = Vec::new();
            for drawn in placed.pressable(mask) {
                match rows.last_mut() {
                    Some(row) if row.top() == drawn.top() => *row = row.union(&drawn),
                    _ => rows.push(drawn),
                }
            }
            rows
        };
        let row = |top: f32, bottom: f32, right: Pixels| {
            Bounds::from_corners(point(px(0.), px(LINE * top)), point(right, px(LINE * bottom)))
        };
        let past = px(LINE / 2.);
        let all = [
            row(0., 1., LETTER * 4. + past),
            row(1., 2., LETTER * 2. + past),
            row(2., 3., past),
            row(3., 4., LETTER * 2.),
        ];
        assert_eq!(pressable(-5., 9.), all);
        assert_eq!(pressable(1.5, 2.5), [row(1.5, 2., all[1].right()), row(2., 2.5, past)]);
        assert_eq!(pressable(-5., 0.), []);
        assert_eq!(pressable(4., 9.), []);
    }

    /// A veil's range is counted against the text an earlier frame drew
    /// (`FreshTally`), so it may split a character of this one's.
    #[gpui::test]
    fn a_range_that_splits_a_character_is_boxed_from_its_start(cx: &mut TestAppContext) {
        let placed = set("a→b", None, false, cx);
        let letters = |from: f32, to: f32| {
            Bounds::from_corners(point(LETTER * from, px(0.)), point(LETTER * to, px(LINE)))
        };
        assert_eq!(placed.boxes(0..2), [letters(0., 1.)], "the run ends before `→`");
        assert_eq!(placed.boxes(2..5), [letters(1., 3.)], "the next takes `→` whole");
    }

    #[gpui::test]
    fn a_selection_is_marked_to_the_edge_of_the_lines_it_leaves(cx: &mut TestAppContext) {
        let text = "aa bbbb cccc dddd";
        let placed = set(text, Some(4), false, cx);
        let rect = |left: f32, top: f32, right: f32, bottom: f32| {
            Bounds::from_corners(
                point(LETTER * left, px(LINE * top)),
                point(LETTER * right, px(LINE * bottom)),
            )
        };
        assert_eq!(placed.selection_rects(0..2), [rect(0., 0., 2., 1.)]);
        // A line's first letter is on that line, not at the end of the last.
        assert_eq!(placed.selection_rects(3..7), [rect(0., 1., 4., 2.)]);
        assert_eq!(
            placed.selection_rects(1..14),
            [rect(1., 0., 4., 1.), rect(0., 1., 4., 3.), rect(0., 3., 1., 4.)]
        );
    }
}
