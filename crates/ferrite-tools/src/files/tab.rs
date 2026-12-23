//! One open file of the Files Surface: its buffer, or why it shows none,
//! and the face it is read in.

use std::path::{Path, PathBuf};

use ferrite_pane::preview::{reading_markup, PreviewFind};
use gpui::{Entity, ScrollHandle, SharedString};

use super::editor::Editor;
use super::pdf::Pdf;
use super::table::Table;

pub(super) enum TabBody {
    Code(Entity<Editor>),
    Pdf(Entity<Pdf>),
    Unshown(Unshown),
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Unshown {
    Loading,
    Remote(String),
    Unreadable,
    /// Not text: what kind of file it looks like, by its extension.
    Binary(&'static str),
    /// A PDF that shows no page, and why.
    Pdf(&'static str),
}

impl Unshown {
    pub(super) fn note(&self) -> &str {
        match self {
            Self::Loading => "Loading…",
            Self::Remote(error) => error,
            Self::Unreadable => "Could not read this file",
            Self::Binary(kind) => kind,
            Self::Pdf(why) => why,
        }
    }
}

/// What a file of known extension is, for the note that stands where no
/// text can.
pub(super) fn file_kind(path: &Path) -> &'static str {
    if ferrite_pane::image_viewer::is_image(path) {
        return "Image";
    }
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("pdf") => "PDF document",
        Some("mp3" | "wav" | "m4a" | "flac" | "ogg" | "aac") => "Audio file",
        Some("mp4" | "mov" | "webm" | "mkv" | "avi") => "Video file",
        Some("zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar") => "Archive",
        Some("doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "pages" | "numbers" | "key") => {
            "Office document"
        }
        _ => "Binary file",
    }
}

/// How a text file is shown. Markdown and prose read rendered, and a CSV
/// file as its table, until the reader asks for the source, which is the
/// one that edits.
pub(super) enum Reading {
    /// Code: the editor, with no rendered form.
    Plain,
    Source,
    Rendered(Rendered),
    Table(Table),
}

impl Reading {
    /// The face `path`'s `text` reads in, when that is not its source.
    pub(super) fn rendered(path: &Path, text: &str) -> Option<Self> {
        reading_markup(path, text)
            .map(|markup| Self::Rendered(Rendered::new(markup)))
            .or_else(|| Table::read(path, text).map(Self::Table))
    }
}

pub(super) struct Rendered {
    pub(super) markup: SharedString,
    pub(super) cache: ferrite_pane::rich::TextCache,
    pub(super) scroll: ScrollHandle,
    /// ⌘F's bar over the document, while it is open.
    pub(super) find: Option<PreviewFind>,
}

impl Rendered {
    pub(super) fn new(markup: String) -> Self {
        Self {
            markup: markup.into(),
            cache: Default::default(),
            scroll: ScrollHandle::new(),
            find: None,
        }
    }

    /// Search the document for the open bar's line. Whether an occurrence
    /// of a new query was found.
    pub(super) fn search(&mut self, cx: &gpui::App) -> bool {
        let Some(find) = &mut self.find else {
            return false;
        };
        let source = gpui::base::text::TextView::markdown_find_text(&self.markup);
        find.bar.search([source.as_str()], 0, cx) && find.bar.active().is_some()
    }
}

pub(super) struct Tab {
    pub(super) path: PathBuf,
    /// A preview tab: the next open replaces it, until it is edited or
    /// opened twice.
    pub(super) preview: bool,
    pub(super) body: TabBody,
    pub(super) reading: Reading,
    pub(super) load: u64,
    /// The line it was last opened at, which picks its row among a search's
    /// matches; a file still on its way goes to it once it lands.
    pub(super) line: Option<u32>,
}

impl Tab {
    pub(super) fn name(&self) -> String {
        self.path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned())
    }

    /// Why nothing of the file shows.
    pub(super) fn unshown<'a>(&'a self, cx: &'a gpui::App) -> Option<&'a Unshown> {
        match &self.body {
            TabBody::Code(_) => None,
            TabBody::Pdf(pdf) => pdf.read(cx).unshown(),
            TabBody::Unshown(why) => Some(why),
        }
    }

    /// The editor, while the source is what shows.
    pub(super) fn shown_editor(&self) -> Option<&Entity<Editor>> {
        match (&self.body, &self.reading) {
            (TabBody::Code(editor), Reading::Plain | Reading::Source) => Some(editor),
            _ => None,
        }
    }

    /// Read the file again, for what changed on disk.
    pub(super) fn follow_disk(&self, cx: &mut gpui::App) {
        match &self.body {
            TabBody::Code(editor) => editor.update(cx, |editor, cx| editor.follow_disk(cx)),
            TabBody::Pdf(pdf) => pdf.update(cx, |pdf, cx| pdf.follow_disk(cx)),
            TabBody::Unshown(_) => {}
        }
    }

    /// The rendered face reads the editor's text as it is now.
    pub(super) fn follow_text(&mut self, editor: &Editor, cx: &gpui::App) {
        match &mut self.reading {
            Reading::Plain | Reading::Source => {}
            Reading::Rendered(rendered) => {
                if let Some(markup) = reading_markup(&self.path, editor.text()) {
                    rendered.markup = markup.into();
                    rendered.search(cx);
                }
            }
            Reading::Table(table) => match Table::read(&self.path, editor.text()) {
                Some(now) => table.follow(now),
                None => self.reading = Reading::Source,
            },
        }
    }

    /// The source shows, for a line to stand out in.
    pub(super) fn show_source(&mut self) {
        if matches!(self.reading, Reading::Rendered(_) | Reading::Table(_)) {
            self.reading = Reading::Source;
        }
    }
}
