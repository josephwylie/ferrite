//! The operator's prompt row: its words, skills, chips and images, and
//! a wake's notice row.

use super::*;
use super::block::RowCx;
use super::work_row::StepControl;

/// What a prompt's text is: its words as one literal run, or — with
/// attachments that chip, or `code` quoted in backticks — Markdown whose
/// links are the inline chips, so a chip flows right after the words and
/// wraps only when it does not fit, and whose code spans are code chips.
pub enum PromptText {
    Literal(String),
    Markdown(String),
}

/// A prompt line as its bubble draws (and copies) it, and the files it
/// carries: an image is its thumbnail, so only its other files chip. The
/// quotes leading it are not its words: they draw as Quote rows over it.
pub fn prompt_text(
    line: &str,
    skills: &[ferrite_core::SessionCommand],
) -> (PromptText, Vec<std::path::PathBuf>) {
    let words = ferrite_core::replies::split(line).1;
    let (text, files, _) = ferrite_core::browser_annotations::split(String::from(words));
    let chipped: Vec<_> = files
        .iter()
        .filter(|path| !crate::image_viewer::is_image(path))
        .cloned()
        .collect();
    let quotes_code = text
        .split('\n')
        .any(|line| code_spans(line).iter().any(|(code, _)| *code));
    let names_skill = text
        .split_whitespace()
        .any(|word| skill_named(word, skills).is_some());
    if chipped.is_empty() && !quotes_code && !names_skill {
        return (PromptText::Literal(text), files);
    }
    (
        PromptText::Markdown(prompt_markdown(&text, &chipped, skills)),
        files,
    )
}

/// The prompt's words with every Markdown character escaped (they are the
/// operator's own, never markup) but for their code spans, which stay code
/// (Claude draws them as chips); hard breaks where they broke the line,
/// then one `ferrite-chip:` link per file, which the bubble renders as its
/// chip (`prompt_chip`).
fn prompt_markdown(
    text: &str,
    files: &[std::path::PathBuf],
    skills: &[ferrite_core::SessionCommand],
) -> String {
    let mut out = String::with_capacity(text.len() + 64);
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            out.push_str("\\\n");
        }
        for (code, span) in code_spans(line) {
            if code {
                out.push_str(span);
                continue;
            }
            // Words and the space between them: a word that names a skill
            // is its link (`skill_token`), the rest is escaped.
            for (word, is_word) in words_of(span) {
                match skill_named(word, skills).filter(|_| is_word) {
                    Some(skill) => {
                        out.push_str("[\\/");
                        escape_into(&mut out, &skill.name);
                        out.push_str("](<ferrite-skill:");
                        out.push_str(&skill.name);
                        out.push_str(">)");
                    }
                    None => escape_into(&mut out, word),
                }
            }
        }
    }
    for path in files {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        if !out.is_empty() {
            out.push(' ');
        }
        out.push('[');
        for ch in name.chars() {
            if ch.is_ascii_punctuation() {
                out.push('\\');
            }
            out.push(ch);
        }
        out.push_str("](<ferrite-chip:");
        out.push_str(&path.display().to_string());
        out.push_str(">)");
    }
    out
}

/// `text` with every Markdown character escaped.
fn escape_into(out: &mut String, text: &str) {
    for ch in text.chars() {
        if ch.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(ch);
    }
}

/// `text` cut into its words and the whitespace between them, in order,
/// each with whether it is a word.
fn words_of(text: &str) -> Vec<(&str, bool)> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_word = false;
    for (at, ch) in text.char_indices() {
        if ch.is_whitespace() == in_word {
            if at > start {
                parts.push((&text[start..at], in_word));
            }
            start = at;
            in_word = !in_word;
        }
    }
    if start < text.len() {
        parts.push((&text[start..], in_word));
    }
    parts
}

/// The skill a word names: `/name` for one of the Session's `skills`.
fn skill_named<'a>(
    word: &str,
    skills: &'a [ferrite_core::SessionCommand],
) -> Option<&'a ferrite_core::SessionCommand> {
    let name = word.strip_prefix('/')?;
    skills.iter().find(|skill| skill.name == name)
}

/// A skill in a sent prompt, the Composer's token (T3's
/// `SkillInlineText`): the cube (`icons::BOX`, 1em) then the name at
/// `W_LABEL` in `MERGED`, on no ground, underlined under the pointer,
/// and a card above it: the full name in `TEXT_2`, the catalogue's
/// description, and `View instructions` where the skill names its
/// SKILL.md, which a click opens.
pub(crate) fn skill_token(
    label: &str,
    skill: &ferrite_core::SessionCommand,
    window: &mut gpui::Window,
) -> (gpui::Size<gpui::Pixels>, AnyElement) {
    let label = label.trim_start_matches(['/', '$']).to_string();
    let mut style = window.text_style();
    style.font_weight = theme::W_LABEL;
    let size = style.font_size.to_pixels(window.rem_size());
    let shaped = window.text_system().shape_line(
        SharedString::from(label.clone()),
        size,
        &[style.to_run(label.len())],
        None,
    );
    let icon_side = f32::from(size);
    let gap = icon_side * theme::TOKEN_ICON_GAP_EM;
    let width = shaped.width() + px(icon_side + gap);
    let line = window.line_height();
    let name = skill.name.clone();
    let mut body = skill.description.clone();
    if skill.path.is_some() {
        body.push_str("\n\nView instructions");
    }
    let instructions = skill.path.clone().map(std::path::PathBuf::from);
    let element = div()
        .id(SharedString::from(format!("prompt-skill-{name}")))
        .debug_selector({
            let name = name.clone();
            move || format!("prompt-skill-{name}")
        })
        .flex()
        .items_center()
        .gap(px(gap))
        .w(width)
        .h(line)
        .font_weight(theme::W_LABEL)
        .text_color(rgb(theme::MERGED))
        .whitespace_nowrap()
        .hover(|style| style.underline())
        .when_some(instructions, |token, path| {
            token
                .cursor_pointer()
                .on_click(move |_, _, cx| cx.open_with_system(&path))
        })
        .tooltip(ferrite_ui::menu::tooltip_card(
            format!("${name}"),
            body,
            theme::SKILL_TIP_W,
        ))
        .child(ferrite_ui::icons::icon(
            ferrite_ui::icons::BOX,
            icon_side,
            theme::MERGED,
        ))
        .child(SharedString::from(label))
        .into_any_element();
    (gpui::size(width, line), element)
}

/// A line cut into its code spans (`true`, backticks and all) and the
/// words between them, in order: as CommonMark reads a code span, a run of
/// backticks closed by the next run of the same length. A run never
/// closed is words.
fn code_spans(line: &str) -> Vec<(bool, &str)> {
    let ticks = |at: usize| line[at..].bytes().take_while(|&b| b == b'`').count();
    let mut spans = Vec::new();
    let (mut words, mut at) = (0, 0);
    while let Some(found) = line[at..].find('`') {
        let open = at + found;
        let run = ticks(open);
        let mut search = open + run;
        let close = loop {
            let Some(found) = line[search..].find('`') else {
                break None;
            };
            let start = search + found;
            let length = ticks(start);
            if length == run {
                break Some(start + length);
            }
            search = start + length;
        };
        let Some(end) = close else {
            at = open + run;
            continue;
        };
        if words < open {
            spans.push((false, &line[words..open]));
        }
        spans.push((true, &line[open..end]));
        (words, at) = (end, end);
    }
    if words < line.len() {
        spans.push((false, &line[words..]));
    }
    spans
}

/// A prompt's words in the selection: its literal run or its Markdown with
/// its chips, in `TEXT`. `None` for a prompt of attachments alone.
fn prompt_words(
    block: &Block,
    text: PromptText,
    gallery: &std::sync::Arc<[std::path::PathBuf]>,
    row_cx: &RowCx,
) -> Option<AnyElement> {
    Some(match text {
        PromptText::Literal(words) if words.is_empty() => return None,
        PromptText::Literal(words) => div()
            .min_w_0()
            .child(row_cx.selection.line(block.id, words, Vec::new()))
            .into_any_element(),
        PromptText::Markdown(source) => row_cx
            .selection
            .markdown(block.id, source)
            .ink(TEXT)
            .skills(row_cx.skills.into())
            .chips(row_cx.preview.clone(), gallery.clone())
            .into_any_element(),
    })
}

/// A prompt's images, in its order: what a chip or a thumbnail opens
/// among (← → step through them).
fn prompt_gallery(files: &[std::path::PathBuf]) -> std::sync::Arc<[std::path::PathBuf]> {
    files
        .iter()
        .filter(|path| crate::image_viewer::is_image(path))
        .cloned()
        .collect()
}

/// How a prompt's bubble sits: its foot (the `S7` under it at the reading
/// size, where its actions hang), and a long prompt's clamp
/// (`prompt_clamps`) with the toggle under it that opens and shuts it.
#[derive(Default)]
pub(crate) struct PromptFace {
    pub foot: f32,
    pub clamp: Option<PromptClamp>,
    /// Where each of its Quote rows was cited from, by row.
    pub sources: Vec<Option<crate::attachments::QuoteSource>>,
}

/// A long prompt's clamp: whether it is open, and its toggle.
pub(crate) struct PromptClamp {
    pub open: bool,
    pub toggle: AnyElement,
}

/// Whether a prompt's words clamp (T3's `shouldCollapseUserMessage`):
/// over `PROMPT_CLAMP_CHARS` characters or `PROMPT_CLAMP_LINES` lines of
/// what its bubble shows.
pub(crate) fn prompt_clamps(line: &str) -> bool {
    let words = ferrite_core::prompt_files::split(line.to_owned()).0;
    let words = ferrite_core::replies::split(&words).1;
    !words.trim().is_empty()
        && (words.chars().count() > theme::PROMPT_CLAMP_CHARS
            || words.split('\n').count() > theme::PROMPT_CLAMP_LINES)
}

/// A wake row's icon, as T3's `workEntryIconName` picks a notification's:
/// the alert for a failure, else its source's.
fn wake_icon(wake: &ferrite_core::wake::WakeNote) -> ferrite_core::transcript::tools::ToolIcon {
    use ferrite_core::transcript::tools::ToolIcon;
    use ferrite_core::wake::{Outcome, Source};
    match (wake.outcome, wake.source) {
        (Outcome::Failed, _) => ToolIcon::Alert,
        (_, Source::PrWatch) => ToolIcon::Eye,
        (_, Source::Delegates) => ToolIcon::Bot,
    }
}

/// A prompt the Server sent on its own (T3's notification work row,
/// `WorkEntryLogRow`): never the operator's bubble. Its summary on one line
/// (`#412: checks failed, new comments`) in an update's ink, by the eye of
/// a watch or the bot of Delegates (T3's `workEntryIconName`), or the alert
/// when the news is a failure; opened, the whole text it woke the agent
/// with, under its label (`tools::step_body`).
pub(super) fn wake_row(
    block: &Block,
    wake: &ferrite_core::wake::WakeNote,
    text: &str,
    row_cx: &RowCx,
    expanded: bool,
    control: StepControl,
    cx: &gpui::App,
) -> AnyElement {
    let selection = row_cx.selection;
    let summary = SharedString::from(wake.summary.clone());
    let header = work_row::work_row(work_row::WorkRow {
        key: SharedString::from(format!("wake-row-{:?}", block.id)),
        icon: wake_icon(wake),
        mark: None,
        failed: false,
        error: false,
        label: div()
            .debug_selector(|| "wake-summary".into())
            .min_w_0()
            .truncate()
            .child(selection.line(block.id, summary, Vec::new()))
            .into_any_element(),
        tail: None,
        at: block.sent_at.clone().or_else(|| block.at.clone()),
        open: Some(expanded),
        control,
        link: None,
    }, cx);
    let body = expanded.then(|| {
        super::tools::step_body()
            .debug_selector(|| "wake-body".into())
            .text_color(rgb(TEXT))
            .child(selection.markdown(block.id, text.trim().to_owned()))
    });
    div()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .child(header)
        .children(body)
        .into_any_element()
}

/// The prompt echo (the prototype's `.turn`): right-aligned, the
/// operator's words in a `HOVER` bubble at `R_CARD` that shrinks to them
/// (never wider than `PROMPT_BUBBLE_MAX_W` of the column), `FONT_UI`
/// `TEXT` at body weight with its non-image files' chips flowing inline
/// after them; its images as thumbnails over it, `S3` apart. `actions`
/// (the transcript's: its send time and Edit) hang in its foot on its right
/// edge. The passages it quoted stand over the bubble as their Quote rows.
pub(crate) fn prompt_row(
    block: &Block,
    line: &str,
    row_cx: &RowCx,
    face: PromptFace,
    actions: Option<AnyElement>,
) -> AnyElement {
    let (words, other_files, annotations) =
        ferrite_core::browser_annotations::split(line.to_owned());
    let visible = ferrite_core::prompt_files::compose(&words, &other_files);
    let (text, files) = prompt_text(&visible, row_cx.skills);
    let gallery = prompt_gallery(&files);
    // The passages it replied to, as their Quote rows (Claude's).
    let mut sources = face.sources.into_iter();
    let quotes: Vec<_> = ferrite_core::replies::split(line)
        .0
        .into_iter()
        .enumerate()
        .map(|(index, reply)| {
            let source = sources.next().flatten();
            div()
                .max_w(relative(theme::PROMPT_BUBBLE_MAX_W))
                .min_w_0()
                .child(crate::attachments::quote_row(index, reply, source))
        })
        .collect();
    let clamped = face.clamp.as_ref().is_some_and(|clamp| !clamp.open);
    let bubble = prompt_words(block, text, &gallery, row_cx).map(|words| {
        prompt_bubble()
            .debug_selector(|| "transcript-prompt".into())
            .when(clamped, |bubble| bubble.relative())
            .child(
                div()
                    .min_w_0()
                    .when(clamped, |words| {
                        words
                            .debug_selector(|| "transcript-prompt-clamped".into())
                            .max_h(px(theme::PROMPT_CLAMP_H))
                            .overflow_hidden()
                    })
                    .child(words),
            )
            .when(clamped, |bubble| {
                bubble.child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(px(theme::S5))
                        .child(ferrite_ui::components::fade(
                            theme::HOVER.into(),
                            true,
                            theme::PROMPT_CLAMP_FADE,
                            &[(0., 0.), (1., 1.)],
                        )),
                )
            })
    });
    // A clamped bubble and its toggle stand `S3` apart.
    let bubble = match face.clamp {
        Some(clamp) => Some(
            div()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(theme::S3))
                .w_full()
                .min_w_0()
                .children(bubble)
                .child(clamp.toggle)
                .into_any_element(),
        ),
        None => bubble.map(IntoElement::into_any_element),
    };
    let images: Vec<_> = gallery
        .iter()
        .enumerate()
        .map(|(index, path)| inline_image(block.id, index, path, &gallery, row_cx.preview))
        .collect();
    // The images stand over the bubble, right edges level (`.turn`).
    let message = div()
        .flex()
        .flex_col()
        .items_end()
        .gap(px(theme::S3))
        .w_full()
        .min_w_0()
        .when(!images.is_empty(), |row| {
            row.child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(theme::S3))
                    .max_w_full()
                    .children(images),
            )
        })
        .when(!annotations.is_empty(), |message| {
            message.child(
                crate::attachments::Attachments::new(
                    "sent-browser-annotations",
                    vec![],
                    row_cx.preview,
                )
                .annotations(annotations),
            )
        })
        .children(quotes)
        .children(bubble);
    // Its actions hang from the bubble's foot on its right edge (`.hact`),
    // over the gap to the next block.
    let foot = div().relative().w_full().h(px(face.foot)).children(
        actions.map(|actions| div().absolute().top_0().right_0().child(actions)),
    );
    div()
        .id(SharedString::from(format!("prompt-{:?}", block.id)))
        .relative()
        .flex()
        .flex_col()
        .items_end()
        .w_full()
        .min_w_0()
        .child(message)
        .child(foot)
        .into_any_element()
}

/// The prompt's bubble (T3's): `HOVER` at
/// `R_CARD`, shrinking to its words in `FONT_UI` `TEXT` at body
/// weight, never wider than `PROMPT_BUBBLE_MAX_W` of the column.
fn prompt_bubble() -> Div {
    div()
        .max_w(relative(theme::PROMPT_BUBBLE_MAX_W))
        .min_w_0()
        .py(px(theme::S4))
        .px(px(theme::S5))
        .bg(theme::HOVER)
        .rounded(px(theme::R_CARD))
        .font_family(theme::FONT_UI)
        .font_weight(theme::W_BODY)
        .text_color(rgb(TEXT))
}

/// Open a sent file in the Pane's preview (the Panel's Preview tab), an
/// image stepping among its prompt's `gallery`.
fn open_file(
    path: &std::path::Path,
    gallery: &[std::path::PathBuf],
    preview: &crate::preview::Preview,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) {
    preview.open(path.to_path_buf(), None, gallery, window, cx);
}

/// A prompt's file as its bubble's inline chip (SPEC §5.4): the 12px image
/// mark (or the file mark), a cell, the name, all `TEXT`, on
/// `SEL` at `R_CTL` with a cell of padding each side. A click opens it (an
/// image in the Pane's preview, in the Panel, among its prompt's `gallery`).
/// Sized for the Markdown flow that places it: monospace cells at the size
/// it is drawn in, its name set in `FONT_CODE` so it fills them.
pub(crate) fn prompt_chip(
    path: std::path::PathBuf,
    label: &str,
    preview: &crate::preview::Preview,
    gallery: &std::sync::Arc<[std::path::PathBuf]>,
    window: &mut gpui::Window,
    _cx: &mut gpui::App,
) -> (gpui::Size<gpui::Pixels>, AnyElement) {
    let size = f32::from(window.text_style().font_size.to_pixels(window.rem_size()));
    let cell = theme::tx_cell(size);
    let line = window.line_height();
    let width = 3.0 * cell + theme::ICON_SM + label.chars().count() as f32 * cell;
    let image = crate::image_viewer::is_image(&path);
    let host = preview.clone();
    let gallery = gallery.clone();
    let open = path.clone();
    let element = div()
        .id(SharedString::from(format!(
            "prompt-chip-{}",
            path.display()
        )))
        .debug_selector({
            let name = label.to_string();
            move || format!("prompt-chip-{name}")
        })
        .flex()
        .items_center()
        .gap(px(cell))
        .w(px(width))
        .h(line)
        .px(px(cell))
        .bg(theme::SEL)
        .rounded(px(theme::R_CTL))
        .cursor_pointer()
        .whitespace_nowrap()
        .font_family(theme::FONT_CODE)
        .font_weight(theme::W_BODY)
        .text_color(rgb(TEXT))
        .child(icon(
            if image { icons::IMAGE } else { icons::FILE },
            theme::ICON_SM,
            TEXT,
        ))
        // The chip is sized in whole cells; the label never cuts (a
        // measured run rounds up past its cells by a fraction of a pixel).
        .child(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .child(SharedString::from(label.to_string())),
        )
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            open_file(&open, &gallery, &host, window, cx);
        });
    (gpui::size(px(width), line), element.into_any_element())
}

/// A sent image over its prompt's bubble (Claude's): its card
/// (`attachments::thumbnail`) at the picture's own proportions, no larger
/// than `THUMB_MAX_W` × `THUMB_MAX_H` nor its own size (covering that box
/// when its header cannot be read). A click opens it in the lightbox,
/// among its prompt's `gallery`.
fn inline_image(
    block: BlockId,
    index: usize,
    path: &std::path::Path,
    gallery: &std::sync::Arc<[std::path::PathBuf]>,
    preview: &crate::preview::Preview,
) -> AnyElement {
    // Whole pixels, so the ring sits on the pixel grid.
    let local = preview.attachment_local(path);
    let size = match local.as_deref().and_then(image_facts).and_then(|facts| facts.size) {
        Some((w, h)) if w > 0 && h > 0 => {
            let scale = (theme::THUMB_MAX_W / w as f32)
                .min(theme::THUMB_MAX_H / h as f32)
                .min(1.0);
            (
                (w as f32 * scale).round().max(1.0),
                (h as f32 * scale).round().max(1.0),
            )
        }
        _ => (theme::THUMB_MAX_W, theme::THUMB_MAX_H),
    };
    image_card(block, index, path, gallery, preview, size)
}

/// An image's card `size` large (`attachments::remote_thumbnail`), named
/// `sent-image`: a click opens it in the lightbox, among `gallery`.
pub(super) fn image_card(
    block: BlockId,
    index: usize,
    path: &std::path::Path,
    gallery: &std::sync::Arc<[std::path::PathBuf]>,
    preview: &crate::preview::Preview,
    size: (f32, f32),
) -> AnyElement {
    let host = preview.clone();
    let gallery = gallery.clone();
    let open = path.to_path_buf();
    crate::attachments::remote_thumbnail(
        SharedString::from(format!("sent-image-{block:?}-{index}")),
        path,
        preview,
        size,
    )
    .debug_selector(|| "sent-image".into())
    .cursor_pointer()
    .on_click(move |_, window, cx| {
        cx.stop_propagation();
        open_file(&open, &gallery, &host, window, cx);
    })
    .into_any_element()
}

/// An image's caption: `nav-jitter.png · 580×320 · 41 KB` (its name alone
/// when the header could not be read).
pub(crate) fn image_caption(name: &str, facts: Option<ImageFacts>) -> String {
    let mut caption = vec![name.to_string()];
    if let Some(facts) = facts {
        if let Some((width, height)) = facts.size {
            caption.push(format!("{width}\u{d7}{height}"));
        }
        caption.push(text::byte_size(facts.bytes as usize));
    }
    caption.join(" \u{b7} ")
}

/// What an image caption says about the file: its size on disk and, when
/// its header is one the reader knows, its pixel size. Without a pixel size
/// the image is still drawn: the decoder, not this reader, decides whether
/// it can be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ImageFacts {
    pub size: Option<(u32, u32)>,
    pub bytes: u64,
}

/// A file as it stood when its facts were read: a changed file reads again.
type Stamp = (u64, Option<std::time::SystemTime>);

thread_local! {
    /// Image headers are read once per version of a file: a caption is
    /// drawn every frame its row is on screen.
    static IMAGE_FACTS: std::cell::RefCell<HashMap<std::path::PathBuf, (Stamp, ImageFacts)>> =
        std::cell::RefCell::new(HashMap::new());
}

/// An image file's facts, or `None` when it cannot be read: missing, or not
/// a file.
pub(crate) fn image_facts(path: &std::path::Path) -> Option<ImageFacts> {
    let meta = std::fs::metadata(path).ok().filter(|meta| meta.is_file())?;
    let stamp = (meta.len(), meta.modified().ok());
    IMAGE_FACTS.with(|cache| {
        if let Some((seen, facts)) = cache.borrow().get(path) {
            if *seen == stamp {
                return Some(*facts);
            }
        }
        let facts = read_image_facts(path, meta.len())?;
        cache
            .borrow_mut()
            .insert(path.to_path_buf(), (stamp, facts));
        Some(facts)
    })
}

fn read_image_facts(path: &std::path::Path, bytes: u64) -> Option<ImageFacts> {
    use std::io::Read as _;
    let mut head = Vec::with_capacity(64 * 1024);
    std::fs::File::open(path)
        .ok()?
        .take(64 * 1024)
        .read_to_end(&mut head)
        .ok()?;
    Some(ImageFacts {
        size: image_size(&head),
        bytes,
    })
}

/// An image's pixel size from the first bytes of its file.
fn image_size(head: &[u8]) -> Option<(u32, u32)> {
    let be16 = |at: usize| Some(u16::from_be_bytes([*head.get(at)?, *head.get(at + 1)?]) as u32);
    let le16 = |at: usize| Some(u16::from_le_bytes([*head.get(at)?, *head.get(at + 1)?]) as u32);
    let be32 = |at: usize| {
        Some(u32::from_be_bytes([
            *head.get(at)?,
            *head.get(at + 1)?,
            *head.get(at + 2)?,
            *head.get(at + 3)?,
        ]))
    };
    let le32 = |at: usize| {
        Some(u32::from_le_bytes([
            *head.get(at)?,
            *head.get(at + 1)?,
            *head.get(at + 2)?,
            *head.get(at + 3)?,
        ]))
    };
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some((be32(16)?, be32(20)?));
    }
    if head.starts_with(b"GIF8") {
        return Some((le16(6)?, le16(8)?));
    }
    if head.starts_with(b"BM") {
        return Some((le32(18)?, (le32(22)? as i32).unsigned_abs()));
    }
    if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        return match head.get(12..16)? {
            b"VP8X" => Some((1 + (le32(24)? & 0xff_ffff), 1 + (le32(27)? & 0xff_ffff))),
            b"VP8L" => {
                let bits = le32(21)?;
                Some((1 + (bits & 0x3fff), 1 + ((bits >> 14) & 0x3fff)))
            }
            b"VP8 " => Some((le16(26)? & 0x3fff, le16(28)? & 0x3fff)),
            _ => None,
        };
    }
    if head.starts_with(&[0xff, 0xd8]) {
        let mut at = 2;
        while at + 9 < head.len() {
            if head[at] != 0xff {
                at += 1;
                continue;
            }
            let marker = head[at + 1];
            let length = be16(at + 2)? as usize;
            // Start-of-frame markers carry the size; the rest are skipped.
            if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
                return Some((be16(at + 7)?, be16(at + 5)?));
            }
            at += 2 + length;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A wake's icon is its source's, as T3's: a watch's eye, Delegates'
    /// bot, and the alert for either's failure.
    #[test]
    fn a_wake_wears_its_sources_icon() {
        use ferrite_core::transcript::tools::ToolIcon;
        use ferrite_core::wake::{Outcome, Source, WakeNote};
        let note = |outcome, source| WakeNote {
            summary: String::new(),
            outcome,
            source,
        };
        assert_eq!(wake_icon(&note(Outcome::Updated, Source::PrWatch)), ToolIcon::Eye);
        assert_eq!(wake_icon(&note(Outcome::Completed, Source::Delegates)), ToolIcon::Bot);
        assert_eq!(wake_icon(&note(Outcome::Failed, Source::Delegates)), ToolIcon::Alert);
    }

    #[test]
    fn an_image_header_names_its_size() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend_from_slice(&580u32.to_be_bytes());
        png.extend_from_slice(&320u32.to_be_bytes());
        assert_eq!(image_size(&png), Some((580, 320)));
        let gif = b"GIF89a\x40\x01\xf0\x00";
        assert_eq!(image_size(gif), Some((320, 240)));
        assert_eq!(image_size(b"not an image"), None);
    }
}
