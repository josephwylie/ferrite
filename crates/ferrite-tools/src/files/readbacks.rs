//! What the tests of Files read of it, and the fixtures they give it.

use super::*;
use gpui::SharedString;
use tree::Status;

impl FilesView {
    pub fn remote_for_test(
        &mut self,
        thread: ThreadKey,
        answer: impl Fn(ferrite_core::file_operations::Request) -> std::io::Result<FileReply> + 'static,
    ) {
        if let Some(files) = self.files_of(thread) {
            let root = files.tree.root().to_path_buf();
            files.tree = FileTree::remote(root.clone());
            files.remote = Some(RemoteFiles::fake(root, answer));
            files.tabs.clear();
            files.active = None;
        }
    }

    /// What the shown rendered file's bar reads, and where its occurrence painted.
    pub fn prose_find_for_test(
        &mut self,
        thread: ThreadKey,
    ) -> Option<(Option<SharedString>, Option<gpui::Bounds<Pixels>>)> {
        let (_, rendered) = self.shown_rendered(thread)?;
        rendered.find.as_ref().map(PreviewFind::state)
    }

    /// Each open tab's name and whether it is a preview tab.
    pub fn tab_names(&self, thread: ThreadKey) -> Vec<(String, bool)> {
        self.files_ref(thread)
            .map(|files| {
                files
                    .tabs
                    .iter()
                    .map(|tab| {
                        let name = tab.path.file_name().unwrap().to_string_lossy().into_owned();
                        (name, tab.preview)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn wraps(&self, thread: ThreadKey) -> Option<bool> {
        self.files_ref(thread).map(|files| files.settings.wrap)
    }

    pub fn row_names(&self, thread: ThreadKey) -> Vec<String> {
        self.files_ref(thread)
            .map(|files| files.tree.rows().rows.into_iter().map(|row| row.entry.name).collect())
            .unwrap_or_default()
    }

    pub fn rendered_markup(&self, thread: ThreadKey) -> Option<String> {
        let files = self.files_ref(thread)?;
        match &files.tabs[files.active?].reading {
            Reading::Rendered(rendered) => Some(rendered.markup.to_string()),
            _ => None,
        }
    }

    /// How far the shown rendered file scrolls.
    pub fn prose_scrolls(&self, thread: ThreadKey) -> Option<Pixels> {
        let files = self.files_ref(thread)?;
        match &files.tabs[files.active?].reading {
            Reading::Rendered(rendered) => Some(rendered.scroll.max_offset().y),
            _ => None,
        }
    }

    pub fn unshown_note(&self, thread: ThreadKey) -> Option<String> {
        let files = self.files_ref(thread)?;
        match &files.tabs[files.active?].body {
            TabBody::Unshown(why) => Some(why.note().to_string()),
            _ => None,
        }
    }

    /// How many of the shown PDF's pages are drawn from the file as last read.
    pub fn drawn_pdf_pages(&self, thread: ThreadKey, cx: &gpui::App) -> usize {
        let shown = self.files_ref(thread).and_then(|files| Some(&files.tabs[files.active?].body));
        match shown {
            Some(TabBody::Pdf(pdf)) => pdf.read(cx).drawn_pages(),
            _ => 0,
        }
    }

    /// The path of the shown tab.
    pub fn active_path(&self, thread: ThreadKey) -> Option<PathBuf> {
        self.files_ref(thread)?.active_path().map(Path::to_path_buf)
    }

    pub fn status_for_test(&self, thread: ThreadKey, path: &Path) -> Option<Status> {
        self.files_ref(thread)?.tree.status_of(path)
    }

    pub fn filter_text_for_test(&self, thread: ThreadKey, cx: &gpui::App) -> String {
        self.files_ref(thread)
            .map_or_else(String::new, |files| files.filter.read(cx).text().to_string())
    }

    pub fn set_filter_for_test(&mut self, thread: ThreadKey, text: &str, cx: &mut Context<Self>) {
        if let Some(files) = self.files_ref(thread) {
            let field = files.filter.clone();
            field.update(cx, |field, cx| field.set(text.to_string(), cx));
        }
    }
}
