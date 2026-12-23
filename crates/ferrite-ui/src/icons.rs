//! Every icon the prototype draws, compiled into the binary, plus the one
//! helper that places one. gpui hands the string in `.path(..)` to
//! `AssetSource::load` verbatim — there is no base directory and no search
//! path — so these keys are the whole naming scheme.
//!
//! The files are embedded with `include_bytes!` rather than read from disk:
//! a plain `cargo build` produces a bare binary with no app bundle beside
//! it, so any path an on-disk source could resolve would be the developer's
//! worktree, not the shipped program's.
//!
//! The line icons (`LINE_ICONS`) carry `fill`, `stroke`, `stroke-width` and
//! the two `stroke-linecap`/`linejoin` attributes on their root element. In
//! the prototype those come from its `svg.i` class; resvg parses a
//! standalone file and never sees it, so an icon without them renders as a
//! filled blob. Every line icon strokes as the prototype's do,
//! `theme::ICON_STROKE` of a 24-unit box, so its drawn stroke scales with
//! its size (`theme::icon_stroke`): `Assets` sets the root's
//! `stroke-width` in the file's own viewBox (`restroke`), whatever width it
//! was drawn with (Lucide ships 2). Where the prototype draws a glyph (its
//! `IC`), the file is that drawing on its 24-unit box; the others keep
//! Lucide's shapes.
//!
//! The marks (`MARKS`) are drawn as their files draw them: the fill
//! logomarks (`codex.svg` and `claude.svg`, their path data copied verbatim
//! from the prototype), Ferrite's mark, the working ring (the prototype's
//! `.d-working`, a 1px ring 9px across) and the window's caption glyphs
//! (the platform's 1px).
//!
//! An `svg()` with no text color in scope paints **nothing, silently**:
//! `icon()` always sets one.

use std::borrow::Cow;

use gpui::prelude::*;
use gpui::{div, px, rgb, svg, AnyElement, AssetSource, SharedString, Svg};

use crate::theme;

macro_rules! icons {
    ($list:ident: $($name:literal),* $(,)?) => {
        const $list: &[(&str, &[u8])] = &[
            $((
                concat!("icons/", $name, ".svg"),
                include_bytes!(concat!("../assets/icons/", $name, ".svg")),
            )),*
        ];
    };
}

icons![
    LINE_ICONS:
    "sidebar",
    "chevron-down",
    "chevron-right",
    "close",
    "folder",
    "warning",
    "pencil",
    "check",
    "branch",
    "gear",
    "subagents",
    "copy",
    "resend",
    // ---- WP-A icons (append names above the end line)

    // (end WP-A)

    // ---- WP-B icons (append names above the end line)
    // (end WP-B)

    // ---- WP-C icons (append names above the end line)
    "bell",
    // (end WP-C)

    // ---- WP-D icons (append names above the end line)
    "stop",
    "file",
    "image",
    // (end WP-D)

    // ---- WP-E icons (append names above the end line)
    "board",
    // (end WP-E)

    // ---- WP-F icons (append names above the end line)
    "laptop",
    "plug",
    "server",
    // (end WP-F)

    // ---- WP-G icons (append names above the end line)
    // (end WP-G)
    // ---- Title-bar icons (Wave 2 lane N)
    "back",
    "forward",
    "diff",
    // (end title bar)
    // ---- UI refresh icons (SPEC §3.7), on a 24 grid.
    "panel-right",
    "details",
    "search",
    "archive",
    "plus",
    "terminal",
    "check-circle",
    "x-circle",
    "shield",
    "arrow-up",
    "arrow-down",
    "arrow-right",
    "arrow-left",
    "corner-down-left",
    "git-pull-request",
    "git-merge",
    "refresh",
    "external",
    "maximize",
    // A plan's pending step.
    "circle-dashed",
    "circle-minus",
    "circle-dot",
    // A row's more menu (the nav's `⋯`).
    "ellipsis",
    // A connector's row in the panel.
    "blocks",
    // Reply to a selection (Claude's bent-back arrow).
    "reply",
    // The lightbox's save, its zoom; a page's card and the preview's
    // expand turned back.
    "download",
    "zoom-in",
    "globe",
    "minimize",
    "chevrons-down-up",
    "chevrons-up-down",
    "list",
    "code",
    "pin",
    "clock",
    // (end UI refresh)
    // A side chat's Surface tab (Lucide's messages-square, T3's).
    "messages-square",
    // The nav's Thread card (T3 Code's): its status words' glyphs, the PR
    // chip's draft, the worktree on its checkout line, a pin's undo.
    "shield-question",
    "message-circle-question",
    "circle-alert",
    "git-pull-request-draft",
    "git-pull-request-closed",
    "folder-git-2",
    "pin-off",
    "undo-2",
    "redo-2",
    "alarm-clock",
    "alarm-clock-off",
    "folder-plus",
    "list-filter",
    "factory",
    "chart-no-axes-column",
    // A transcript work row's gutter (T3 Code's `TimelineToolActivityIcon`).
    "square-pen",
    "eye",
    // A watched PR's eye in the details card, slashed on hover (T3's).
    "eye-off",
    "brain",
    "hammer",
    "wrench",
    "bot",
    "zap",
    "message-circle",
    "list-todo",
    "app-window",
    // The Composer and its model picker (T3's): a skill token's cube, the
    // steer glyph, the picker's favourites, Fast, its permission chevron,
    // a worktree in the workspace menu.
    "box",
    "corner-up-right",
    "corner-left-up",
    "star",
    "chevron-up",
    "folder-git",
    // The Panel's Surfaces: a side chat's delete, the Changes toolbar's
    // view tools.
    "trash-2",
    "rows-3",
    "columns-2",
    "rows-2",
    "text-wrap",
    "pilcrow",
    "flask-conical-off",
    // The prototype's own glyphs (`docs/design/look/prototype.html`'s
    // `IC`): the sidebar's foot, its search row and a row's actions, and
    // its 12px caret; and its `QUOTE`, the Cite pill's and a cited reply's
    // mark.
    "quote",
    "sliders",
    "pen-line",
    "park",
    "clock-face",
    "caret-right",
];

icons![
    MARKS:
    "codex",
    "claude",
    "grok",
    "gemini",
    "ferrite-upper",
    "ferrite-lower",
    "ferrite-mono",
    "spin-ring",
    "tick",
    "layers",
    "window-minimize",
    "window-maximize",
    "window-restore",
    "window-close",
];

pub const SIDEBAR: &str = "icons/sidebar.svg";
pub const CHEVRON_DOWN: &str = "icons/chevron-down.svg";
pub const CHEVRON_LEFT: &str = "icons/chevron-left.svg";
pub const CHEVRON_RIGHT: &str = "icons/chevron-right.svg";
pub const CLOSE: &str = "icons/close.svg";
/// A pending or delivered file that is not an image: a 12px outline page.
pub const FILE: &str = "icons/file.svg";
pub const FOLDER: &str = "icons/folder.svg";
pub const WARNING: &str = "icons/warning.svg";
pub const PENCIL: &str = "icons/pencil.svg";
pub const CHECK: &str = "icons/check.svg";
/// The model picker's chosen model (the prototype's `tick`).
pub const TICK: &str = "icons/tick.svg";
/// The prototype's `layers`: a past session to bring back.
pub const LAYERS: &str = "icons/layers.svg";
pub const BRANCH: &str = "icons/branch.svg";
pub const CODEX: &str = "icons/codex.svg";
pub const CLAUDE: &str = "icons/claude.svg";
pub const GROK: &str = "icons/grok.svg";
pub const GEMINI: &str = "icons/gemini.svg";
const FERRITE_UPPER: &str = "icons/ferrite-upper.svg";
const FERRITE_LOWER: &str = "icons/ferrite-lower.svg";
/// The settings gear.
pub const GEAR: &str = "icons/gear.svg";
/// A parent Agent branching to two children. (The nav no longer draws it:
/// a row's subagents are its tooltip.)
pub const SUBAGENTS: &str = "icons/subagents.svg";
/// The four caption marks the Windows titlebar draws (`titlebar.rs`). They
/// are 10px chrome, not 16px UI: on a 10-unit viewBox the line family's
/// stroke would render a blob, so these carry the 1px hairline Windows' own
/// caption glyphs use, with a square cap — every one of them is an unjoined
/// straight run.
pub const WINDOW_MINIMIZE: &str = "icons/window-minimize.svg";
pub const WINDOW_MAXIMIZE: &str = "icons/window-maximize.svg";
pub const WINDOW_RESTORE: &str = "icons/window-restore.svg";
pub const WINDOW_CLOSE: &str = "icons/window-close.svg";
pub const COPY: &str = "icons/copy.svg";
pub const RESEND: &str = "icons/resend.svg";
/// Ferrite's mark as one monochrome path, for the answer gutter (the
/// gradient mark is reserved for the animated working line).
pub const FERRITE_MONO: &str = "icons/ferrite-mono.svg";

// ---- WP-A icon names (append consts above the end line)
// (end WP-A)

// ---- WP-B icon names (append consts above the end line)
// (end WP-B)

// ---- WP-C icon names (append consts above the end line)
/// The notifications bell, in the line family (it replaces the kit's
/// Lucide bell, whose 24-box stroke read heavier than the gear beside it).
pub const BELL: &str = "icons/bell.svg";
// (end WP-C)

// ---- WP-D icon names (append consts above the end line)
/// An image attachment's mark (the prototype's `img`): a frame, a ridge
/// and a sun.
pub const IMAGE: &str = "icons/image.svg";
// (end WP-D)

// ---- WP-E icon names (append consts above the end line)
/// A board of Panes: three columns of cards, in the line family.
pub const BOARD: &str = "icons/board.svg";
// (end WP-E)

// ---- WP-F icon names (append consts above the end line)
/// The machine a Thread runs on (the Overview's Environment): the
/// prototype's laptop, a screen over its base.
pub const LAPTOP: &str = "icons/laptop.svg";
/// An MCP server (the Panel's Details: Connectors), Lucide's plug.
pub const PLUG: &str = "icons/plug.svg";
/// Another machine (the nav row of a Thread that lives on one, and its
/// hover card) and an MCP server: the prototype's two stacked units.
pub const SERVER: &str = "icons/server.svg";

/// A machine's icon, T3 Code's `EnvironmentMachineIcon`: this computer's
/// laptop, any other machine's server.
pub const fn machine(here: bool) -> &'static str {
    if here {
        LAPTOP
    } else {
        SERVER
    }
}
// (end WP-F)

// ---- Title-bar icon names (Wave 2 lane N)
/// The head's history arrows: the prototype's `right`, and turned round
/// for Back.
pub const BACK: &str = "icons/back.svg";
pub const FORWARD: &str = "icons/forward.svg";
/// Changes, and the branch's Review: the prototype's `±`.
pub const DIFF: &str = "icons/diff.svg";
// (end title bar)

// ---- UI refresh icon names (SPEC §3.7; the phases after 0 draw them)
/// The right panel's toggle.
pub const PANEL_RIGHT: &str = "icons/panel-right.svg";
/// A window with its small card at the top right: the details card's
/// Context row.
pub const DETAILS: &str = "icons/details.svg";
/// The nav's `Search` view and the palette's input.
pub const SEARCH: &str = "icons/search.svg";
/// The nav's `Parked` view.
pub const ARCHIVE: &str = "icons/archive.svg";
/// Add: a new Project, a new Thread, attach.
pub const PLUS: &str = "icons/plus.svg";
/// An idle Thread's mark, and `Main`'s tab: a square holding `>_`.
pub const TERMINAL: &str = "icons/terminal.svg";
/// Done: a check in a ring (a shape, never a hue).
pub const CHECK_CIRCLE: &str = "icons/check-circle.svg";
/// Failed: a cross in a ring.
pub const X_CIRCLE: &str = "icons/x-circle.svg";
/// A plan's step still to do: a dashed ring.
pub const CIRCLE_DASHED: &str = "icons/circle-dashed.svg";
/// A plan's step the turn stopped on: a bar in a ring.
pub const CIRCLE_MINUS: &str = "icons/circle-minus.svg";
/// Checks still running, or awaiting approval: a dot in a ring.
pub const CIRCLE_DOT: &str = "icons/circle-dot.svg";
/// A row's more menu: `⋯`, under the pointer (the prototype's `dots`,
/// heavier than the family so its dots read).
pub const ELLIPSIS: &str = "icons/ellipsis.svg";
/// The permission mode.
pub const SHIELD: &str = "icons/shield.svg";
/// The send circle while a turn runs and nothing is typed (the
/// prototype's `stop`, an outline).
pub const STOP: &str = "icons/stop.svg";
/// Send; a commit not pushed.
pub const ARROW_UP: &str = "icons/arrow-up.svg";
/// A commit to pull.
pub const ARROW_DOWN: &str = "icons/arrow-down.svg";
/// A pull request's head branch into its base.
pub const ARROW_RIGHT: &str = "icons/arrow-right.svg";
/// A palette view's way back (T3's `ArrowLeftIcon`).
pub const ARROW_LEFT: &str = "icons/arrow-left.svg";
/// The palette cursor row's enter hint.
pub const CORNER_DOWN_LEFT: &str = "icons/corner-down-left.svg";
/// Reply to a selection: quote it into the Composer.
pub const REPLY: &str = "icons/reply.svg";
/// An open, draft or closed pull request.
pub const GIT_PULL_REQUEST: &str = "icons/git-pull-request.svg";
/// A merged pull request.
pub const GIT_MERGE: &str = "icons/git-merge.svg";
/// Read the pull request again.
pub const REFRESH: &str = "icons/refresh.svg";
/// Open on GitHub.
pub const EXTERNAL: &str = "icons/external.svg";
/// Maximize the side panel.
pub const MAXIMIZE: &str = "icons/maximize.svg";
/// A connector's row in the panel: Lucide's blocks.
pub const BLOCKS: &str = "icons/blocks.svg";
/// Save a copy (the lightbox's download).
pub const DOWNLOAD: &str = "icons/download.svg";
/// Zoom an image between fit and its own size.
pub const ZOOM_IN: &str = "icons/zoom-in.svg";
/// A page: its card's mark until a picture of it is drawn.
pub const GLOBE: &str = "icons/globe.svg";
/// Turn an expanded preview back to its width (`MAXIMIZE`'s undo).
pub const MINIMIZE: &str = "icons/minimize.svg";
/// Files: collapse every folder.
pub const COLLAPSE_ALL: &str = "icons/chevrons-down-up.svg";
/// Changes: open every file (`COLLAPSE_ALL`'s undo).
pub const EXPAND_ALL: &str = "icons/chevrons-up-down.svg";
/// Files: the tree's door; Changes: its file list; the sidebar's
/// project filter and the Thread details card's toggle.
pub const LIST: &str = "icons/list.svg";
/// A source file in the Files tree (Claude's `<>`).
pub const CODE: &str = "icons/code.svg";
/// A pinned Thread: the bell's row action.
pub const PIN: &str = "icons/pin.svg";
pub const CLOCK: &str = "icons/clock.svg";
// (end UI refresh)
/// A side chat: its Surface tab and the + menu's row.
pub const MESSAGES_SQUARE: &str = "icons/messages-square.svg";
/// A request's kind: an approval or plan waits, a question waits, a run
/// failed or its tests fail.
pub const SHIELD_QUESTION: &str = "icons/shield-question.svg";
pub const MESSAGE_CIRCLE_QUESTION: &str = "icons/message-circle-question.svg";
pub const CIRCLE_ALERT: &str = "icons/circle-alert.svg";
/// A draft PR.
pub const GIT_PULL_REQUEST_DRAFT: &str = "icons/git-pull-request-draft.svg";
/// A closed pull request.
pub const GIT_PULL_REQUEST_CLOSED: &str = "icons/git-pull-request-closed.svg";
/// A Thread working in a worktree, on its card's checkout line.
pub const FOLDER_GIT: &str = "icons/folder-git-2.svg";
/// A pinned card's pin under the pointer: the press unpins.
pub const PIN_OFF: &str = "icons/pin-off.svg";
/// The nav's shelves and chrome (T3's lucide glyphs): a parked row's
/// Revive, a snoozed row's wake time and Wake, the head's Add project, New
/// thread, Project filter and Factory, the foot's Usage.
pub const UNDO_2: &str = "icons/undo-2.svg";
pub const REDO_2: &str = "icons/redo-2.svg";
pub const ALARM_CLOCK: &str = "icons/alarm-clock.svg";
pub const ALARM_CLOCK_OFF: &str = "icons/alarm-clock-off.svg";
pub const FOLDER_PLUS: &str = "icons/folder-plus.svg";
pub const LIST_FILTER: &str = "icons/list-filter.svg";
pub const FACTORY: &str = "icons/factory.svg";
pub const CHART_NO_AXES_COLUMN: &str = "icons/chart-no-axes-column.svg";
/// A transcript work row's glyphs (`tools::ToolIcon`).
pub const SQUARE_PEN: &str = "icons/square-pen.svg";
pub const EYE: &str = "icons/eye.svg";
/// A watched PR's eye as a press stops it (T3's `EyeOffIcon`).
pub const EYE_OFF: &str = "icons/eye-off.svg";
pub const BRAIN: &str = "icons/brain.svg";
pub const HAMMER: &str = "icons/hammer.svg";
pub const WRENCH: &str = "icons/wrench.svg";
pub const BOT: &str = "icons/bot.svg";
pub const ZAP: &str = "icons/zap.svg";
pub const MESSAGE_CIRCLE: &str = "icons/message-circle.svg";
pub const LIST_TODO: &str = "icons/list-todo.svg";
pub const APP_WINDOW: &str = "icons/app-window.svg";
/// A skill token's cube (Lucide's `box`, T3's skill chip).
pub const BOX: &str = "icons/box.svg";
/// The send circle while a turn runs: what is typed steers it.
pub const CORNER_UP_RIGHT: &str = "icons/corner-up-right.svg";
/// The way back to a Subagent's parent (Lucide's `corner-left-up`, T3's
/// Lineage parent row).
pub const CORNER_LEFT_UP: &str = "icons/corner-left-up.svg";
/// A favourite model.
pub const STAR: &str = "icons/star.svg";
pub const CHEVRON_UP: &str = "icons/chevron-up.svg";
/// `Cite` on a selection.
pub const QUOTE: &str = "icons/quote.svg";
/// An existing worktree in the workspace menu (`FOLDER_GIT` is a new one).
pub const FOLDER_GIT_EXISTING: &str = "icons/folder-git.svg";
/// A side chat's delete, in its Surface's head.
pub const TRASH: &str = "icons/trash-2.svg";
/// The Changes toolbar: Stacked and Split, Wrap, Whitespace, Hide test
/// files, File tree.
pub const ROWS: &str = "icons/rows-3.svg";
pub const COLUMNS: &str = "icons/columns-2.svg";
/// The Terminal's split down, beside `COLUMNS` for right.
pub const ROWS_2: &str = "icons/rows-2.svg";
pub const TEXT_WRAP: &str = "icons/text-wrap.svg";
pub const PILCROW: &str = "icons/pilcrow.svg";
pub const FLASK_OFF: &str = "icons/flask-conical-off.svg";
/// The prototype's glyphs: Settings' sliders, New thread's pen, Park's
/// box, the clock of Snooze and of a recent Thread's row (the empty board,
/// the palette), and the caret a shelf points with (the
/// prototype's `right`, drawn as `CHEVRON_RIGHT` is).
pub const SLIDERS: &str = "icons/sliders.svg";
pub const PEN_LINE: &str = "icons/pen-line.svg";
pub const PARK: &str = "icons/park.svg";
pub const CLOCK_FACE: &str = "icons/clock-face.svg";
pub const CARET_RIGHT: &str = "icons/caret-right.svg";
/// The working ring (the prototype's `.d-working`), a mark: its file is the
/// ring's 9px box and the 1px border the prototype draws (its 1.5px floored
/// to the CSS pixel, as Chromium floors a border), open on its right
/// quarter.
pub const SPIN_RING: &str = "icons/spin-ring.svg";

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let find = |list: &'static [(&'static str, &'static [u8])]| {
            list.iter().find(|(name, _)| *name == path).map(|(_, bytes)| *bytes)
        };
        Ok(find(LINE_ICONS)
            .map(|bytes| Cow::Owned(restroke(bytes)))
            .or_else(|| find(MARKS).map(Cow::Borrowed))
            .or_else(|| gpui::assets::Assets::get(path).map(|asset| asset.data)))
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        Ok(LINE_ICONS
            .iter()
            .chain(MARKS)
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::new_static(name))
            .collect())
    }
}

/// One icon, square, tinted. gpui derives an SVG's scale from the element's
/// **width only** and centers the result, so the element must be square —
/// every icon here has a square viewBox.
pub fn icon(path: &'static str, size: f32, color: u32) -> Svg {
    svg()
        .path(path)
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .text_color(rgb(color))
}

/// A line icon's file with its root's `stroke-width` set to the family's
/// weight in its own viewBox's units: what an icon drawn as wide as its
/// viewBox strokes (`theme::icon_stroke`), so the drawn stroke scales with
/// the icon as the prototype's `svg.i` does. A child's own `stroke-width`
/// (the dots' heavier one) stands, as it does under the class.
fn restroke(svg: &[u8]) -> Vec<u8> {
    let Some((root, body)) = std::str::from_utf8(svg)
        .ok()
        .and_then(|text| text.split_at_checked(text.find('>')?))
    else {
        return svg.to_vec();
    };
    let view = root
        .split_once(r#"viewBox=""#)
        .and_then(|(_, rest)| rest.split('"').next())
        .and_then(|view| view.split_whitespace().nth(2)?.parse::<f32>().ok());
    let (Some(view), Some((before, rest))) = (view, root.split_once(r#"stroke-width=""#))
    else {
        return svg.to_vec();
    };
    let after = rest.split_once('"').map_or("", |(_, after)| after);
    format!(r#"{before}stroke-width="{}"{after}{body}"#, theme::icon_stroke(view)).into_bytes()
}

/// Ferrite's mark at rest: its two shards, drawn assembled. A finished
/// answer is not live, so its mark does not move.
pub fn ferrite_icon(size: f32) -> AnyElement {
    let shard = |path| {
        svg()
            .absolute()
            .top_0()
            .left_0()
            .w(px(size))
            .h(px(size))
            .path(path)
            // GPUI skips `paint_svg` without a concrete text color, even
            // where the SVG paints only its own gradient.
            .text_color(rgb(theme::TEXT))
    };
    div()
        .relative()
        .flex_shrink_0()
        .w(px(size))
        .h(px(size))
        .child(shard(FERRITE_UPPER))
        .child(shard(FERRITE_LOWER))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every name a render site can write resolves to real bytes, and the
    /// bytes are an SVG. A typo here is a silently blank element at paint
    /// time, so it is caught at test time instead.
    #[test]
    fn every_icon_key_loads_an_svg() {
        for key in [
            SIDEBAR,
            BELL,
            CHEVRON_DOWN,
            CHEVRON_LEFT,
            CHEVRON_RIGHT,
            CLOSE,
            FOLDER,
            WARNING,
            PENCIL,
            CHECK,
            BRANCH,
            CODEX,
            CLAUDE,
            FERRITE_UPPER,
            FERRITE_LOWER,
            GEAR,
            SUBAGENTS,
            WINDOW_MINIMIZE,
            WINDOW_MAXIMIZE,
            WINDOW_RESTORE,
            WINDOW_CLOSE,
            COPY,
            RESEND,
            FERRITE_MONO,
            IMAGE,
            BOARD,
        ]
        .into_iter()
        .chain(REFRESH_ICONS)
        .chain(TITLE_BAR_ICONS)
        .chain(WORK_ROW_ICONS)
        {
            let bytes = Assets
                .load(key)
                .expect("the asset source never errors")
                .unwrap_or_else(|| panic!("{key} is embedded"));
            let svg = std::str::from_utf8(&bytes).expect("an SVG is text");
            assert!(svg.starts_with("<svg "), "{key} is an svg element");
            assert!(svg.contains("viewBox="), "{key} declares a viewBox");
        }
    }

    /// Every line icon carries the prototype's `svg.i` attributes on its
    /// root, or resvg renders it as a filled blob, and strokes
    /// `theme::ICON_STROKE` of a 24-unit box whatever its file's viewBox, so
    /// the drawn stroke scales with the icon: 0.875px at 14, 0.75 at 12.
    /// Only the root's stroke changes.
    #[test]
    fn line_icons_stroke_the_prototypes_weight_at_every_size() {
        assert!((theme::icon_stroke(theme::ICON) - 0.875).abs() < 1e-6);
        assert!((theme::icon_stroke(theme::ICON_SM) - 0.75).abs() < 1e-6);
        // The sidebar toggle is the prototype's own drawing: a 20-unit box.
        let sidebar = Assets.load(SIDEBAR).unwrap().unwrap();
        let sidebar = std::str::from_utf8(&sidebar).unwrap();
        assert!(sidebar.contains(r#"viewBox="0 0 20 20""#));
        assert!(sidebar.contains(r#"<rect x="2.5" y="3" width="15" height="14" rx="2.5"/>"#));
        assert!(sidebar.contains(r#"<path d="M7.5 3v14"/>"#));

        let unstroked = |svg: &str| {
            svg.replacen(
                &format!(r#"stroke-width="{}""#, attr(svg, "stroke-width")),
                "",
                1,
            )
        };
        for (key, file) in LINE_ICONS {
            let bytes = Assets.load(key).unwrap().unwrap();
            let svg = std::str::from_utf8(&bytes).unwrap();
            assert!(svg.contains(r#"fill="none""#), "{key} does not fill");
            assert!(svg.contains(r#"stroke="currentColor""#), "{key} strokes");
            for size in [theme::ICON_SM, theme::ICON, theme::ICON_LG] {
                assert!(
                    (drawn_stroke(svg, size) - theme::icon_stroke(size)).abs() < 0.001,
                    "{key} draws {} at {size}px, not {}",
                    drawn_stroke(svg, size),
                    theme::icon_stroke(size)
                );
            }
            let file = std::str::from_utf8(file).unwrap();
            assert_eq!(unstroked(svg), unstroked(file), "{key} changes only its stroke");
        }
        // The dots keep their own heavier stroke, as the prototype's do.
        let dots = Assets.load(ELLIPSIS).unwrap().unwrap();
        assert!(std::str::from_utf8(&dots).unwrap().contains(r#"stroke-width="2.4""#));
    }

    /// A mark is drawn as its file draws it: the logomarks fill, the
    /// working ring strokes the prototype's 1px border at its 9px, the
    /// caption glyphs the platform's 1px at theirs.
    #[test]
    fn marks_draw_as_their_files_do() {
        for (key, file) in MARKS {
            assert_eq!(&*Assets.load(key).unwrap().unwrap(), *file, "{key}");
        }
        for key in [CODEX, CLAUDE, GROK, GEMINI] {
            let bytes = Assets.load(key).unwrap().unwrap();
            let svg = std::str::from_utf8(&bytes).unwrap();
            assert!(svg.contains(r#"fill="currentColor""#), "{key} fills");
            assert!(!svg.contains("stroke"), "{key} is a fill logomark");
        }
        let ring = Assets.load(SPIN_RING).unwrap().unwrap();
        let ring = std::str::from_utf8(&ring).unwrap();
        assert!((drawn_stroke(ring, theme::DOT + theme::S1) - 1.0).abs() < 0.001);
        let close = Assets.load(WINDOW_CLOSE).unwrap().unwrap();
        let close = std::str::from_utf8(&close).unwrap();
        assert!((drawn_stroke(close, theme::CAPTION_GLYPH) - 1.0).abs() < 0.001);
    }

    /// The title bar's line icons (Wave 2), in the family.
    const TITLE_BAR_ICONS: [&str; 3] = [BACK, FORWARD, DIFF];

    /// A work row's Lucide glyphs.
    const WORK_ROW_ICONS: [&str; 10] = [
        SQUARE_PEN,
        EYE,
        BRAIN,
        HAMMER,
        WRENCH,
        BOT,
        ZAP,
        MESSAGE_CIRCLE,
        LIST_TODO,
        APP_WINDOW,
    ];

    /// The UI refresh's line icons (SPEC §3.7), all in the family.
    const REFRESH_ICONS: [&str; 43] = [
        PANEL_RIGHT,
        SEARCH,
        ARCHIVE,
        PLUS,
        TERMINAL,
        CHECK_CIRCLE,
        X_CIRCLE,
        SHIELD,
        ARROW_UP,
        ARROW_DOWN,
        ARROW_RIGHT,
        CORNER_DOWN_LEFT,
        GIT_PULL_REQUEST,
        GIT_MERGE,
        REFRESH,
        EXTERNAL,
        MAXIMIZE,
        CIRCLE_DASHED,
        CIRCLE_MINUS,
        ELLIPSIS,
        LAPTOP,
        PLUG,
        SERVER,
        BLOCKS,
        REPLY,
        DOWNLOAD,
        ZOOM_IN,
        GLOBE,
        MINIMIZE,
        COLLAPSE_ALL,
        LIST,
        CODE,
        PIN,
        UNDO_2,
        REDO_2,
        ALARM_CLOCK,
        ALARM_CLOCK_OFF,
        EYE_OFF,
        FOLDER_PLUS,
        SQUARE_PEN,
        LIST_FILTER,
        FACTORY,
        CHART_NO_AXES_COLUMN,
    ];

    fn attr(svg: &str, name: &str) -> String {
        let at = svg.find(&format!("{name}=\"")).unwrap() + name.len() + 2;
        let end = at + svg[at..].find('"').unwrap();
        svg[at..end].to_string()
    }

    /// `stroke-width × size / viewBox`: the stroke an icon draws at `size`.
    fn drawn_stroke(svg: &str, size: f32) -> f32 {
        let stroke: f32 = attr(svg, "stroke-width").parse().unwrap();
        let view: f32 = attr(svg, "viewBox")
            .split_whitespace()
            .nth(2)
            .unwrap()
            .parse()
            .unwrap();
        stroke * size / view
    }

    /// A name nothing embeds is `Ok(None)`, not an error: gpui asks for a
    /// path per frame and must not be handed a failure it cannot act on.
    #[test]
    fn an_unknown_key_is_absent_rather_than_an_error() {
        assert!(Assets.load("icons/nope.svg").unwrap().is_none());
        assert_eq!(
            Assets.list("icons/").unwrap().len(),
            LINE_ICONS.len() + MARKS.len()
        );
    }
}
