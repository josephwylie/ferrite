//! The pages the operator last looked at in any Browser of this window,
//! newest first. They are kept in a file of their own beside
//! `settings.json`, which neither a Server nor the setup sync reads, so
//! they never leave this computer.
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const FILE_NAME: &str = "recent-pages.json";
const VERSION: u32 = 1;
const KEPT: usize = 50;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Visit {
    pub(super) url: String,
    pub(super) title: String,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    version: u32,
    pages: Vec<Visit>,
}

pub(super) struct Recent {
    file: PathBuf,
    pages: Vec<Visit>,
    /// The save on its way: the next one waits for it.
    saving: Option<gpui::Task<()>>,
}

impl Recent {
    /// As `dir` has them; a file this build cannot read is none, written
    /// over at the next visit.
    pub(super) fn load(dir: &Path) -> Self {
        let file = dir.join(FILE_NAME);
        let pages = std::fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Stored>(&bytes).ok())
            .filter(|stored| stored.version == VERSION)
            .map(|stored| stored.pages)
            .unwrap_or_default();
        Self {
            file,
            pages,
            saving: None,
        }
    }

    pub(super) fn pages(&self) -> &[Visit] {
        &self.pages
    }

    /// The page at `url` is on screen, `title` its name once it has one.
    pub(super) fn visit(&mut self, url: &str, title: &str, cx: &gpui::App) {
        let Some(url) = kept(url) else {
            return;
        };
        if self
            .pages
            .first()
            .is_some_and(|last| last.url == url && (title.is_empty() || last.title == title))
        {
            return;
        }
        let known = self.pages.iter().position(|page| page.url == url);
        let known = known
            .map(|at| self.pages.remove(at).title)
            .unwrap_or_default();
        let title = if title.is_empty() {
            known
        } else {
            title.to_owned()
        };
        self.pages.insert(0, Visit { url, title });
        self.pages.truncate(KEPT);
        self.save(cx);
    }

    pub(super) fn forget(&mut self, url: &str, cx: &gpui::App) {
        self.pages.retain(|page| page.url != url);
        self.save(cx);
    }

    fn save(&mut self, cx: &gpui::App) {
        let before = self.saving.take();
        let file = self.file.clone();
        let stored = Stored {
            version: VERSION,
            pages: self.pages.clone(),
        };
        self.saving = Some(cx.background_executor().spawn(async move {
            if let Some(before) = before {
                before.await;
            }
            if let Err(error) = write(&file, &stored) {
                ferrite_core::log!("the recent pages were not saved: {error}");
            }
        }));
    }
}

fn write(file: &Path, stored: &Stored) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(stored).map_err(std::io::Error::other)?;
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir)?;
    }
    ferrite_core::disk::replace_file(file, &bytes)
}

/// `url` as it is kept: a website's, without the sign-in or the fragment it
/// was opened with, where secrets travel.
fn kept(url: &str) -> Option<String> {
    let mut url = url::Url::parse(url).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    url.set_username("").ok()?;
    url.set_password(None).ok()?;
    url.set_fragment(None);
    Some(url.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(recent: &Recent) -> Vec<&str> {
        recent
            .pages()
            .iter()
            .map(|page| page.url.as_str())
            .collect()
    }

    #[gpui::test]
    fn the_recent_pages_come_back_newest_first_without_sign_ins(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir().join(format!("ferrite-recent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut recent = Recent::load(&dir);
        assert!(recent.pages().is_empty());
        cx.update(|cx| {
            recent.visit("http://localhost:5173/", "App", cx);
            recent.visit(
                "https://ada:secret@example.com/docs?page=2#token=secret",
                "Docs",
                cx,
            );
            recent.visit("file:///etc/passwd", "No page", cx);
            recent.visit("http://localhost:5173/", "", cx);
        });
        cx.run_until_parked();
        let recent = Recent::load(&dir);
        assert_eq!(
            urls(&recent),
            ["http://localhost:5173/", "https://example.com/docs?page=2"]
        );
        assert_eq!(
            recent.pages()[0].title,
            "App",
            "a page keeps its name while it loads again"
        );
        std::fs::write(dir.join(FILE_NAME), b"{\"version\": 9}").unwrap();
        assert!(Recent::load(&dir).pages().is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[gpui::test]
    fn the_oldest_pages_give_way_and_a_forgotten_one_is_gone(cx: &mut gpui::TestAppContext) {
        let dir = std::env::temp_dir().join(format!("ferrite-recent-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut recent = Recent::load(&dir);
        cx.update(|cx| {
            for page in 0..KEPT + 5 {
                recent.visit(&format!("http://localhost/{page}"), "", cx);
            }
            recent.forget("http://localhost/54", cx);
        });
        cx.run_until_parked();
        let recent = Recent::load(&dir);
        assert_eq!(recent.pages().len(), KEPT - 1);
        assert_eq!(urls(&recent)[0], "http://localhost/53");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
