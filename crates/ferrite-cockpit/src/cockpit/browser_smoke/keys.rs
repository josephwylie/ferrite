//! The operator's keys on a page: what the page gets, what the Browser
//! does with its own, and the way out. The fixture's `/keys` page says in
//! its title what it holds: its field, the last key, its pixel ratio.
use super::annotations::{click, press, type_text};
use super::*;
use ferrite_core::browser::Tab;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a stage waits before the run notes it and goes on without it,
/// so that one run tells of every stage.
const PATIENCE: Duration = Duration::from_secs(10);

const MOD: &str = if cfg!(target_os = "macos") {
    "cmd"
} else {
    "ctrl"
};

#[derive(Default)]
pub(super) struct Scenario {
    stage: usize,
    /// Since when the stage waits.
    since: Option<Instant>,
    failed: Vec<String>,
    /// Letters of the find typed so far, one a step as an operator does.
    typed: usize,
    /// The page as the stage before left it.
    before: Option<Tab>,
    ratio: f64,
    done: bool,
}

/// What the `/keys` page's title says.
struct Said {
    field: String,
    key: String,
    ratio: f64,
}

fn said(title: &str) -> Option<Said> {
    let mut parts = title.split('|');
    Some(Said {
        field: parts.next()?.to_owned(),
        key: parts.next()?.to_owned(),
        ratio: parts.next()?.parse().ok()?,
    })
}

fn chord(window: &mut Window, cx: &mut App, keys: &str) {
    press(window, cx, gpui::Keystroke::parse(keys).expect("a chord"));
}

fn modded(window: &mut Window, cx: &mut App, key: &str) {
    chord(window, cx, &format!("{MOD}-{key}"));
}

impl Scenario {
    /// One step a frame. `Err` says what it still waits for. True once the
    /// page is `url` again, zoomed in, with the keyboard out of it.
    pub(super) fn step(
        &mut self,
        view: &Entity<CockpitView>,
        thread: ferrite_core::ThreadKey,
        url: &str,
        window: &mut Window,
        cx: &mut App,
        output: &Path,
    ) -> Result<bool, String> {
        if self.done {
            return Ok(true);
        }
        let Some(state) = super::served(view, thread, cx)? else {
            return Ok(false);
        };
        let tab = state
            .tabs
            .iter()
            .find(|tab| Some(tab.id) == state.active)
            .filter(|tab| tab.live && !tab.loading && tab.error.is_none())
            .cloned()
            .ok_or("no loaded page")?;
        let page = view.read(cx).browser_smoke_page(thread).ok_or("no page")?;
        let keys_url = format!("{url}keys");
        let on_keys = tab.url == keys_url;
        let text = said(&page.title);
        let field = text.as_ref().map_or("", |said| said.field.as_str());
        let key = text.as_ref().map_or("", |said| said.key.as_str());
        let ratio = text.as_ref().map_or(0., |said| said.ratio);
        let found = page.found.map(|found| (found.count, found.active));
        let drawn = |window: &mut Window, selector: &str| window.debug_bounds(selector).is_some();
        let generation = self.before.as_ref().map_or(0, |tab| tab.generation);
        let scaled = |by: f64| (ratio / self.ratio - by).abs() < 0.02;
        let (what, met) = match self.stage {
            0 => (
                "the first page",
                tab.url == url && drawn(window, "browser-address"),
            ),
            1 => ("the address opens its page", on_keys && text.is_some()),
            2 => ("the page takes the keyboard after enter", field == "abc"),
            3 => ("select all, copy and paste", field == "abcabc"),
            4 => ("the page gets a chord of Ferrite's", key == "mod-b"),
            5 => ("back", tab.url == url && tab.generation > generation),
            6 => ("forward", on_keys && text.is_some()),
            7 => (
                "reload",
                on_keys && text.is_some() && tab.generation > generation,
            ),
            8 => ("the find bar", drawn(window, "find-bar")),
            9 => ("find counts", found == Some((3, 1))),
            10 => ("find steps", found == Some((3, 2))),
            11 => ("find closes", found.is_none() && !drawn(window, "find-bar")),
            12 => (
                "the page takes the keyboard back from the find bar",
                key == "z",
            ),
            13 => ("zoom in", page.zoom == 125 && scaled(1.25)),
            14 => ("zoom resets", page.zoom == 100 && scaled(1.)),
            15 => ("developer tools open", page.dev_tools),
            16 => ("developer tools close", !page.dev_tools),
            17 => (
                "a new tab offers the recent pages",
                drawn(window, "browser-start") && drawn(window, "browser-recent-0"),
            ),
            18 => ("escape leaves the new tab", !drawn(window, "browser-start")),
            19 => ("the address goes to the first page", tab.url == url),
            20 => (
                "the page keeps its zoom keys and the keyboard",
                page.zoom == 125 && page.holds_keyboard(window, cx),
            ),
            _ => ("f6 leaves the page", !page.holds_keyboard(window, cx)),
        };
        if !met {
            let waiting = format!("{what}: {} \"{}\", {page:?}", tab.url, page.title);
            if self.since.get_or_insert_with(Instant::now).elapsed() < PATIENCE {
                return Err(waiting);
            }
            self.failed.push(waiting);
        }
        match self.stage {
            0 => {
                click(window, cx, "browser-address");
                modded(window, cx, "l");
                type_text(window, cx, &keys_url);
                chord(window, cx, "enter");
            }
            1 => type_text(window, cx, "abc"),
            2 => {
                modded(window, cx, "a");
                modded(window, cx, "c");
                chord(window, cx, "right");
                modded(window, cx, "v");
            }
            3 => modded(window, cx, "b"),
            4 => modded(window, cx, "["),
            5 => modded(window, cx, "]"),
            6 => modded(window, cx, "r"),
            7 => modded(window, cx, "f"),
            8 => {
                type_text(window, cx, &"needle"[self.typed..=self.typed]);
                self.typed += 1;
                if self.typed < "needle".len() {
                    return Ok(false);
                }
            }
            9 => chord(window, cx, "enter"),
            10 => {
                self.shot(window, cx, output, "window-keys-find.png")?;
                chord(window, cx, "escape");
            }
            11 => type_text(window, cx, "z"),
            12 => {
                self.ratio = ratio;
                modded(window, cx, "=");
                modded(window, cx, "=");
            }
            13 => modded(window, cx, "0"),
            14 => chord(window, cx, "f12"),
            15 => chord(window, cx, "f12"),
            16 => {
                window.activate_window();
                modded(window, cx, "t");
            }
            17 => {
                self.shot(window, cx, output, "window-keys-start.png")?;
                chord(window, cx, "escape");
            }
            18 => {
                modded(window, cx, "l");
                type_text(window, cx, url);
                chord(window, cx, "enter");
            }
            19 => {
                modded(window, cx, "=");
                modded(window, cx, "=");
            }
            20 => chord(window, cx, "f6"),
            _ => {
                self.shot(window, cx, output, "window-keys-zoomed.png")?;
                self.done = true;
                return Ok(true);
            }
        }
        self.stage += 1;
        self.since = None;
        self.before = Some(tab);
        Ok(false)
    }

    /// The stages that never came, if any.
    pub(super) fn failed(&self) -> Option<String> {
        (!self.failed.is_empty()).then(|| format!("keys: {}", self.failed.join("; ")))
    }

    fn shot(
        &self,
        window: &mut Window,
        cx: &mut App,
        output: &Path,
        name: &str,
    ) -> Result<(), String> {
        window.draw(cx).clear(cx);
        let image = window
            .render_to_image()
            .map_err(|error| error.to_string())?;
        image
            .save(output.join(name))
            .map_err(|error| error.to_string())
    }
}
