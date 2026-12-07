use std::sync::Arc;

use gpui::{
    FontWeight, HighlightStyle, Hsla, Pixels, Rems, SharedString, StyleRefinement, TextWrap, px,
    rems,
};

use crate::ColorTokens;

/// TextViewStyle used to customize the style for [`super::TextView`].
///
/// The fields are private because this type crosses the `gpui-base` seam:
/// build one with the `with_*` methods and read it back through the accessors
/// of the same name, so a later field is an additive change rather than a
/// breaking one.
#[derive(Clone)]
pub struct TextViewStyle {
    foreground: Hsla,
    muted_foreground: Hsla,
    link: Hsla,
    selection: Hsla,
    code_background: Hsla,
    border: Hsla,
    paragraph_gap: Rems,
    heading_base_font_size: Pixels,
    heading_font_size: Option<Arc<dyn Fn(u8, Pixels) -> Pixels + Send + Sync + 'static>>,
    code_block: StyleRefinement,
    table: StyleRefinement,
    table_head: StyleRefinement,
    table_cell: StyleRefinement,
    inline_code: HighlightStyle,
    is_dark: bool,
    // Ferrite knobs (vendor/README.md): every default reproduces upstream.
    headings: [StyleRefinement; 6],
    heading_space_above: Rems,
    heading_space_below: Option<Rems>,
    strong: HighlightStyle,
    link_underline: Option<Hsla>,
    inline_code_font: Option<SharedString>,
    inline_code_wash: Option<InlineCodeWash>,
    blockquote: StyleRefinement,
    rule: StyleRefinement,
    list_bullet: StyleRefinement,
    list_ordinal: StyleRefinement,
    prose_max_width: Option<Pixels>,
    prose_wrap: Option<TextWrap>,
    list_hang: Option<ListHang>,
    list_item_gap: Pixels,
    link_underline_on_hover: bool,
    link_focus: Option<Hsla>,
    numeric_columns_right: bool,
    trailing_column_w: Option<Pixels>,
    image: StyleRefinement,
    image_gap: Pixels,
}

/// A fixed hang for list text: markers right-aligned in a box `width` wide,
/// `gap` short of the text. A marker wider than the box widens it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ListHang {
    /// Where item text starts, from the list's own left edge.
    pub width: Pixels,
    /// The space between a marker's right edge and the text.
    pub gap: Pixels,
}

/// A rounded ground painted under inline code runs, per wrapped line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InlineCodeWash {
    /// The ground's color, normally translucent.
    pub color: Hsla,
    /// Its corner radius.
    pub radius: Pixels,
    /// How far it reaches past the run's first and last glyph.
    pub overhang: Pixels,
    /// Room laid out either side of the run (CSS inline padding), so the
    /// text after it moves along; `0` paints the ground over its
    /// neighbours' space instead.
    pub pad: Pixels,
    /// How far it stays inside the line box, top and bottom.
    pub inset_y: Pixels,
    /// A 1px ring inside its edge, if any.
    pub ring: Option<Hsla>,
}

/// The inline-code marker carried in a highlight: a zero fade, which changes
/// no pixel and survives `HighlightStyle::highlight` merges, so run builders
/// can find code runs without a second range list.
pub(crate) const INLINE_CODE_MARK: Option<f32> = Some(0.);

impl PartialEq for TextViewStyle {
    fn eq(&self, other: &Self) -> bool {
        self.paragraph_gap == other.paragraph_gap
            && self.foreground == other.foreground
            && self.muted_foreground == other.muted_foreground
            && self.link == other.link
            && self.selection == other.selection
            && self.code_background == other.code_background
            && self.border == other.border
            && self.heading_base_font_size == other.heading_base_font_size
            && match (&self.heading_font_size, &other.heading_font_size) {
                (Some(left), Some(right)) => (1..=6).all(|level| {
                    left(level, self.heading_base_font_size)
                        == right(level, other.heading_base_font_size)
                }),
                (None, None) => true,
                _ => false,
            }
            && self.code_block == other.code_block
            && self.table == other.table
            && self.table_head == other.table_head
            && self.table_cell == other.table_cell
            && self.inline_code == other.inline_code
            && self.is_dark == other.is_dark
            && self.headings == other.headings
            && self.heading_space_above == other.heading_space_above
            && self.heading_space_below == other.heading_space_below
            && self.strong == other.strong
            && self.link_underline == other.link_underline
            && self.inline_code_font == other.inline_code_font
            && self.inline_code_wash == other.inline_code_wash
            && self.blockquote == other.blockquote
            && self.rule == other.rule
            && self.list_bullet == other.list_bullet
            && self.list_ordinal == other.list_ordinal
            && self.prose_max_width == other.prose_max_width
            && self.prose_wrap == other.prose_wrap
            && self.list_hang == other.list_hang
            && self.list_item_gap == other.list_item_gap
            && self.link_underline_on_hover == other.link_underline_on_hover
            && self.link_focus == other.link_focus
            && self.numeric_columns_right == other.numeric_columns_right
            && self.trailing_column_w == other.trailing_column_w
            && self.image == other.image
            && self.image_gap == other.image_gap
    }
}

impl Default for TextViewStyle {
    fn default() -> Self {
        Self::from_colors(&ColorTokens::light(), false)
    }
}

impl TextViewStyle {
    /// Derives rich-text colors from Base semantic theme tokens.
    pub fn from_theme(theme: &crate::Theme) -> Self {
        Self::from_colors(
            &theme.tokens.colors,
            theme.appearance == crate::ThemeAppearance::Dark,
        )
    }

    /// Derives rich-text colors from one palette.
    ///
    /// Rich text needs a handful of roles the palette does not name directly —
    /// a code background, a link color — so they are mapped here once instead
    /// of at every call site.
    fn from_colors(colors: &ColorTokens, is_dark: bool) -> Self {
        Self {
            foreground: colors.foreground,
            muted_foreground: colors.muted_foreground,
            link: colors.primary,
            selection: colors.selection,
            code_background: colors.accent,
            border: colors.border,
            paragraph_gap: rems(1.),
            heading_base_font_size: px(14.),
            heading_font_size: None,
            code_block: StyleRefinement::default(),
            table: StyleRefinement::default(),
            table_head: StyleRefinement::default(),
            table_cell: StyleRefinement::default(),
            inline_code: HighlightStyle {
                background_color: Some(colors.accent),
                ..Default::default()
            },
            is_dark,
            headings: Default::default(),
            heading_space_above: rems(0.),
            heading_space_below: None,
            strong: HighlightStyle {
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            },
            link_underline: None,
            inline_code_font: None,
            inline_code_wash: None,
            blockquote: StyleRefinement::default(),
            rule: StyleRefinement::default(),
            list_bullet: StyleRefinement::default(),
            list_ordinal: StyleRefinement::default(),
            prose_max_width: None,
            prose_wrap: None,
            list_hang: None,
            list_item_gap: px(0.),
            link_underline_on_hover: false,
            link_focus: None,
            numeric_columns_right: false,
            trailing_column_w: None,
            image: StyleRefinement::default(),
            image_gap: px(0.),
        }
    }

    /// Sets the default body-text color.
    pub fn with_foreground(mut self, color: Hsla) -> Self {
        self.foreground = color;
        self
    }

    /// Sets the secondary text color.
    pub fn with_muted_foreground(mut self, color: Hsla) -> Self {
        self.muted_foreground = color;
        self
    }

    /// Sets the link text color.
    pub fn with_link(mut self, color: Hsla) -> Self {
        self.link = color;
        self
    }

    /// Sets the background painted behind selected text.
    ///
    /// Selection quads are painted under the glyphs, so this is normally a
    /// translucent wash rather than a solid fill.
    pub fn with_selection(mut self, color: Hsla) -> Self {
        self.selection = color;
        self
    }

    /// Sets the background of fenced code blocks and table header rows.
    pub fn with_code_background(mut self, color: Hsla) -> Self {
        self.code_background = color;
        self
    }

    /// Sets the color of borders and horizontal rules.
    pub fn with_border(mut self, color: Hsla) -> Self {
        self.border = color;
        self
    }

    /// Sets the gap between Markdown blocks and list items. Defaults to 1 rem.
    /// Nested containers use the same rhythm; final blocks have no trailing gap.
    pub fn with_paragraph_gap(mut self, gap: Rems) -> Self {
        self.paragraph_gap = gap;
        self
    }

    /// Sets the base font size headings are derived from. Defaults to 14px.
    pub fn with_heading_base_font_size(mut self, size: Pixels) -> Self {
        self.heading_base_font_size = size;
        self
    }

    /// Sets the function that resolves a heading's font size.
    ///
    /// The first parameter is the heading level (1-6), the second is
    /// [`Self::heading_base_font_size`].
    pub fn with_heading_font_size<F>(mut self, f: F) -> Self
    where
        F: Fn(u8, Pixels) -> Pixels + Send + Sync + 'static,
    {
        self.heading_font_size = Some(Arc::new(f));
        self
    }

    /// Sets the style refinement for code blocks.
    pub fn with_code_block(mut self, style: StyleRefinement) -> Self {
        self.code_block = style;
        self
    }

    /// Sets the highlight style for inline code spans.
    ///
    /// When `background_color` is `None`, the neutral code background is used,
    /// which keeps [`TextViewStyle::default`] usable without a theme.
    pub fn with_inline_code(mut self, style: HighlightStyle) -> Self {
        self.inline_code = style;
        self
    }

    /// Sets the style refinement for the table container (the bordered wrapper
    /// in wrap mode, the scroll viewport in horizontal-scroll mode).
    ///
    /// Set `overflow_x: scroll` on the refinement for adaptive table layout:
    /// columns fit their content when space allows, shrink (wrapping cell
    /// text) down to a per-column floor when the frame is narrower, and below
    /// that the table scrolls horizontally instead of squeezing further.
    pub fn with_table(mut self, style: StyleRefinement) -> Self {
        self.table = style;
        self
    }

    /// Sets the style refinement for the header row (the first row) of a
    /// table, applied on top of the header background and foreground.
    pub fn with_table_head(mut self, style: StyleRefinement) -> Self {
        self.table_head = style;
        self
    }

    /// Sets the style refinement for each table cell.
    ///
    /// With the scroll table layout, `white_space: nowrap` here keeps cells on
    /// a single line — columns then never shrink and the table scrolls as soon
    /// as the content is wider than the frame.
    pub fn with_table_cell(mut self, style: StyleRefinement) -> Self {
        self.table_cell = style;
        self
    }

    /// Sets whether content-specific assets should use their dark variant.
    pub fn with_dark(mut self, is_dark: bool) -> Self {
        self.is_dark = is_dark;
        self
    }

    /// Refines headings of `level` (1-6), applied after the default size and
    /// weight, so it can set weight, ink and line height.
    pub fn with_heading(mut self, level: u8, style: StyleRefinement) -> Self {
        if let Some(slot) = self.headings.get_mut(level.clamp(1, 6) as usize - 1) {
            *slot = style;
        }
        self
    }

    /// Sets the space above a heading that follows a sibling (a first block
    /// gets none), and optionally the space below a heading in place of the
    /// paragraph gap. Defaults to no space above and the paragraph gap below.
    pub fn with_heading_spacing(mut self, above: Rems, below: Option<Rems>) -> Self {
        self.heading_space_above = above;
        self.heading_space_below = below;
        self
    }

    /// Sets the highlight for `**strong**` runs. Defaults to bold weight.
    pub fn with_strong(mut self, style: HighlightStyle) -> Self {
        self.strong = style;
        self
    }

    /// Sets a link's underline color. `None` (the default) underlines in the
    /// link's own ink.
    pub fn with_link_underline(mut self, color: Option<Hsla>) -> Self {
        self.link_underline = color;
        self
    }

    /// Sets the ring round a link the keyboard has reached. `None` (the
    /// default) rings it in the link's own ink.
    pub fn with_link_focus(mut self, color: Option<Hsla>) -> Self {
        self.link_focus = color;
        self
    }

    /// Draws a link's underline only while the pointer is on the link
    /// (`true`); `false` (the default) underlines every link at rest.
    pub fn with_link_underline_on_hover(mut self, on_hover: bool) -> Self {
        self.link_underline_on_hover = on_hover;
        self
    }

    /// Right-aligns a table column whose body cells are all numbers (`41`,
    /// `-3.5`, `12%`, `1,204`, `3.2k`) when the Markdown left it at the
    /// default alignment (`true`); `false` (the default) keeps it left.
    pub fn with_numeric_columns_right(mut self, right: bool) -> Self {
        self.numeric_columns_right = right;
        self
    }

    /// Ferrite: a scrolling table's first column takes the slack and every
    /// other stands at least `width` wide, at its content's width past
    /// that, with no room after its text (`Some`); `None` (the default)
    /// shares the slack among the columns by their content.
    pub fn with_trailing_column_w(mut self, width: Option<Pixels>) -> Self {
        self.trailing_column_w = width;
        self
    }

    /// Refines the frame a Markdown image is drawn in (its border, width,
    /// ground), after the defaults. The image fills the frame at its own
    /// proportions.
    pub fn with_image(mut self, style: StyleRefinement) -> Self {
        self.image = style;
        self
    }

    /// Ferrite: spacing between split block images and adjacent caption/image
    /// lines within a paragraph. `0` (the default) is upstream.
    pub fn with_image_gap(mut self, gap: Pixels) -> Self {
        self.image_gap = gap;
        self
    }

    /// Sets the font family inline code runs are shaped in. `None` (the
    /// default) keeps the surrounding family.
    pub fn with_inline_code_font(mut self, family: Option<SharedString>) -> Self {
        self.inline_code_font = family;
        self
    }

    /// Paints a rounded ground under inline code instead of the square
    /// highlight background. `None` (the default) keeps the highlight.
    pub fn with_inline_code_wash(mut self, wash: Option<InlineCodeWash>) -> Self {
        self.inline_code_wash = wash;
        self
    }

    /// Refines the blockquote, after its default rail, padding and italic.
    pub fn with_blockquote(mut self, style: StyleRefinement) -> Self {
        self.blockquote = style;
        self
    }

    /// Refines the horizontal rule (default: a 2px bar in the border color).
    pub fn with_rule(mut self, style: StyleRefinement) -> Self {
        self.rule = style;
        self
    }

    /// Refines list markers: bullets and ordinals. Their text refinement also
    /// measures the shared marker column.
    pub fn with_list_markers(mut self, bullet: StyleRefinement, ordinal: StyleRefinement) -> Self {
        self.list_bullet = bullet;
        self.list_ordinal = ordinal;
        self
    }

    /// Holds paragraphs and list items to `width` (a prose measure); code
    /// blocks, tables and rules keep the full width. `None` (the default)
    /// leaves every block at the container's width.
    pub fn with_prose_max_width(mut self, width: Option<Pixels>) -> Self {
        self.prose_max_width = width;
        self
    }

    /// Ferrite: where paragraphs and list items break their lines
    /// (`TextWrap`); headings, code blocks and tables keep the inherited
    /// wrap. `None` (the default) leaves prose on the inherited wrap too.
    pub fn with_prose_wrap(mut self, wrap: Option<TextWrap>) -> Self {
        self.prose_wrap = wrap;
        self
    }

    /// Sets a fixed hang for list text (see [`ListHang`]). `None` (the
    /// default) keeps the measured marker column.
    pub fn with_list_hang(mut self, hang: Option<ListHang>) -> Self {
        self.list_hang = hang;
        self
    }

    /// Ferrite: the space between a tight list's items (a loose list's
    /// items stand the paragraph gap apart). `0` (the default) is upstream.
    pub fn with_list_item_gap(mut self, gap: Pixels) -> Self {
        self.list_item_gap = gap;
        self
    }

    /// The space between a tight list's items.
    pub fn list_item_gap(&self) -> Pixels {
        self.list_item_gap
    }

    /// The prose measure, when set.
    pub fn prose_max_width(&self) -> Option<Pixels> {
        self.prose_max_width
    }

    /// Where prose breaks its lines, when set.
    pub fn prose_wrap(&self) -> Option<TextWrap> {
        self.prose_wrap
    }

    /// The fixed list hang, when set.
    pub fn list_hang(&self) -> Option<ListHang> {
        self.list_hang
    }

    /// The refinement for headings of `level`.
    pub fn heading(&self, level: u8) -> &StyleRefinement {
        &self.headings[level.clamp(1, 6) as usize - 1]
    }

    /// The space above a heading that follows a sibling.
    pub fn heading_space_above(&self) -> Rems {
        self.heading_space_above
    }

    /// The space below a heading, when it replaces the paragraph gap.
    pub fn heading_space_below(&self) -> Option<Rems> {
        self.heading_space_below
    }

    /// The highlight for `**strong**` runs.
    pub fn strong(&self) -> HighlightStyle {
        self.strong
    }

    /// A link's underline color; `None` is the link's ink.
    pub fn link_underline(&self) -> Option<Hsla> {
        self.link_underline
    }

    /// Whether a link is underlined only under the pointer.
    pub fn link_underline_on_hover(&self) -> bool {
        self.link_underline_on_hover
    }

    /// The ring drawn round the link the keyboard is on; `None` (the
    /// default) rings it in the link's own ink.
    pub fn link_focus(&self) -> Option<Hsla> {
        self.link_focus
    }

    /// Whether all-number table columns right-align by default.
    pub fn numeric_columns_right(&self) -> bool {
        self.numeric_columns_right
    }

    /// How wide a table's columns after its first stand at least, when
    /// the first takes the slack (`with_trailing_column_w`).
    pub fn trailing_column_w(&self) -> Option<Pixels> {
        self.trailing_column_w
    }

    /// The refinement on a Markdown image's frame.
    pub fn image(&self) -> StyleRefinement {
        self.image.clone()
    }

    /// Spacing between block images and adjacent lines inside a paragraph.
    pub fn image_gap(&self) -> Pixels {
        self.image_gap
    }

    /// The family inline code is shaped in, when it differs.
    pub fn inline_code_font(&self) -> Option<SharedString> {
        self.inline_code_font.clone()
    }

    /// The rounded ground under inline code, when set.
    pub fn inline_code_wash(&self) -> Option<InlineCodeWash> {
        self.inline_code_wash
    }

    /// The blockquote refinement.
    pub fn blockquote(&self) -> &StyleRefinement {
        &self.blockquote
    }

    /// The horizontal rule refinement.
    pub fn rule(&self) -> &StyleRefinement {
        &self.rule
    }

    /// The list marker refinement for ordered (`true`) or bullet lists.
    pub fn list_marker(&self, ordered: bool) -> &StyleRefinement {
        if ordered {
            &self.list_ordinal
        } else {
            &self.list_bullet
        }
    }

    /// The default body-text color.
    pub fn foreground(&self) -> Hsla {
        self.foreground
    }

    /// The secondary text color.
    pub fn muted_foreground(&self) -> Hsla {
        self.muted_foreground
    }

    /// The link text color.
    pub fn link(&self) -> Hsla {
        self.link
    }

    /// The background painted behind selected text.
    pub fn selection(&self) -> Hsla {
        self.selection
    }

    /// The background of fenced code blocks and table header rows.
    pub fn code_background(&self) -> Hsla {
        self.code_background
    }

    /// The color of borders and horizontal rules.
    pub fn border(&self) -> Hsla {
        self.border
    }

    /// The gap between paragraphs.
    pub fn paragraph_gap(&self) -> Rems {
        self.paragraph_gap
    }

    /// The base font size headings are derived from.
    pub fn heading_base_font_size(&self) -> Pixels {
        self.heading_base_font_size
    }

    /// The size this style gives a heading of `level`, when it resolves
    /// heading sizes itself.
    ///
    /// `None` means the caller keeps whatever size it had already derived from
    /// [`Self::heading_base_font_size`].
    pub fn heading_font_size(&self, level: u8) -> Option<Pixels> {
        self.heading_font_size
            .as_ref()
            .map(|f| f(level, self.heading_base_font_size))
    }

    /// The style refinement for code blocks.
    pub fn code_block(&self) -> &StyleRefinement {
        &self.code_block
    }

    /// The style refinement for the table container.
    pub fn table(&self) -> &StyleRefinement {
        &self.table
    }

    /// The style refinement for table header rows.
    pub fn table_head(&self) -> &StyleRefinement {
        &self.table_head
    }

    /// The style refinement for table cells.
    pub fn table_cell(&self) -> &StyleRefinement {
        &self.table_cell
    }

    /// The highlight style for inline code, before the code-background
    /// fallback in [`Self::inline_code_highlight`] applies.
    pub fn inline_code(&self) -> HighlightStyle {
        self.inline_code
    }

    /// Whether content-specific assets should use their dark variant.
    pub fn is_dark(&self) -> bool {
        self.is_dark
    }

    /// Returns the [`HighlightStyle`] to use for inline code, falling back to
    /// the code background when no custom background was supplied.
    ///
    /// With a wash configured the square background is dropped (the wash is
    /// painted instead), and with a wash or a code font the run carries
    /// [`INLINE_CODE_MARK`] so run builders can find it.
    pub(crate) fn inline_code_highlight(&self) -> HighlightStyle {
        let mut style = self.inline_code;
        if self.inline_code_wash.is_some() {
            style.background_color = None;
        } else if style.background_color.is_none() {
            style.background_color = Some(self.code_background);
        }
        if self.inline_code_wash.is_some() || self.inline_code_font.is_some() {
            style.fade_out = INLINE_CODE_MARK;
        }
        style
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_layout_fingerprint_covers_callback_table_and_theme_fields() {
        let base = TextViewStyle::default();
        let heading = base.clone().with_heading_font_size(|_, size| size);
        assert!(heading == base.clone().with_heading_font_size(|_, size| size));
        assert!(heading != base.clone().with_heading_font_size(|_, size| size * 2.));

        let mut table = StyleRefinement::default();
        table.text.white_space = Some(gpui::WhiteSpace::Nowrap);
        assert!(base != base.clone().with_table_cell(table));

        assert!(base != base.clone().with_dark(true));
    }

    #[test]
    fn ferrite_knobs_default_to_upstream_and_join_the_fingerprint() {
        let base = TextViewStyle::default();
        assert_eq!(base.strong().font_weight, Some(FontWeight::BOLD));
        assert_eq!(base.heading(1), &StyleRefinement::default());
        assert_eq!(base.heading_space_above(), rems(0.));
        assert_eq!(base.heading_space_below(), None);
        assert_eq!(base.link_underline(), None);
        assert_eq!(base.inline_code_font(), None);
        assert_eq!(base.inline_code_highlight().fade_out, None);
        assert!(base.clone() == base);
        let heading = gpui::Styled::font_weight(StyleRefinement::default(), FontWeight::SEMIBOLD);
        assert!(base != base.clone().with_heading(2, heading.clone()));
        assert_eq!(base.clone().with_heading(2, heading.clone()).heading(2), &heading);
        assert!(base != base.clone().with_heading_spacing(rems(1.), None));
        assert!(base != base.clone().with_strong(HighlightStyle::default()));
        assert!(base != base.clone().with_link_underline(Some(gpui::red())));
        assert!(!base.link_underline_on_hover());
        assert!(!base.numeric_columns_right());
        assert!(base != base.clone().with_link_underline_on_hover(true));
        assert!(base != base.clone().with_numeric_columns_right(true));
        assert!(base != base.clone().with_image(gpui::Styled::w(StyleRefinement::default(), px(10.))));
        assert_eq!(base.image_gap(), px(0.));
        assert!(base != base.clone().with_image_gap(px(8.)));
        assert!(base != base.clone().with_inline_code_font(Some("Mono".into())));
        assert!(base != base.clone().with_blockquote(heading.clone()));
        assert!(base != base.clone().with_rule(heading.clone()));
        assert!(base != base.clone().with_list_markers(heading.clone(), Default::default()));
        assert_eq!(base.prose_max_width(), None);
        assert_eq!(base.list_hang(), None);
        assert_eq!(base.list_item_gap(), px(0.));
        assert!(base != base.clone().with_list_item_gap(px(4.)));
        assert!(base != base.clone().with_prose_max_width(Some(px(570.))));
        assert!(
            base != base.clone().with_list_hang(Some(ListHang {
                width: px(28.),
                gap: px(6.),
            }))
        );
    }

    #[test]
    fn a_code_wash_replaces_the_square_background_and_marks_the_run() {
        let wash = InlineCodeWash {
            color: gpui::red(),
            radius: px(4.),
            overhang: px(2.),
            pad: px(0.),
            inset_y: px(1.),
            ring: None,
        };
        let style = TextViewStyle::default().with_inline_code_wash(Some(wash));
        let code = style.inline_code_highlight();
        assert_eq!(code.background_color, None);
        assert_eq!(code.fade_out, INLINE_CODE_MARK);
        // The marker survives a merge with bold, as the paragraph builder does.
        let merged = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            ..Default::default()
        }
        .highlight(code);
        assert_eq!(merged.fade_out, INLINE_CODE_MARK);
    }

    #[test]
    fn cloning_preserves_the_same_heading_callback_fingerprint() {
        let style = TextViewStyle::default().with_heading_font_size(|_, size| size);
        assert!(style == style.clone());
    }

    #[test]
    fn default_style_is_readable_without_an_application_theme() {
        let style = TextViewStyle::default();

        assert_eq!(style.foreground().a, 1.0);
        assert_eq!(style.link().a, 1.0);
        assert!(style.selection().a > 0.0);
        assert!(style.inline_code().background_color.is_some());
        assert!(style.code_background().a > 0.0);
        assert!(style.border().a > 0.0);
        assert_eq!(style.code_block().corner_radii.top_left, None);
        assert_eq!(style.code_block().corner_radii.top_right, None);
        assert_eq!(style.code_block().corner_radii.bottom_left, None);
        assert_eq!(style.code_block().corner_radii.bottom_right, None);
    }

    #[test]
    fn heading_font_size_resolves_through_the_installed_callback() {
        let style = TextViewStyle::default();
        assert_eq!(style.heading_font_size(1), None);

        let style = style.with_heading_font_size(|level, base| base * (7. - level as f32));
        assert_eq!(style.heading_font_size(1), Some(px(14.) * 6.));
        assert_eq!(style.heading_font_size(6), Some(px(14.)));
    }

    #[test]
    fn inline_code_falls_back_to_the_code_background() {
        let style = TextViewStyle::default()
            .with_code_background(gpui::rgb(0x123456).into())
            .with_inline_code(HighlightStyle::default());

        assert_eq!(
            style.inline_code_highlight().background_color,
            Some(gpui::rgb(0x123456).into())
        );
    }

    #[test]
    fn from_theme_maps_base_semantic_tokens() {
        let mut theme = crate::Theme::default();
        theme.tokens.colors.foreground = gpui::rgb(0x112233).into();
        theme.tokens.colors.muted_foreground = gpui::rgb(0x445566).into();
        theme.tokens.colors.primary = gpui::rgb(0x3366ff).into();
        theme.tokens.colors.accent = gpui::rgb(0xddeeff).into();
        theme.tokens.colors.border = gpui::rgb(0x778899).into();
        theme.tokens.colors.selection = gpui::rgb(0x55a0fc).into();

        let style = TextViewStyle::from_theme(&theme);
        assert_eq!(style.foreground(), theme.tokens.colors.foreground);
        assert_eq!(style.link(), theme.tokens.colors.primary);
        assert_eq!(style.selection(), theme.tokens.colors.selection);
        assert_eq!(style.code_background(), theme.tokens.colors.accent);
        assert_eq!(style.border(), theme.tokens.colors.border);
    }
}
