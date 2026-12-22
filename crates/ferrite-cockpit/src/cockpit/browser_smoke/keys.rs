//! The operator's keys on a page: what the page gets, what the Browser
//! does with its own, and the way out. The fixture's `/keys` page says in
//! its title what it holds: its field, the last key, its pixel ratio.
use super::annotations::{click, press, type_text};
use super::*;
use ferrite_core::browser::Tab;
use std::path::Path;

const MOD: &str = if cfg!(target_os = "macos") {
    "cmd"
} else {
    "ctrl"
};

#[derive(Default)]
pub(super) struct Scenario {
    stage: usize,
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
        let waits = |what: &str| Err(format!("{what}: {} \"{}\", {page:?}", tab.url, page.title));
        match self.stage {
            0 => {
                if tab.url != url || !click(window, cx, "browser-address") {
                    return waits("the first page");
                }
                modded(window, cx, "l");
                type_text(window, cx, &keys_url);
                chord(window, cx, "enter");
            }
            1 if on_keys && text.is_some() => type_text(window, cx, "abc"),
            1 => return waits("the address opens its page"),
            2 if field == "abc" => {
                modded(window, cx, "a");
                modded(window, cx, "c");
                chord(window, cx, "right");
                modded(window, cx, "v");
            }
            2 => return waits("the page takes the keyboard after enter"),
            3 if field == "abcabc" => modded(window, cx, "b"),
            3 => return waits("select all, copy and paste"),
            4 if key == "mod-b" => modded(window, cx, "["),
            4 => return waits("the page gets a chord of Ferrite's"),
            5 if tab.url == url => {
                if tab.generation <= self.generation() {
                    return Err("Back kept the document's generation".into());
                }
                modded(window, cx, "]");
            }
            5 => return waits("back"),
            6 if on_keys && text.is_some() => modded(window, cx, "r"),
            6 => return waits("forward"),
            7 if on_keys && text.is_some() && tab.generation > self.generation() => {
                modded(window, cx, "f");
            }
            7 => return waits("reload"),
            8 if drawn(window, "find-bar") => type_text(window, cx, "needle"),
            8 => return waits("the find bar"),
            9 if found == Some((3, 1)) => chord(window, cx, "enter"),
            9 => return waits("find counts"),
            10 if found == Some((3, 2)) => {
                self.shot(window, cx, output, "window-keys-find.png")?;
                chord(window, cx, "escape");
            }
            10 => return waits("find steps"),
            11 if found.is_none() && !drawn(window, "find-bar") => type_text(window, cx, "z"),
            11 => return waits("find closes"),
            12 if key == "z" => {
                self.ratio = ratio;
                modded(window, cx, "=");
                modded(window, cx, "=");
            }
            12 => return waits("the page takes the keyboard back from the find bar"),
            13 if page.zoom == 125 && (ratio / self.ratio - 1.25).abs() < 0.02 => {
                modded(window, cx, "0")
            }
            13 => return waits("zoom in"),
            14 if page.zoom == 100 && (ratio / self.ratio - 1.).abs() < 0.02 => {
                chord(window, cx, "f12")
            }
            14 => return waits("zoom resets"),
            15 if page.dev_tools => chord(window, cx, "f12"),
            15 => return waits("developer tools open"),
            16 if !page.dev_tools => {
                window.activate_window();
                modded(window, cx, "t");
            }
            16 => return waits("developer tools close"),
            17 if drawn(window, "browser-start") && drawn(window, "browser-recent-0") => {
                self.shot(window, cx, output, "window-keys-start.png")?;
                chord(window, cx, "escape");
            }
            17 => return waits("a new tab offers the recent pages"),
            18 if !drawn(window, "browser-start") => {
                modded(window, cx, "l");
                type_text(window, cx, url);
                chord(window, cx, "enter");
            }
            18 => return waits("escape leaves the new tab"),
            19 if tab.url == url => {
                modded(window, cx, "=");
                modded(window, cx, "=");
            }
            19 => return waits("the address goes to the first page"),
            20 if page.zoom == 125 => {
                if !page.holds_keyboard(window, cx) {
                    return waits("the page holds the keyboard");
                }
                chord(window, cx, "f6");
            }
            20 => return waits("the page keeps its zoom keys"),
            _ => {
                if page.holds_keyboard(window, cx) {
                    return waits("f6 leaves the page");
                }
                self.shot(window, cx, output, "window-keys-zoomed.png")?;
                self.done = true;
                return Ok(true);
            }
        }
        self.stage += 1;
        self.before = Some(tab);
        Ok(false)
    }

    fn generation(&self) -> u64 {
        self.before.as_ref().map_or(0, |tab| tab.generation)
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
