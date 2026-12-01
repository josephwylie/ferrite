//! Resolve transcript destinations once, then hand the OS a real file URL;
//! and the transcript's path targets — every path the transcript names
//! (a tool call's argument, a prose path, a Markdown file link, a
//! checkout, an inline file chip) underlines under the pointer, and
//! ⌘-click opens it in a reader pane beside the Thread. No hint or card
//! hangs from it: neither Claude nor Codex draws one (`TranscriptEvent::OpenReader` → `CockpitView::open_beside`).
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui::{div, prelude::*, px, AnyElement, App, Bounds, Pixels, SharedString, Window};

use ferrite_ui::theme;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileLink {
    pub path: PathBuf,
    pub location: Option<String>,
}

impl FileLink {
    pub fn resolve(destination: &str, cwd: Option<&Path>) -> Option<Self> {
        let destination = destination.trim();
        if destination.is_empty() || destination.starts_with('#') {
            return None;
        }
        let windows_drive = destination.as_bytes().get(1) == Some(&b':')
            && destination
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphabetic);
        // A relative source reference (main.rs:12) otherwise parses as a URL scheme.
        let (raw, location) = split_location(destination);
        let source_reference = location.is_some() && Path::new(raw).extension().is_some();
        if !windows_drive
            && !source_reference
            && url::Url::parse(destination).is_ok_and(|url| url.scheme() != "file")
        {
            return None;
        }
        if url::Url::parse(raw).is_ok_and(|url| url.scheme() != "file") && !windows_drive {
            return None;
        }
        // File URLs carry escaping and authority; ordinary paths do not.
        let path = if raw.starts_with("file:") {
            url::Url::parse(raw).ok()?.to_file_path().ok()?
        } else {
            let decoded = percent_encoding::percent_decode_str(raw)
                .decode_utf8()
                .unwrap_or(std::borrow::Cow::Borrowed(raw));
            if let Some(rest) = decoded.strip_prefix("~/") {
                PathBuf::from(std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?)
                    .join(rest)
            } else {
                let path = PathBuf::from(decoded.as_ref());
                if path.is_absolute() {
                    path
                } else {
                    under(cwd?, &path)
                }
            }
        };
        Some(Self {
            path,
            location: location.map(str::to_owned),
        })
    }

    /// The path with the position it names, as an editor takes it:
    /// `/repo/src/main.rs:42`, or `...rs#L12-L15` for a range.
    pub fn address(&self) -> String {
        let path = self.path.display();
        match self.location.as_deref() {
            Some(location) if location.starts_with('L') => format!("{path}#{location}"),
            Some(location) => format!("{path}:{location}"),
            None => path.to_string(),
        }
    }

    /// The line the location names (`12` of `:12:5`, of `#L12-L15`).
    pub fn line(&self) -> Option<u32> {
        self.location.as_deref().and_then(location_line)
    }

    pub fn url(&self) -> Option<String> {
        url::Url::from_file_path(&self.path).ok().map(Into::into)
    }

    pub fn open(&self, window: &mut gpui::Window, cx: &mut gpui::App) {
        use gpui::component::{notification::Notification, WindowExt};
        if !self.path.exists() {
            window.push_notification(
                Notification::error(format!("File not found: {}", self.path.display())),
                cx,
            );
            return;
        }
        if let Some(url) = self.url() {
            cx.open_url(&url);
        }
    }
}

/// `relative` under `root` in the platform's separators: an agent writes
/// `src/main.rs` on Windows too, and Copy and the editor get `src\main.rs`.
fn under(root: &Path, relative: &Path) -> PathBuf {
    root.join(relative.components().collect::<PathBuf>())
}

fn split_location(value: &str) -> (&str, Option<&str>) {
    // Source references use :line[:column] or GitHub-style #Lline[-Lline].
    if let Some((path, fragment)) = value.rsplit_once('#') {
        if fragment.strip_prefix('L').is_some_and(|line| {
            !line.is_empty()
                && line
                    .split("-L")
                    .all(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
        }) {
            return (path, Some(fragment));
        }
    }
    let mut end = value.len();
    for _ in 0..2 {
        let Some((path, number)) = value[..end].rsplit_once(':') else {
            break;
        };
        if number.is_empty() || !number.bytes().all(|c| c.is_ascii_digit()) {
            break;
        }
        end = path.len();
    }
    if end < value.len() {
        (&value[..end], Some(&value[end + 1..]))
    } else {
        (value, None)
    }
}

/// The line a source reference names: `12` of `12:3` or of `L12-L15`.
pub(crate) fn location_line(location: &str) -> Option<u32> {
    let location = location.strip_prefix('L').unwrap_or(location);
    location
        .split([':', '-'])
        .next()
        .and_then(|line| line.parse().ok())
        .filter(|line| *line > 0)
}

// ------------------------------------------------------------ path targets

/// A path the transcript names, as a hit target: where it resolves, the
/// line it points at, and the transcript (its namespace) that hears
/// ⌘-click.
#[derive(Clone, Debug, PartialEq)]
pub struct PathTarget {
    pub path: PathBuf,
    pub line: Option<u32>,
    pub scope: Option<SharedString>,
}

impl PathTarget {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            line: None,
            scope: None,
        }
    }

    pub(crate) fn at_line(mut self, line: Option<u32>) -> Self {
        self.line = line;
        self
    }

    pub(crate) fn in_scope(mut self, scope: impl Into<SharedString>) -> Self {
        self.scope = Some(scope.into());
        self
    }

    /// A stable key for this target's hover fade and element ids.
    fn key(&self, salt: &str) -> SharedString {
        SharedString::from(format!(
            "path-{salt}-{}-{}",
            self.scope.as_deref().unwrap_or(""),
            self.path.display()
        ))
    }
}

type OpenReader = Rc<dyn Fn(PathBuf, Option<u32>, &mut Window, &mut App)>;
type OpenThread = Rc<dyn Fn(ferrite_core::ThreadId, &mut Window, &mut App)>;
type OpenPullRequest = Rc<dyn Fn(u64, String, &mut Window, &mut App)>;

/// What a transcript does with a press on a link in its prose: ⌘-click on a
/// path opens the Thread's preview, a Thread link opens that Thread, and a
/// link to one of its repository's pull requests opens that PR's detail.
#[derive(Clone)]
pub(crate) struct ScopeRoute {
    pub reader: OpenReader,
    pub thread: OpenThread,
    pub pull_request: OpenPullRequest,
}

/// Where ⌘-click on a target goes, by the transcript namespace hosting it,
/// and where each target last laid out (a scene's `preview_path` anchors on
/// it). Main-thread state: path elements carry only their scope key, so a
/// Markdown link renderer (which must be `Send`) can build them. A scope
/// lives as long as the transcript hosting it under that namespace.
#[derive(Default)]
pub(crate) struct PathScopes {
    open: HashMap<SharedString, (gpui::EntityId, ScopeRoute)>,
    laid_out: HashMap<SharedString, HashMap<PathBuf, Bounds<Pixels>>>,
}

impl gpui::Global for PathScopes {}

/// Route presses on `scope`'s links to `route` (the transcript `owner`'s
/// `TranscriptEvent::OpenReader` and `OpenThread`).
pub(crate) fn register_scope(
    scope: SharedString,
    owner: gpui::EntityId,
    route: ScopeRoute,
    cx: &mut App,
) {
    cx.default_global::<PathScopes>()
        .open
        .insert(scope, (owner, route));
}

/// The transcript `owner` no longer hosts `scope`: it was released, or its
/// history regenerated under a new namespace. Forget the scope's route and
/// where its targets laid out, unless another transcript has taken the
/// scope since. Answers whether the scope was `owner`'s to forget.
pub(crate) fn release_scope(scope: &str, owner: gpui::EntityId, cx: &mut App) -> bool {
    let owned = cx.try_global::<PathScopes>().is_some_and(|scopes| {
        scopes
            .open
            .get(scope)
            .is_some_and(|(held, _)| *held == owner)
    });
    if owned {
        let scopes = cx.default_global::<PathScopes>();
        scopes.open.remove(scope);
        scopes.laid_out.remove(scope);
    }
    owned
}

/// Open a target in its Thread's preview, in the Panel (its scope's handler), or
/// with the system where no transcript hosts it.
pub(crate) fn open_target(target: &PathTarget, window: &mut Window, cx: &mut App) {
    let handler = target.scope.as_ref().and_then(|scope| {
        cx.try_global::<PathScopes>()
            .and_then(|scopes| scopes.open.get(scope).map(|(_, route)| route.reader.clone()))
    });
    match handler {
        Some(open) => open(target.path.clone(), target.line, window, cx),
        None => FileLink {
            path: target.path.clone(),
            location: target.line.map(|line| line.to_string()),
        }
        .open(window, cx),
    }
}

/// Open the Thread a prose link names, through the transcript hosting
/// `scope`.
pub(crate) fn open_thread(
    scope: &str,
    thread: ferrite_core::ThreadId,
    window: &mut Window,
    cx: &mut App,
) {
    let handler = cx
        .try_global::<PathScopes>()
        .and_then(|scopes| scopes.open.get(scope).map(|(_, route)| route.thread.clone()));
    if let Some(open) = handler {
        open(thread, window, cx);
    }
}

/// Open the PR a prose link names, through the transcript hosting `scope`.
/// Answers whether a transcript took it.
pub(crate) fn open_pull_request(
    scope: &str,
    number: u64,
    url: String,
    window: &mut Window,
    cx: &mut App,
) -> bool {
    let handler = cx
        .try_global::<PathScopes>()
        .and_then(|scopes| scopes.open.get(scope).map(|(_, route)| route.pull_request.clone()));
    handler.map(|open| open(number, url, window, cx)).is_some()
}

/// A transcript renders `scope` anew: the first target of each path laid
/// out from here (the topmost) is the one `laid_out` names.
pub(crate) fn begin_layout(scope: &str, cx: &mut App) {
    if cx
        .try_global::<PathScopes>()
        .is_some_and(|scopes| scopes.laid_out.contains_key(scope))
    {
        cx.default_global::<PathScopes>().laid_out.remove(scope);
    }
}

/// The scopes holding a ⌘-click route, and those holding laid-out targets.
#[cfg(any(test, feature = "test-support"))]
pub fn scopes(cx: &App) -> (Vec<SharedString>, Vec<SharedString>) {
    let Some(scopes) = cx.try_global::<PathScopes>() else {
        return Default::default();
    };
    let sorted = |keys: Vec<SharedString>| {
        let mut keys = keys;
        keys.sort();
        keys
    };
    (
        sorted(scopes.open.keys().cloned().collect()),
        sorted(scopes.laid_out.keys().cloned().collect()),
    )
}

/// Where a target naming `path` in `scope` last laid out: the exact path,
/// else one that names the same file by a path suffix.
#[cfg_attr(not(feature = "visual-reference"), allow(dead_code))]
pub fn laid_out(scope: &str, path: &Path, cx: &App) -> Option<Bounds<Pixels>> {
    let targets = cx.try_global::<PathScopes>()?.laid_out.get(scope)?;
    targets.get(path).copied().or_else(|| {
        targets
            .iter()
            .find(|(at, _)| same_file(at, path))
            .map(|(_, bounds)| *bounds)
    })
}

/// Whether two paths name one file: equal, or one is the other's tail at a
/// component boundary.
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    a == b
        || (a.is_absolute() && !b.is_absolute() && a.ends_with(b))
        || (b.is_absolute() && !a.is_absolute() && b.ends_with(a))
}

thread_local! {
    /// A path underline mid-fade was drawn this frame: the transcript keeps
    /// rendering until it settles (`take_fading`).
    static PATH_FADING: Cell<bool> = const { Cell::new(false) };
}

/// Whether an underline was drawn mid-fade since the last ask.
pub(crate) fn take_fading() -> bool {
    PATH_FADING.with(|fading| fading.replace(false))
}

/// Something else mid-fade was drawn this frame (the minimap's band, a
/// Markdown link's underline): the transcript keeps rendering until it
/// settles, on the same clock as the path underlines.
pub(crate) fn mark_fading() {
    PATH_FADING.with(|fading| fading.set(true));
}

/// The underline's top in a line box `line` tall at text size `size`:
/// `PATH_UNDERLINE_OFFSET` below the face's baseline.
fn underline_top(size: f32, line: f32) -> f32 {
    let baseline = (line - size * 1.15) / 2.0 + size * 0.9;
    (baseline + theme::PATH_UNDERLINE_OFFSET).round()
}

/// The hover underline under a target: `PATH_UNDERLINE_W` in `ink`, faded
/// in by the pointer over `PATH_UNDERLINE_FADE_MS` (the hover blend), never
/// laid out.
fn underline(key: &str, ink: u32, size: f32, line: f32) -> gpui::Div {
    let shown = ferrite_ui::motion::hover_t(key);
    if shown > 0. && shown < 1. {
        PATH_FADING.with(|fading| fading.set(true));
    }
    div()
        .absolute()
        .left_0()
        .right_0()
        .top(px(underline_top(size, line)))
        .h(px(theme::PATH_UNDERLINE_W))
        .bg(gpui::rgb(ink))
        .opacity(shown)
}

/// Wire `element` as a path target: the pointer cursor, its underline's
/// fade, ⌘-click to the preview, and its laid-out box kept.
fn wire_target(
    element: gpui::Stateful<gpui::Div>,
    target: PathTarget,
    fade: SharedString,
) -> gpui::Stateful<gpui::Div> {
    let recorded = target.clone();
    let clicked = target;
    let fade = ferrite_ui::motion::hover_listener(fade);
    ferrite_ui::components::on_bounds(element, move |laid, _, cx| {
        if let Some(scope) = recorded.scope.clone() {
            cx.default_global::<PathScopes>()
                .laid_out
                .entry(scope)
                .or_default()
                .entry(recorded.path.clone())
                .or_insert(laid);
        }
    })
    .cursor_pointer()
    .on_hover(move |over, window, cx| fade(over, window, cx))
    .on_click(move |event, window, cx| {
        if event.modifiers().secondary() {
            cx.stop_propagation();
            gpui::base::TextSelection::end(window, cx);
            open_target(&clicked, window, cx);
        }
    })
}

/// A path in its own run (`path_text`, the Phase-0 seam the
/// empty board share): the label in `LINK_INK`, underlined under the
/// pointer, ⌘-click to a reader. It inherits the face and
/// size it sits in.
pub fn path_text(label: SharedString, target: PathTarget) -> AnyElement {
    let key = target.key("text");
    let fade = key.clone();
    PathText {
        label,
        target,
        key,
        fade,
    }
    .into_any_element()
}

#[derive(IntoElement)]
struct PathText {
    label: SharedString,
    target: PathTarget,
    key: SharedString,
    fade: SharedString,
}

impl gpui::RenderOnce for PathText {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let style = window.text_style();
        let size = f32::from(style.font_size.to_pixels(window.rem_size()));
        let line = f32::from(style.line_height_in_pixels(window.rem_size()));
        let element = div()
            .id(self.key.clone())
            .relative()
            .flex_shrink_0()
            .whitespace_nowrap()
            .text_color(gpui::rgb(theme::LINK_INK))
            .child(self.label)
            .child(underline(&self.fade, theme::LINK_INK, size, line));
        wire_target(element, self.target, self.fade)
    }
}

/// Wire an inline file chip (`attachments::inline_file`) as a path target.
/// The chip underlines its own name under the pointer (`link_chip`), so no
/// fading underline is laid over it.
pub(crate) fn wire_inline(
    element: gpui::Stateful<gpui::Div>,
    target: PathTarget,
) -> gpui::Stateful<gpui::Div> {
    let key = target.key("inline");
    wire_target(element, target, key)
}

// ------------------------------------------------- prose targets and refs

/// What an answer's Markdown can resolve against: the Thread's checkout and
/// the paths its own tool calls named (`nav.rs` meets
/// `crates/ferrite/src/nav.rs`).
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct TargetContext {
    pub workspace: Option<PathBuf>,
    pub known: Vec<String>,
}

thread_local! {
    static EXISTS: RefCell<HashMap<PathBuf, bool>> = RefCell::new(HashMap::new());
    static REAL: RefCell<HashMap<PathBuf, Option<PathBuf>>> = RefCell::new(HashMap::new());
}

/// `path` under the Thread's checkout `root`, relative; `None` outside it.
/// The one place a path is read against the checkout: the agent may name
/// its files by their real path (`/private/tmp/repo/a.rs`) while the Thread
/// stands in the checkout through a symlink (`/tmp/repo`, as on macOS), so
/// `root`'s real path counts as the checkout too (resolved once per root).
pub fn inside_checkout<'a>(path: &'a Path, root: &Path) -> Option<&'a Path> {
    if let Ok(inside) = path.strip_prefix(root) {
        return Some(inside);
    }
    let real = REAL.with(|cache| {
        cache
            .borrow_mut()
            .entry(root.to_path_buf())
            .or_insert_with(|| std::fs::canonicalize(root).ok().filter(|real| real != root))
            .clone()
    })?;
    path.strip_prefix(real).ok()
}

/// Whether a file exists, asked once per path (the answer is drawn every
/// frame its row is on screen).
fn is_file(path: &Path) -> bool {
    EXISTS.with(|cache| {
        *cache
            .borrow_mut()
            .entry(path.to_path_buf())
            .or_insert_with(|| path.is_file())
    })
}

impl TargetContext {
    /// Where inline code naming a file resolves: a path the Thread's own
    /// calls named (whole, or by its tail), else a file that exists in the
    /// checkout. `None` for anything that is not a file of this Thread's.
    pub(crate) fn resolve(&self, text: &str) -> Option<PathBuf> {
        let text = text.trim();
        let (raw, _) = split_location(text);
        let looks_like_file = !raw.is_empty()
            && !raw.contains(char::is_whitespace)
            && Path::new(raw).extension().is_some()
            && !raw.contains("::")
            && !raw.starts_with('-');
        if !looks_like_file {
            return None;
        }
        if let Some(known) = self.known.iter().find(|known| {
            known.as_str() == raw
                || ends_with_tail(known, raw)
                || ends_with_tail(raw, known.trim_start_matches("./"))
        }) {
            let path = PathBuf::from(known);
            return Some(match (&self.workspace, path.is_absolute()) {
                (Some(root), false) => under(root, &path),
                _ => path,
            });
        }
        let root = self.workspace.as_ref()?;
        let path = if Path::new(raw).is_absolute() {
            PathBuf::from(raw)
        } else {
            under(root, Path::new(raw))
        };
        (inside_checkout(&path, root).is_some() && is_file(&path)).then_some(path)
    }
}

/// Whether `path` ends in `/` and then `tail`: `src/nav.rs` ends in `nav.rs`,
/// `src/xnav.rs` does not.
fn ends_with_tail(path: &str, tail: &str) -> bool {
    path.strip_suffix(tail).is_some_and(|head| head.ends_with('/'))
}

/// A transcript's answers linked (`link_targets`), each kept with the source
/// it was linked from. A linked answer depends on its source and the
/// context alone, so an answer links again only when its source changes,
/// and every answer when the context does (a call names another path, or
/// the checkout moves).
pub(crate) struct LinkedProse {
    context: TargetContext,
    answers: RefCell<HashMap<ferrite_core::transcript::BlockId, LinkedAnswer>>,
}

struct LinkedAnswer {
    source: Box<str>,
    linked: SharedString,
    /// Asked for since the last `sweep`.
    asked: Cell<bool>,
}

impl LinkedProse {
    pub(crate) fn new(context: TargetContext) -> Self {
        Self {
            context,
            answers: RefCell::default(),
        }
    }

    /// Resolve against `context` from here: a different one links every
    /// answer again.
    pub(crate) fn resolve_against(&mut self, context: TargetContext) {
        if self.context != context {
            self.context = context;
            self.answers.get_mut().clear();
        }
    }

    /// The answer `id` reading `source`, linked.
    pub(crate) fn answer(&self, id: ferrite_core::transcript::BlockId, source: &str) -> SharedString {
        let mut answers = self.answers.borrow_mut();
        if let Some(kept) = answers.get(&id).filter(|kept| *kept.source == *source) {
            kept.asked.set(true);
            return kept.linked.clone();
        }
        let linked = SharedString::from(link_targets(source, &self.context));
        answers.insert(
            id,
            LinkedAnswer {
                source: source.into(),
                linked: linked.clone(),
                asked: Cell::new(true),
            },
        );
        linked
    }

    /// Forget the answers no one asked for since the last sweep: their rows
    /// left the transcript.
    pub(crate) fn sweep(&mut self) {
        self.answers.get_mut().retain(|_, kept| kept.asked.take());
    }
}

#[cfg(test)]
thread_local! {
    static LINKED: Cell<usize> = const { Cell::new(0) };
}

/// How many answers `link_targets` has linked on this thread.
#[cfg(test)]
pub(crate) fn linked_count() -> usize {
    LINKED.with(Cell::get)
}

/// An answer's Markdown with its path targets and issue refs made links,
/// so the native renderer draws them as hit targets: inline code naming a
/// file of this Thread's (`TargetContext::resolve`) becomes a file link
/// whose text is the code, and `#212` becomes an `issue:212` link (opened on
/// the checkout's origin remote). Fenced code, inline code that is not a
/// file, and existing links are left as written; the copy reads the same
/// words either way.
fn link_targets(source: &str, context: &TargetContext) -> String {
    #[cfg(test)]
    LINKED.with(|linked| linked.set(linked.get() + 1));
    let mut out = String::with_capacity(source.len() + 64);
    let mut fence: Option<&str> = None;
    for line in source.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let marker = if trimmed.starts_with("```") {
            Some("```")
        } else if trimmed.starts_with("~~~") {
            Some("~~~")
        } else {
            None
        };
        match (fence, marker) {
            (None, Some(open)) => {
                fence = Some(open);
                out.push_str(line);
                continue;
            }
            (Some(open), Some(close)) if open == close => {
                fence = None;
                out.push_str(line);
                continue;
            }
            (Some(_), _) => {
                out.push_str(line);
                continue;
            }
            (None, None) => {}
        }
        // An indented code block is code too.
        if line.starts_with("    ") || line.starts_with('\t') {
            out.push_str(line);
            continue;
        }
        link_line(line, context, &mut out);
    }
    out
}

/// One prose line through `link_targets`.
fn link_line(line: &str, context: &TargetContext, out: &mut String) {
    let bytes = line.as_bytes();
    let mut at = 0;
    let mut plain = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'`' => {
                let ticks = line[at..].bytes().take_while(|b| *b == b'`').count();
                let fence = &line[at..at + ticks];
                let Some(close) = line[at + ticks..].find(fence) else {
                    at += ticks;
                    continue;
                };
                let inner = &line[at + ticks..at + ticks + close];
                let end = at + ticks + close + ticks;
                if let Some(path) = (ticks == 1).then(|| context.resolve(inner)).flatten() {
                    out.push_str(&line[plain..at]);
                    let (_, location) = split_location(inner.trim());
                    out.push('[');
                    out.push_str(&escape_link_text(inner.trim()));
                    out.push_str("](<");
                    out.push_str(&path.display().to_string());
                    if let Some(location) = location {
                        out.push(':');
                        out.push_str(location);
                    }
                    out.push_str(">)");
                    plain = end;
                }
                at = end;
            }
            // An existing link (or image) is left whole.
            b'[' => {
                let Some(close) = line[at..].find("](") else {
                    at += 1;
                    continue;
                };
                let Some(end) = line[at + close..].find(')') else {
                    at += 1;
                    continue;
                };
                at += close + end + 1;
            }
            b'#' if issue_ref_starts(line, at) => {
                let digits = line[at + 1..]
                    .bytes()
                    .take_while(u8::is_ascii_digit)
                    .count();
                let end = at + 1 + digits;
                out.push_str(&line[plain..at]);
                out.push_str(&format!("[#{0}](issue:{0})", &line[at + 1..end]));
                plain = end;
                at = end;
            }
            _ => at += line[at..].chars().next().map_or(1, char::len_utf8),
        }
    }
    out.push_str(&line[plain..]);
}

/// `#212` at `at`: a `#`, one to six digits, standing alone (after the line
/// start, whitespace or an opening bracket; before a non-word character).
fn issue_ref_starts(line: &str, at: usize) -> bool {
    let before = line[..at].chars().next_back();
    let alone_before = before.is_none_or(|ch| ch.is_whitespace() || matches!(ch, '(' | '['));
    let digits = line[at + 1..]
        .bytes()
        .take_while(u8::is_ascii_digit)
        .count();
    let after = line[at + 1 + digits..].chars().next();
    let alone_after = after.is_none_or(|ch| !(ch.is_alphanumeric() || ch == '_'));
    alone_before && (1..=6).contains(&digits) && alone_after
}

fn escape_link_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '[' | ']' | '\\' | '*' | '_' | '`') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

thread_local! {
    static ORIGINS: RefCell<HashMap<PathBuf, Option<String>>> = RefCell::new(HashMap::new());
}

/// The web page of issue `number` on the checkout's `origin` remote
/// (`git@github.com:owner/repo.git` → `https://github.com/owner/repo/issues/212`),
/// read once per checkout from its git config.
pub(crate) fn issue_url(workspace: &Path, number: &str) -> Option<String> {
    Some(format!("{}/issues/{number}", origin_base(workspace)?))
}

/// The web address of the forge repository `workspace`'s origin names.
pub fn origin_base(workspace: &Path) -> Option<String> {
    ORIGINS.with(|cache| {
        cache
            .borrow_mut()
            .entry(workspace.to_path_buf())
            .or_insert_with(|| origin_web_base(workspace))
            .clone()
    })
}

/// The origin remote's web base for the git checkout holding `dir`.
fn origin_web_base(dir: &Path) -> Option<String> {
    let dot_git = dir
        .ancestors()
        .map(|at| at.join(".git"))
        .find(|at| at.exists())?;
    let git_dir = if dot_git.is_file() {
        // A worktree: `gitdir: <path>`, its config in the common dir.
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let gitdir = PathBuf::from(text.trim().strip_prefix("gitdir:")?.trim());
        let gitdir = if gitdir.is_absolute() {
            gitdir
        } else {
            dot_git.parent()?.join(gitdir)
        };
        match std::fs::read_to_string(gitdir.join("commondir")) {
            Ok(common) => gitdir.join(common.trim()),
            Err(_) => gitdir,
        }
    } else {
        dot_git
    };
    let config = std::fs::read_to_string(git_dir.join("config")).ok()?;
    let mut in_origin = false;
    let mut url = None;
    for line in config.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_origin = line == "[remote \"origin\"]";
            continue;
        }
        if in_origin {
            if let Some(value) = line.strip_prefix("url").map(str::trim_start) {
                if let Some(value) = value.strip_prefix('=') {
                    url = Some(value.trim().to_string());
                    break;
                }
            }
        }
    }
    web_base(&url?)
}

/// A remote URL as its web page: `git@host:owner/repo.git`,
/// `ssh://git@host/owner/repo.git` and `https://host/owner/repo.git` all
/// read `https://host/owner/repo`.
pub(crate) fn web_base(remote: &str) -> Option<String> {
    let remote = remote.trim().trim_end_matches('/');
    let remote = remote.strip_suffix(".git").unwrap_or(remote);
    let (host, path) = if let Some(rest) = remote
        .strip_prefix("https://")
        .or_else(|| remote.strip_prefix("http://"))
    {
        rest.split_once('/')?
    } else if let Some(rest) = remote.strip_prefix("ssh://") {
        let rest = rest.split_once('@').map_or(rest, |(_, rest)| rest);
        let (host, path) = rest.split_once('/')?;
        (host.split(':').next().unwrap_or(host), path)
    } else {
        let rest = remote.split_once('@').map_or(remote, |(_, rest)| rest);
        rest.split_once(':')?
    };
    let host = host.rsplit('@').next().unwrap_or(host);
    (!host.is_empty() && path.contains('/')).then(|| format!("https://{host}/{path}"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    #[test]
    fn paths_are_encoded_and_source_locations_do_not_reach_the_os() {
        let dir = std::env::temp_dir();
        for (name, suffix) in [
            ("report.md", ":12:3"),
            ("report.md", "#L12-L15"),
            ("report one.md", ":12"),
            ("résumé #1.md", ""),
        ] {
            let path = dir.join(name);
            let expected = url::Url::from_file_path(&path).unwrap().to_string();
            for input in [
                format!("{}{suffix}", path.display()),
                format!("{expected}{suffix}"),
            ] {
                assert_eq!(
                    FileLink::resolve(&input, None).unwrap().url().as_deref(),
                    Some(expected.as_str()),
                    "{input}"
                );
            }
        }
        assert_eq!(
            FileLink::resolve("report%20one.md", Some(&dir))
                .unwrap()
                .path,
            dir.join("report one.md")
        );
    }
    /// A checkout and a symlink to it, as `/tmp` is to `/private/tmp` on
    /// macOS: (the checkout's real path, the link the Thread stands in).
    #[cfg(unix)]
    pub(crate) fn symlinked_checkout(name: &str) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("ferrite-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("repo")).unwrap();
        std::fs::write(dir.join("repo/f01.txt"), "file 01\n").unwrap();
        std::os::unix::fs::symlink(dir.join("repo"), dir.join("link")).unwrap();
        (std::fs::canonicalize(dir.join("repo")).unwrap(), dir.join("link"))
    }

    /// The agent names a file by its real path while the Thread stands in
    /// the checkout through a symlink: the file is still the checkout's.
    #[cfg(unix)]
    #[test]
    fn a_checkout_reached_through_a_symlink_holds_its_real_paths() {
        let (real, link) = symlinked_checkout("inside-checkout");
        let named = real.join("f01.txt");
        assert_eq!(inside_checkout(&named, &link), Some(Path::new("f01.txt")));
        assert_eq!(inside_checkout(&link.join("f01.txt"), &link), Some(Path::new("f01.txt")));
        assert_eq!(inside_checkout(Path::new("/elsewhere/f01.txt"), &link), None);
        let context = TargetContext {
            workspace: Some(link),
            known: Vec::new(),
        };
        assert_eq!(context.resolve(&named.to_string_lossy()), Some(named), "a file chip");
    }

    /// Inline code names a path a call named by the whole of it, by its tail
    /// at a `/`, or by a longer path ending in it; never by a tail cut
    /// mid-name.
    #[test]
    fn inline_code_resolves_to_a_known_path_at_a_slash() {
        let context = TargetContext {
            workspace: None,
            known: vec!["crates/ferrite/src/nav.rs".into(), "./src/lib.rs".into()],
        };
        let nav = Some(PathBuf::from("crates/ferrite/src/nav.rs"));
        assert_eq!(context.resolve("crates/ferrite/src/nav.rs"), nav);
        assert_eq!(context.resolve("nav.rs"), nav);
        assert_eq!(context.resolve("src/nav.rs:12"), nav);
        assert_eq!(context.resolve("av.rs"), None, "mid-name");
        assert_eq!(
            context.resolve("repo/src/lib.rs"),
            Some(PathBuf::from("./src/lib.rs")),
            "a longer path ending in a known one"
        );
        assert_eq!(context.resolve("xsrc/lib.rs"), None, "mid-name");
    }

    #[test]
    fn relative_paths_use_the_threads_checkout() {
        let checkout = std::env::temp_dir().join("project/.worktrees/task");
        let cwd = checkout.as_path();
        assert_eq!(
            FileLink::resolve("docs/report.md", Some(cwd)).unwrap().path,
            cwd.join("docs").join("report.md")
        );
        assert!(FileLink::resolve("report.md", None).is_none());
        for url in [
            "https://example.com/a.pdf",
            "https://example.com:123",
            "mailto:a@example.com",
            "mailto:123",
            "#heading",
        ] {
            assert!(FileLink::resolve(url, Some(cwd)).is_none(), "{url}");
        }
    }
}
