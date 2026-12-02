//! Ferrite's look: every colour, face, size, radius and duration, named once.
//!
//! The picture is `docs/design/look/prototype.html`; `measured.md` beside it
//! holds its computed values and `README.md` the operator's rules and the
//! motion table. The base block below is the prototype's token set and the
//! only place a colour literal is written. Every other token here is an
//! alias of a base token, or arithmetic over them, for a surface that needs
//! a name of its own. Core stays colour-blind. Dark only (ADR 0013,
//! ADR 0033).
//!
//! An opaque colour is a `u32` `0xRRGGBB` (`rgb(TEXT)`); a colour with alpha
//! is a [`Paint`] (`.bg(HOVER)`), so `rgb()` can never swallow its alpha.

use gpui::FontWeight;

/// A colour with alpha, `0xRRGGBBAA`. It converts into `Hsla`, `Rgba` and
/// `Fill`, so `.bg(SEL)` and `.border_color(LINE)` just work, and `rgb()`
/// refuses it: the one mistake a bare `u32` would let through silently
/// (`rgb()` of an `0xRRGGBBAA` drops the red byte and paints the rest).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Paint(pub u32);

impl Paint {
    /// An opaque `0xRRGGBB`, where an API takes a `Paint`.
    pub const fn solid(rgb: u32) -> Paint {
        Paint((rgb << 8) | 0xff)
    }

    /// The raw `0xRRGGBBAA`, for an API that takes one (`rgba()`).
    pub const fn rgba(self) -> u32 {
        self.0
    }

    /// Whether nothing under it shows through.
    pub const fn is_opaque(self) -> bool {
        self.0 & 0xff == 0xff
    }

    pub fn hsla(self) -> gpui::Hsla {
        gpui::rgba(self.0).into()
    }
}

/// CSS `color-mix(in oklab, rgb amount, transparent)`: `rgb` at `amount`
/// opacity, rounded to the byte as a browser does.
pub const fn mix(rgb: u32, amount: f32) -> Paint {
    Paint((rgb << 8) | (amount * 255.0 + 0.5) as u32)
}

impl From<Paint> for gpui::Rgba {
    fn from(paint: Paint) -> Self {
        gpui::rgba(paint.0)
    }
}

impl From<Paint> for gpui::Hsla {
    fn from(paint: Paint) -> Self {
        gpui::rgba(paint.0).into()
    }
}

impl From<Paint> for gpui::Fill {
    fn from(paint: Paint) -> Self {
        gpui::rgba(paint.0).into()
    }
}

impl From<Paint> for gpui::Background {
    fn from(paint: Paint) -> Self {
        gpui::rgba(paint.0).into()
    }
}

// ================================================================== base
//
// The prototype's token set, `docs/design/look/prototype.html` as measured in
// `docs/design/look/measured.md`. Names follow its custom properties
// (`--ground` is `GROUND`, `--t-md` is `T_MD`, `--r-ctl` is `R_CTL`, `--s4`
// is `S4`); a value it measures without naming is named by its role. This
// block is the only place a literal colour, size, radius or duration is
// written. Every token below it is one of these, or arithmetic over them.

// ---------------------------------------------------------------- colours

pub const GROUND: u32 = 0x171717;
pub const SURFACE: u32 = GROUND;
pub const SUNKEN: u32 = 0x141414;
pub const FLOAT: u32 = 0x1e1e1e;
pub const INK: u32 = 0xf4f4f4;
pub const ACCENT: u32 = 0xededed;
pub const ON_ACCENT: u32 = 0x171717;
pub const OK: u32 = 0x74cd87;
pub const WARN: u32 = 0xe2b54e;
pub const DANGER: u32 = 0xe5534b;
pub const WORK: u32 = 0xa1a1a1;
pub const OXIDE: u32 = 0xeb935c;
pub const STEEL: u32 = 0xc9c9c9;
pub const MERGED: u32 = 0x8d8bed;

/// `--text`: what is read.
pub const TEXT: u32 = INK;
/// `--text-2`, ink 64% over the surface (mixed in oklab): meta.
pub const TEXT_2: u32 = 0x9c9c9c;
/// `--text-3`, ink 42% over the surface: structure, ages, idle icons.
pub const TEXT_3: u32 = 0x6a6a6a;
/// A sidebar row's title at rest.
pub const TEXT_ROW: u32 = 0xc7c7c7;

/// The provider badges' grounds and their white letter.
pub const PROVIDER_CLAUDE: u32 = 0xd97757;
pub const PROVIDER_CODEX: u32 = 0x10a37f;
pub const PROVIDER_INK: u32 = 0xffffff;

/// The terminal's ANSI black, blue and cyan: content colours the prototype
/// gives no role. Every other ANSI slot is a hue above.
pub const ANSI_BLACK: u32 = 0x2a2a2a;
pub const ANSI_BLUE: u32 = 0x7aa8ee;
pub const ANSI_CYAN: u32 = 0x78ccd0;

pub const TRANSPARENT: Paint = Paint(0);
const BLACK: u32 = 0x000000;

/// `--line`: card rings, seams, rules.
pub const LINE: Paint = mix(INK, 0.07);
/// `--line-2`: a control's or a float's ring, table heads.
pub const LINE_2: Paint = mix(INK, 0.13);
/// `--hover`: every row, icon button and picker under the pointer.
pub const HOVER: Paint = mix(INK, 0.045);
/// `--sel`: the selected row, tab or meter track.
pub const SEL: Paint = mix(INK, 0.08);
/// `--accent-soft`: a picked option, an annotation.
pub const ACCENT_SOFT: Paint = mix(ACCENT, 0.14);
/// A button's or chip's glass fill, and under the pointer.
pub const CONTROL: Paint = mix(INK, 0.05);
pub const CONTROL_HOVER: Paint = mix(INK, 0.10);
/// A file chip's, the Enter button's and the undo bar's fill.
pub const GLASS: Paint = mix(INK, 0.06);
/// A key cap's fill.
pub const CAP: Paint = mix(INK, 0.12);
/// The primary button: fill and inset ring, at rest and under the pointer.
pub const PRIMARY: Paint = mix(INK, 0.13);
pub const PRIMARY_HOVER: Paint = mix(INK, 0.19);
pub const PRIMARY_RING: Paint = mix(INK, 0.30);
pub const PRIMARY_RING_HOVER: Paint = mix(INK, 0.44);
/// A code block's fill.
pub const CODE_FILL: Paint = mix(INK, 0.03);
/// A find match.
pub const FIND_MARK: Paint = mix(INK, 0.22);
/// An attachment chip's preview.
pub const CHIP_PREVIEW: Paint = mix(INK, 0.10);
/// A diff line added or removed.
pub const DIFF_ADD: Paint = mix(OK, 0.13);
pub const DIFF_DEL: Paint = mix(DANGER, 0.13);
/// The failure strip: fill and inset ring.
pub const FAIL_STRIP: Paint = mix(DANGER, 0.06);
pub const FAIL_STRIP_RING: Paint = mix(DANGER, 0.30);
/// The veil under a dialog, and under the lightbox.
pub const VEIL: Paint = mix(0x121212, 0.97);
pub const VEIL_LIGHTBOX: Paint = mix(BLACK, 0.62);
/// The float as glass: the Composer; the scroll-to-end and cite pills; the
/// composer menus, the details card and the find bar.
pub const FLOAT_GLASS: Paint = mix(FLOAT, 0.72);
pub const FLOAT_PILL: Paint = mix(FLOAT, 0.82);
pub const FLOAT_MENU: Paint = mix(FLOAT, 0.88);

/// `--lift`, every float's shadow: a `LINE_2` ring and this drop.
pub const LIFT: Paint = mix(BLACK, 0.6);
pub const LIFT_Y: f32 = 16.0;
pub const LIFT_BLUR: f32 = 40.0;
pub const LIFT_SPREAD: f32 = -12.0;

// ------------------------------------------------------------------- type

pub const FONT_UI: &str = "Inter";
pub const FONT_CODE: &str = "Geist Mono";

/// Key caps and project tags (in `FONT_CODE`).
pub const T_2XS: f32 = 10.0;
pub const T_XS: f32 = 11.0;
pub const T_SM: f32 = 12.0;
pub const T_MD: f32 = 13.0;
pub const T_LG: f32 = 14.0;
pub const T_XL: f32 = 16.0;
pub const T_2XL: f32 = 20.0;

/// Line heights, whole: gpui sets every line on a whole logical pixel, so
/// the prototype's `T_SM` and `T_MD` at 1.2 (14.4, 15.6), the transcript's
/// `T_MD` at `TX_LINE_RATIO` (19.5) and code's `T_SM` at 1.6 (19.2) draw
/// at these.
pub const LH_SM: f32 = 14.0;
pub const LH_MD: f32 = 16.0;
pub const LH_TX: f32 = 20.0;
pub const TX_LINE_RATIO: f32 = 1.5;
/// The Composer's input: `T_LG` on 20.
pub const LH_LG: f32 = 20.0;
pub const LH_CODE: f32 = 19.0;

/// Code.
pub const W_CODE: FontWeight = FontWeight::NORMAL;
/// What is read.
pub const W_BODY: FontWeight = FontWeight(450.0);
/// Titles, tabs, buttons, labels.
pub const W_LABEL: FontWeight = FontWeight::MEDIUM;
/// The brand, `**strong**`, headings.
pub const W_STRONG: FontWeight = FontWeight::SEMIBOLD;

// ------------------------------------------------------------------ space

pub const S1: f32 = 2.0;
pub const S2: f32 = 4.0;
pub const S3: f32 = 6.0;
pub const S4: f32 = 8.0;
pub const S5: f32 = 12.0;
pub const S6: f32 = 16.0;
/// The transcript's top padding and its gap between turns.
pub const S7: f32 = 20.0;

pub const HAIRLINE_W: f32 = 1.0;

// ------------------------------------------------------------------ radii

pub const R_CTL: f32 = 6.0;
pub const R_CARD: f32 = 8.0;
pub const R_PANE: f32 = 12.0;
/// A file chip, the undo button.
pub const R_CHIP: f32 = 5.0;
/// A key cap, a provider badge, a chip preview.
pub const R_CAP: f32 = 4.0;
/// A find mark.
pub const R_MARK: f32 = 3.0;
/// A meter and its fill.
pub const R_TIGHT: f32 = 2.0;

// ---------------------------------------------------------------- heights

pub const ROW: f32 = 28.0;
pub const CTL: f32 = 28.0;
pub const HEAD: f32 = 44.0;
/// A chip, a picker, a step row, the scroll-to-end pill.
pub const CTL_SM: f32 = 24.0;
/// A file chip, a remove badge, a row's actions.
pub const CTL_XS: f32 = 20.0;
/// A key cap, a status mark, a toggle.
pub const MARK: f32 = 16.0;
/// The find bar, the Enter button, the cite tray.
pub const BAR: f32 = 32.0;
/// The Composer's foot, the palette's query, the failure strip.
pub const BAR_LG: f32 = 40.0;

/// Icons: 14 drawn, 16 in a row's lead, 12 small; every stroke 1.5 of 24.
pub const ICON: f32 = 14.0;
pub const ICON_LG: f32 = 16.0;
pub const ICON_SM: f32 = 12.0;
pub const ICON_STROKE: f32 = 1.5;
/// A status dot.
pub const DOT: f32 = 7.0;

// ---------------------------------------------------------------- metrics

pub const SIDEBAR_W: f32 = 240.0;
pub const SIDE_PANEL_W: f32 = 320.0;
/// The transcript column, and its text inside the padding.
pub const TX_W: f32 = 672.0;
pub const TX_TEXT_W: f32 = 640.0;
pub const COMPOSER_W: f32 = 640.0;
pub const PALETTE_W: f32 = 560.0;
pub const SETTINGS_W: f32 = 820.0;
pub const SETTINGS_H: f32 = 600.0;
pub const DETAILS_W: f32 = 300.0;
pub const FIND_W: f32 = 300.0;
pub const TOAST_W: f32 = 240.0;
/// An image the agent read, as a thumbnail.
pub const THUMB: f32 = 56.0;
/// Between the window's edge and its cards.
pub const WINDOW_PAD: f32 = 8.0;

// ----------------------------------------------------------------- motion

/// One row of the README's motion table: a duration and its curve.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timing {
    pub ms: u64,
    pub ease: [f32; 4],
}

/// CSS `ease`: the curve wherever a row names none.
pub const EASE: [f32; 4] = [0.25, 0.1, 0.25, 1.0];
pub const EASE_OUT: [f32; 4] = [0.165, 0.84, 0.44, 1.0];
/// Past the end and back: the bubble's pop, a switch's knob.
pub const EASE_OVERSHOOT: [f32; 4] = [0.34, 1.3, 0.64, 1.0];
/// Tailwind's default curve: the chevron's turn.
pub const EASE_STANDARD: [f32; 4] = [0.4, 0.0, 0.2, 1.0];
pub const EASE_CHIP: [f32; 4] = [0.2, 0.9, 0.3, 1.0];

/// Streamed text fading in, by the run.
pub const MOTION_STREAM: Timing = Timing { ms: 500, ease: EASE_OUT };
/// The prompt bubble arriving: scales up from the right edge and rises.
pub const MOTION_BUBBLE: Timing = Timing { ms: 450, ease: EASE_OVERSHOOT };
pub const MOTION_BUBBLE_FROM: f32 = 0.92;
pub const MOTION_BUBBLE_RISE: f32 = 6.0;
pub const MOTION_CHEVRON: Timing = Timing { ms: 200, ease: EASE_STANDARD };
/// Buttons: hover, and the press.
pub const MOTION_BUTTON_HOVER: Timing = Timing { ms: 150, ease: EASE };
pub const MOTION_BUTTON_PRESS: f32 = 0.97;
/// Icon buttons, rows, tabs and Send: hover.
pub const MOTION_CONTROL_HOVER: Timing = Timing { ms: 120, ease: EASE };
/// Every press scales over this.
pub const MOTION_PRESS: Timing = Timing { ms: 120, ease: EASE };
pub const MOTION_MENU_IN: Timing = Timing { ms: 100, ease: EASE };
pub const MOTION_MENU_OUT: Timing = Timing { ms: 80, ease: EASE };
pub const MOTION_POPOVER_IN: Timing = Timing { ms: 120, ease: EASE };
pub const MOTION_POPOVER_OUT: Timing = Timing { ms: 100, ease: EASE };
pub const MOTION_DIALOG: Timing = Timing { ms: 200, ease: EASE };
pub const MOTION_CHIP_IN: Timing = Timing { ms: 300, ease: EASE_CHIP };
pub const MOTION_CHIP_OUT: Timing = Timing { ms: 160, ease: EASE };
pub const MOTION_CHIP_FROM: f32 = 0.95;
pub const MOTION_LIGHTBOX: Timing = Timing { ms: 260, ease: EASE_OUT };

// ============================================================= end of base

// ----------------------------------------------------------------- state

/// The find match the cursor is on, a step over `FIND_MARK`.
pub const FIND_ACTIVE_WASH: Paint = mix(INK, 0.4);

/// Whether a permission mode is Claude's `Manual` (its `default`: ask
/// before every change): the one mode whose footer word draws in
/// `WARN`, as the Claude app's does (its menu row stays
/// neutral). Every other mode,
/// the ones that ask less (accept edits, bypass) among them, wears the
/// plain meta ink.
pub fn mode_is_manual(mode: &str) -> bool {
    matches!(mode, "" | "default")
}

/// Whether a mode runs without asking the operator: picking it is
/// confirmed first.
pub fn mode_stops_asking(mode: &str) -> bool {
    matches!(mode, "bypassPermissions" | "never")
}

/// A permission mode's one-line description in the mode menu, by its id
/// (Claude's and Codex's), as Claude's own menu words them; `None` for a
/// mode Ferrite does not know.
pub fn mode_note(mode: &str) -> Option<&'static str> {
    Some(match mode {
        "default" => "Always ask before making changes",
        "acceptEdits" => "Automatically accept all file edits",
        "plan" => "Create a plan before making changes",
        "bypassPermissions" => "Accepts all permissions",
        "dontAsk" => "Deny anything not already allowed",
        "auto" => "Claude handles permission decisions",
        "untrusted" => "Ask before running untrusted commands",
        "on-request" => "Ask when a command needs approval",
        "never" => "Never ask; failures go back to the model",
        _ => return None,
    })
}

/// **The lexicon.** Every state word Ferrite prints about a Thread or an
/// agent, defined once next to the inks that colour them. State and value
/// words are always lowercase, even when they lead a row, and never carry an
/// em dash: a status line is `word · detail · project`, the `·` in
/// `TEXT_3`. Render sites name a word from here, never a literal, so the
/// notifications, the subagent strip, the nav and the Pane heads cannot
/// drift apart. Only the lead word of a line takes a colour (`word_ink`).
pub mod words {
    /// An agent is stopped until the operator acts (`WARN`).
    pub const NEEDS_YOU: &str = "needs you";
    /// The pill over a waiting Decision card (Claude's words; a pill's
    /// label, so sentence case).
    pub const NEEDS_INPUT: &str = "Needs your input";
    /// `NEEDS_YOU` counted past one (`2 need you`).
    pub const NEED_YOU: &str = "need you";

    /// A count of waiting agents: `1 needs you`, `2 need you`. The nav's
    /// tally and the bottom bar both say it so.
    pub fn needs_you(count: usize) -> String {
        let word = if count == 1 { NEEDS_YOU } else { NEED_YOU };
        format!("{count} {word}")
    }
    /// What a waiting agent needs: a permission request.
    pub const APPROVAL: &str = "approval";
    /// What a waiting agent needs: an answer.
    pub const QUESTION: &str = "question";
    /// A turn finished cleanly.
    pub const DONE: &str = "done";
    /// A turn or an agent failed (`DANGER`).
    pub const FAILED: &str = ferrite_core::digest::FAILED;
    /// Tests are failing (`DANGER`).
    pub const FAILING: &str = "failing";
    /// The operator (or the runtime) stopped the work.
    pub const INTERRUPTED: &str = "interrupted";
    /// Live work.
    pub const WORKING: &str = "working";
    /// Main is idle while its Subagents or background tasks still work.
    pub const BACKGROUND: &str = "background";
    /// What a waiting agent needs: its plan approved.
    pub const PLAN: &str = "plan";
    /// Not working and nothing unseen.
    pub const IDLE: &str = "idle";
    /// Waiting on the operator: the status filter's name for it.
    pub const BLOCKED: &str = "blocked";
    /// The nav card's words where T3's differ: a question waits on the
    /// operator's input, and a run is setting up before its clock starts.
    pub const INPUT: &str = "input";
    pub const SETTING_UP: &str = "setting up";
    /// An answer is on its way to the provider.
    pub const SENDING: &str = "sending";
}

/// A machine whose Server went (ADR 0026): what it last showed stays, at
/// this opacity, and takes no input until it is back.
pub const MACHINE_LOST_OPACITY: f32 = 0.5;

/// The ink a lexicon word wears when it leads a line: `needs you` is
/// `WARN`, `failed`/`failing` are `DANGER`, every other word is
/// `TEXT_2` — colour always means something needs you.
pub fn word_ink(word: &str) -> u32 {
    match word {
        words::NEEDS_YOU => WARN,
        words::FAILED | words::FAILING => DANGER,
        _ => TEXT_2,
    }
}

/// **Mode words** (C17, rule 2.11.5). A permission mode id never renders
/// raw: the known ids read as Claude Code prints them (`accept edits`,
/// `bypass permissions`, `plan`), in lowercase like every value word.
pub fn known_mode(id: &str) -> Option<&'static str> {
    match id {
        "acceptEdits" => Some("accept edits"),
        "bypassPermissions" => Some("bypass permissions"),
        "plan" => Some("plan"),
        _ => None,
    }
}

/// A permission mode's word (the mode chip's label, sentence-cased, when
/// the Session lists none), or `None` at the default (empty or `default`).
/// An unknown id is split at its camelCase humps and lowercased (`dontAsk`
/// → `dont ask`), so no raw id ever shows.
pub fn mode_word(id: &str) -> Option<gpui::SharedString> {
    if id.is_empty() || id == "default" {
        return None;
    }
    if let Some(word) = known_mode(id) {
        return Some(word.into());
    }
    let mut word = String::with_capacity(id.len() + 4);
    for (index, ch) in id.chars().enumerate() {
        if ch.is_uppercase() && index > 0 && !word.ends_with(' ') {
            word.push(' ');
        }
        word.extend(ch.to_lowercase());
    }
    Some(word.into())
}

// ---------------------------------------------------------------- syntax

/// Code in diffs and fences takes the base hues by class.
pub const SYN_KEYWORD: u32 = MERGED;
pub const SYN_FUNCTION: u32 = STEEL;
pub const SYN_TYPE: u32 = WARN;
pub const SYN_STRING: u32 = OK;
pub const SYN_NUMBER: u32 = OXIDE;
/// Comments, set italic.
pub const SYN_COMMENT: u32 = TEXT_3;
/// Everything the highlighter leaves unclassed, punctuation with it.
pub const SYN_PLAIN: u32 = TEXT;
pub const SYN_PUNCT: u32 = SYN_PLAIN;

/// Answer prose's ink: `TEXT` at 90%.
pub fn prose_ink() -> gpui::Hsla {
    gpui::Hsla::from(gpui::rgb(TEXT)).opacity(0.9)
}

/// A diff row's changed words: the row's hue at this alpha, over the row's
/// own wash (`DIFF_ADD`, `DIFF_DEL`).
pub const DIFF_WORD_ALPHA: f32 = 0.26;
pub const DIFF_ADDED_WORD: Paint = mix(OK, DIFF_WORD_ALPHA);
pub const DIFF_REMOVED_WORD: Paint = mix(DANGER, DIFF_WORD_ALPHA);
/// How far a shimmer over an ink other than `TEXT_2` lifts it toward
/// white at its crest (`components::shimmer_crest`); over `TEXT_2` it
/// crests at `TEXT`.
pub const SHIMMER_LIFT: f32 = 0.75;

// ------------------------------------------------------------------- type

/// The transcript's reading size (cmd-= / cmd-- / cmd-0, every Pane) is a
/// zoom over the whole transcript: the answer size is the setting's own px,
/// `T_MD` at Standard.
pub fn answer_text_size(size: ferrite_core::settings::ReadingSize) -> f32 {
    f32::from(size.px())
}

/// The line height paired with each reading size (`prose_line_height`).
pub fn answer_line_height(size: ferrite_core::settings::ReadingSize) -> f32 {
    prose_line_height(answer_text_size(size))
}

/// How much smaller a Group Pane's transcript is set than the reading
/// size, and how much larger a Solo one: none.
pub const TX_GROUP_STEP: f32 = 0.0;
pub const TX_SOLO_STEP: f32 = 0.0;
/// How much smaller a diff or a code fence is set than the transcript
/// around it: `T_SM` at Standard.
pub const TX_BLOCK_STEP: f32 = 1.0;

/// A transcript's text size: `TX_SOLO_STEP` over the reading size in
/// Solo, `TX_GROUP_STEP` under it in a Group Pane.
pub fn tx_size(size: ferrite_core::settings::ReadingSize, solo: bool) -> f32 {
    answer_text_size(size) + if solo { TX_SOLO_STEP } else { -TX_GROUP_STEP }
}

/// Headings are the body size: they stand apart by weight and ink. Kept as
/// a function so the Markdown path has one place to ask.
pub fn heading_scale(_level: u8) -> f32 {
    1.
}

/// A transcript size's line height, whole (`LH_TX` at `T_MD`).
pub fn prose_line_height(size: f32) -> f32 {
    (size * TX_LINE_RATIO).round()
}

/// 0.6em, Geist Mono's advance width (600/1000 em): every glyph's cell.
pub const CODE_ADVANCE: f32 = 0.6;
/// One cell of Geist Mono at `T_MD`, the grid's unit: every horizontal
/// metric on the code grid is a whole number of these.
pub const CH: f32 = T_MD * CODE_ADVANCE;
/// 108 cells, the prose measure: the most a paragraph, a code block or a
/// table runs before it wraps, at any reading size.
pub const MEASURE_CH: f32 = 108.0;

/// The non-ASCII glyphs Geist Mono sets: every one is in its cmap (asserted
/// by `theme::tests`). A rule the tests enforce, so it compiles only with
/// them.
#[cfg(test)]
pub const CHROME_GLYPHS: &[char] = &[
    '●', '○', '└', '├', '│', '─', '·', '•', '…', '↑', '↓', '←', '→', '↳', '↩', '⇧', '⇥', '⏎', '↵',
    '⌫', '±', '−', '—', '×', '›', '‹', '▲', '▼', '▶', '◀',
];
/// The glyphs the design uses that Geist Mono lacks: each is typed all the
/// same, and the platform's fallback face sets it. Asserted
/// *absent* from the face, so a face update that adds one is noticed.
#[cfg(any(test, feature = "test-support"))]
pub const FALLBACK_GLYPHS: &[char] = &[
    '❯', '✻', '◆', '⏵', '✓', '✗', '▾', '▸', '⌘', '⌥', '⌃', '⎿', '∴', '☐', '⎇', '■', '✢', '✳', '✶',
    '✽',
];

// ----------------------------------------------------------------- shell

/// The narrowest the sidebar resizes to.
pub const NAV_MIN_W: f32 = SIDEBAR_W - 2.0 * S6;
/// The head's project crumb, cut past this; a title never narrower.
pub const HEAD_PROJECT_MAX_W: f32 = 10.0 * S6;
pub const VIEW_TITLE_MIN_W: f32 = 5.0 * S4;
/// The title bar's two tools, the details card's toggle and the panel's.
pub const TITLE_TOOLS_W: f32 = 2.0 * CTL + S2;
/// The host traffic-light group: its close button's place in the head, and
/// the group's width (three `ICON` buttons `S3` apart).
pub const TRAFFIC_X: f32 = S5;
pub const TRAFFIC_Y: f32 = (HEAD - ICON) / 2.0;
pub const TRAFFIC_W: f32 = 3.0 * ICON + 2.0 * S3;
/// The history arrows in the head row, past the traffic lights.
pub const HISTORY_X: f32 = TRAFFIC_X + TRAFFIC_W + S4;
/// Between Panes on the board, both axes.
pub const GRID_GAP: f32 = ferrite_core::layout::GRID_GAP;

// ----------------------------------------------------------------- panel

/// The tab strip's widest tab, and its overflow chevrons: each scrolls by
/// `SURFACE_TAB_SCROLL_SHARE` of the visible width, never under
/// `SURFACE_TAB_SCROLL_MIN`.
pub const SURFACE_TAB_MAX_W: f32 = 9.0 * S6;
pub const SURFACE_TAB_SCROLL_MIN: f32 = 5.0 * CTL_SM;
pub const SURFACE_TAB_SCROLL_SHARE: f32 = 0.75;
/// A Surface's own row under the head (the Files editor's tabs and doors,
/// the Terminal's `⋯`).
pub const SURFACE_BAR_H: f32 = BAR + S2;
/// "Open a surface": the empty panel's column.
pub const SURFACE_EMPTY_W: f32 = 20.0 * S6;
/// The file preview beside the panel: its share of the window, within these.
pub const PANEL_PREVIEW_SHARE: f32 = 0.42;
pub const PANEL_PREVIEW_MIN_W: f32 = 26.0 * S6;
pub const PANEL_PREVIEW_MAX_W: f32 = 51.0 * S6;
/// A panel file block's two-line head: its icon on the content edge, its
/// text one `ROW` in.
pub const PANEL_ROW_H: f32 = 2.0 * CTL_SM;
pub const PANEL_ROW_ICON_X: f32 = 0.0;
pub const PANEL_ROW_ICON_Y: f32 = S4;
pub const PANEL_ROW_TEXT_X: f32 = ROW;
/// A changed file's actions, laid over its diffstat under the pointer.
pub const PANEL_FILE_ACTION: f32 = CTL_XS;
/// A hunk's inset and its sign column, in code cells.
pub const PANEL_HUNK_INSET_CELLS: f32 = 1.0;
pub const PANEL_HUNK_SIGN_CELLS: f32 = 2.5;

// ---------------------------------------------------------------- checks

pub const CHECK_MARK_RING: f32 = ICON_SM - HAIRLINE_W;
pub const CHECK_SKIP_DASH: f32 = S3 - HAIRLINE_W;

// -------------------------------------------------------------- pane body

/// The Pane body's bottom padding: Solo's, and a Group Pane's over its
/// compact Composer.
pub const BODY_PAD_B: f32 = S4;
pub const BODY_PAD_B_GROUP: f32 = S5;

pub fn body_pad_b(solo: bool) -> f32 {
    if solo { BODY_PAD_B } else { BODY_PAD_B_GROUP }
}
/// The text column of every transcript and Composer row: a small glyph and
/// its gap.
pub const GUTTER_W: f32 = ICON_SM + S4;

// --------------------------------------------------------------- controls

/// A disabled icon button's glyph, faded to this of its rest ink.
pub const ICON_DISABLED_OPACITY: f32 = 0.35;
/// A row with a one-line note under its label (a mode's description).
pub const FLOAT_ROW_NOTE_H: f32 = LH_LG + LH_SM + 2.0 * S2;
/// A menu row's side inset and inline padding; a float's text sits at
/// their sum.
pub const MENU_ROW_INSET_X: f32 = S2;
pub const MENU_ROW_PAD_X: f32 = S4;
pub const FLOAT_PAD_X: f32 = MENU_ROW_INSET_X + MENU_ROW_PAD_X;
/// The context menu's least width, and any floating list's height cap
/// before it scrolls.
pub const MENU_W: f32 = 10.0 * S6;
pub const MENU_MAX_H: f32 = 15.0 * ROW;

/// Install Longbridge once per app, then map its semantic theme to Ferrite's
/// tokens. Constructors also call this for standalone test windows. The
/// window mounts the toolkit Root for Settings search input and focus.
pub fn init_components(cx: &mut gpui::App) {
    use gpui::component::{Theme, ThemeMode};
    use gpui::{px, rgb};

    if cx.has_global::<Theme>() {
        return;
    }
    gpui::component::init(cx);
    Theme::change(ThemeMode::Dark, None, cx);
    let theme = Theme::global_mut(cx);
    // Two faces: Inter, Geist Mono for code.
    theme.font_family = FONT_UI.into();
    theme.font_size = px(T_MD);
    theme.mono_font_family = FONT_CODE.into();
    theme.mono_font_size = px(T_MD);
    theme.radius = px(R_CTL);
    theme.radius_lg = px(R_PANE);
    // Floats carry Ferrite's one float shadow; the kit's own stays off.
    theme.shadow = false;
    theme.motion.spring_move = gpui::base::Spring::new(std::time::Duration::from_millis(MOTION_CONTROL_HOVER.ms))
        .with_damping(1.0)
        .with_epsilon(0.1);
    // The kit's ground is the card (the window Root's own ground is
    // `GROUND`, `lib.rs`).
    theme.background = rgb(GROUND).into();
    theme.foreground = rgb(TEXT).into();
    theme.border = LINE.into();
    // Kit menu and completion rows sit on a float: their cursor face is
    // the float's cursor step, their hover its hover step.
    theme.accent = SEL.into();
    theme.accent_foreground = rgb(TEXT).into();
    theme.secondary = SEL.into();
    theme.secondary_hover = SEL.into();
    theme.secondary_active = SEL.into();
    theme.secondary_foreground = rgb(TEXT).into();
    // The primary has no hue: a glass fill a step over a control's.
    theme.primary = PRIMARY.into();
    theme.primary_hover = PRIMARY_HOVER.into();
    theme.primary_active = PRIMARY_HOVER.into();
    theme.primary_foreground = rgb(TEXT).into();
    // `Button::primary` reads its own fields, not `primary`.
    theme.button_primary = PRIMARY.into();
    theme.button_primary_hover = PRIMARY_HOVER.into();
    theme.button_primary_active = PRIMARY_HOVER.into();
    theme.button_primary_foreground = rgb(TEXT).into();
    theme.muted = SEL.into();
    theme.muted_foreground = rgb(TEXT_2).into();
    theme.popover = rgb(FLOAT).into();
    theme.popover_foreground = rgb(TEXT).into();
    theme.ring = rgb(TEXT).into();
    theme.caret = rgb(TEXT).into();
    // The reader's line numbers sit on the plane itself. The gutter is
    // painted opaque over the text, so it takes the plane's own colour.
    let mut highlight = (*theme.highlight_theme).clone();
    highlight.style.editor_gutter_background = Some(rgb(GROUND).into());
    theme.highlight_theme = std::sync::Arc::new(highlight);
    theme.selection = ACCENT_SOFT.into();
    theme.link = rgb(TEXT).into();
    theme.link_hover = rgb(TEXT).into();
    theme.link_active = rgb(TEXT).into();
    // Native checkbox/radio indicators use `input` for their resting edge.
    theme.input = LINE_2.into();
    theme.switch = SEL.into();
    theme.switch_thumb = rgb(TEXT).into();
    theme.overlay = VEIL.into();
    theme.danger = rgb(DANGER).into();
    theme.warning = rgb(WARN).into();
    theme.success = rgb(OK).into();
    theme.info = rgb(TEXT).into();
    theme.list_hover = HOVER.into();
    theme.list_active = SEL.into();
    theme.table_head = rgb(GROUND).into();
    theme.table_head_foreground = rgb(TEXT).into();
    theme.drag_border = PRIMARY_RING.into();
    theme.drop_target = SEL.into();
    theme.sidebar = rgb(GROUND).into();
    theme.sidebar_foreground = rgb(TEXT).into();
    // The selected Settings page is the selection row.
    theme.sidebar_accent = SEL.into();
    theme.sidebar_accent_foreground = rgb(TEXT).into();
    theme.sidebar_border = TRANSPARENT.into();
    // No track: only the thumb is ever ink, and it lightens rather than
    // darkens when the pointer takes hold of it.
    theme.scrollbar = TRANSPARENT.into();
    theme.scrollbar_thumb = rgb(TEXT_3).into();
    theme.scrollbar_thumb_hover = rgb(TEXT_2).into();
    // Kit tabs, should one appear: no bar ground, the active tab `SEL`
    // in `TEXT`, the rest muted.
    theme.tab_bar = TRANSPARENT.into();
    theme.tab_active = SEL.into();
    theme.tab_active_foreground = rgb(TEXT).into();
    theme.tab_foreground = rgb(TEXT_2).into();
    // `Theme::change` resolved the kit's pre-computed tokens from its default
    // palette, and nothing recomputes them: widgets that read `tokens.*`
    // (Button::primary, menu rows, tooltips, checkboxes) would paint the
    // kit's neutrals. Rebuild them from the colours above.
    theme.tokens = gpui::component::ThemeTokens::from(&theme.colors);
    // The kit's toasts have one home, whatever sheet is up: the Cockpit
    // keeps their margins on a Composer (`TOAST_FOOT`).
    theme.notification.placement = gpui::Anchor::BottomRight;
    theme.notification.margins = gpui::base::Edges {
        top: px(HEAD + HEAD + TOAST_TOP),
        right: px(TOAST_BOX_RIGHT),
        bottom: px(TOAST_FOOT),
        left: px(S4),
    };
    theme.notification.width = px(TOAST_W);
    // A toast is a float: it edges itself as one. The kit's `border` is
    // `LINE`, the float's own grey, so a toast over a sheet's card had no
    // edge and read as part of the sheet.
    theme.notification.ring = Some(LINE_2.into());
    // Toasts that stand together, two copies under way, each show whole,
    // `S5` apart: no ghost edges behind a front one.
    theme.notification.max_items = 3;
    cx.set_global(gpui::base::DefaultToastMotion(gpui::base::ToastMotion {
        collapsed_peek: px(0.),
        collapsed_scale_step: 0.,
        collapsed_visible: 3,
        fanned: true,
        expanded_gap: px(S5),
        // The stack settles over the toast tokens (rule 2.10.4).
        duration: std::time::Duration::from_millis(MOTION_TOAST.ms),
        exit_duration: std::time::Duration::from_millis(MOTION_TOAST.ms),
    }));
    // C26: the kit's own scrollbars (every `overflow_y_scrollbar` site) keep
    // Ferrite's timing — on the first scroll frame, a 1.4s hold, a 100ms
    // fade — so they match `scrollbar.rs`.
    let base = gpui::base::Theme::global_mut(cx);
    base.scrollbar = base.scrollbar.clone().with_motion(
        gpui::base::ScrollbarMotion::default()
            .with_enter(std::time::Duration::ZERO)
            .with_idle(std::time::Duration::from_millis(MOTION_SCROLLBAR_LINGER_MS))
            .with_exit(std::time::Duration::from_millis(MOTION_SCROLLBAR_FADE.ms)),
    );
}

// -------------------------------------------------------------- transcript

/// A prose-relative vertical step at answer size `size`: em-proportional to
/// the Standard prose size, whole pixels. `GAP_TURN`, `GAP_BLOCK` and the
/// Markdown gaps go through it; UI-row steps do not.
#[cfg(any(test, feature = "test-support"))] // the previous grammar, now read only by tests
pub fn reading_step(step: f32, size: f32) -> f32 {
    (step * size / T_MD).round()
}

/// A disclosed call echoes its input under `⎿` only when the call line could
/// not show it whole: a command (always, exactly), a titled call, a
/// multi-line input, or one longer than this many characters.
pub const INPUT_ECHO_CHARS: usize = 48;
pub use ferrite_core::progress::DURATION_MIN_MS;
/// Output up to `OUTPUT_INLINE_BYTES` draws inline under its elbow, where a
/// copy sweep across the transcript reaches it; larger output scrolls in a
/// bounded native viewport `OUTPUT_MAX_LINES` high, with `… +N lines` under
/// it saying how much is out of view.
pub const OUTPUT_MAX_LINES: usize = 12;
pub const OUTPUT_INLINE_BYTES: usize = 8 * 1024;

/// How many rows one hunk card draws before it stops and says how many it
/// did not. An edit's patch is a handful of lines; a written file's is
/// however long the file is, and a card that redrew a 900-line file would
/// be the transcript rather than a note in it.
pub const HUNK_MAX_ROWS: usize = 24;

/// 20px — an invisible hit area, not a drawn thing: a disclosure's gutter
/// target (the whole row toggles too) and a prompt action's button.
pub const TOOL_DISCLOSURE_HIT: f32 = GUTTER_W;
/// One cell of the transcript grid at reading size `size`: Geist Mono's
/// advance (`CODE_ADVANCE`), 7.8px at Standard.
pub fn tx_cell(size: f32) -> f32 {
    size * CODE_ADVANCE
}

/// The transcript's 2-cell glyph gutter at reading size `size`: the row's
/// mark in its first cell, the content column after its second.
pub fn tx_gutter(size: f32) -> f32 {
    2.0 * tx_cell(size)
}

/// Half a transcript line, whole pixels: the prompt band's padding above
/// and below its text.
pub fn tx_half(line: f32) -> f32 {
    (line / 2.0).floor()
}

/// **The transcript's turn rhythm** at a line of `line` (`LH_TX` at
/// Standard), scaling with the reading size: 40 from a prompt's bubble to
/// whatever answers it, 22 between a turn's prose and its calls (either
/// way), 56 from a turn's last block to the next prompt.
pub fn tx_turn_gap(line: f32) -> f32 {
    (line * 56. / LH_TX).round()
}
/// The space between an answer's paragraphs (and its other blocks): T3's
/// 0.65rem (10.4) on the Standard line, whole, so an answer reads as one
/// piece rather than as terminal output with a blank line between blocks.
pub fn tx_paragraph_gap(line: f32) -> f32 {
    (line * 10. / LH_TX).round()
}

/// The pressable pill's height: its line, padding and hairline border, set
/// outright because a kit button keeps its own height otherwise.
pub const PARENT_PILL_H: f32 = LH_SM + 2.0 * (S2 + HAIRLINE_W);
pub const PARENT_DETAIL_W: f32 = 20.0 * S6;

pub const AGENT_AVATAR: f32 = S7;
pub const AGENT_RING: f32 = 2.0 * HAIRLINE_W;
pub const AGENT_DOT: f32 = S4;
pub const AGENT_AVATARS: usize = 3;
pub const AGENT_AVATAR_OVERLAP: f32 = S3;
pub const AGENT_CARD_SETTLED_OPACITY: f32 = 0.55;

/// A Standard-size step at reading size `reading`, whole pixels.
pub fn tx_scaled(step: f32, reading: f32) -> f32 {
    (step * reading / T_MD).round()
}

/// The reading column's width in a transcript `width` wide: the width less
/// the insets, at most `TX_W`.
pub fn tx_column(width: f32, solo: bool) -> f32 {
    (width - 2. * tx_inset_at(width, solo)).min(TX_W)
}

/// A Solo transcript's side padding (T3's chat canvas): `TX_INSET_WIDE`
/// from `TX_INSET_BREAK` wide up, `S5` under it.
pub const TX_INSET_WIDE: f32 = 3.0 * S6;
pub const TX_INSET_BREAK: f32 = 40.0 * S6;

/// The transcript column's inset in a transcript `width` wide: a Solo
/// Pane's by its width, a Group Pane's `S6`.
pub fn tx_inset_at(width: f32, solo: bool) -> f32 {
    match solo {
        true if width >= TX_INSET_BREAK => TX_INSET_WIDE,
        true => S5,
        false => S6,
    }
}


/// T3's top fade (`topbar-scroll-fade`) over `EDGE_FADE`, as the ground's
/// alpha from the edge: its mask's stops inverted.
pub const TX_TOP_FADE_STOPS: [(f32, f32); 7] = [
    (0.0, 1.0),
    (0.10, 0.90),
    (0.24, 0.70),
    (0.42, 0.42),
    (0.62, 0.18),
    (0.82, 0.04),
    (1.0, 0.0),
];

/// **The prompt bubble** (T3's `UserMessageRow`): right-aligned,
/// shrinking to its words, never wider than `PROMPT_BUBBLE_MAX_W` of the
/// column; `HOVER` at `R_CARD`,
/// `S5` either side and `S4` above and
/// below; `S3` between it and its thumbnails, and
/// `S2` over its actions. Two prompts in a row join on
/// `R_CTL` corners (the upper's bottom right, the
/// lower's top right).
pub const PROMPT_BUBBLE_MAX_W: f32 = 0.78;
/// **A long prompt** (over `PROMPT_CLAMP_CHARS` visible characters or
/// `PROMPT_CLAMP_LINES` lines) clamps to `PROMPT_CLAMP_H` under a
/// `PROMPT_CLAMP_FADE` fade at its foot, with `Show full message` /
/// `Show less` `S3` under it (T3's `max-h-44`).
pub const PROMPT_CLAMP_CHARS: usize = 600;
pub const PROMPT_CLAMP_LINES: usize = 8;
pub const PROMPT_CLAMP_H: f32 = 11.0 * S6;
pub const PROMPT_CLAMP_FADE: f32 = CTL;

/// **A sent image's thumbnail** (Claude's, over its bubble): the picture
/// at its own proportions, no larger than `THUMB_MAX_W` × `THUMB_MAX_H`
/// (nor its own size), at `R_CARD` in a 1px `LINE` ring,
/// `S4` above the bubble. claude/plus-menu.png: a 16:10
/// screenshot at 480 × 269, 10 above its bubble, right edges level.
pub const THUMB_MAX_W: f32 = 30.0 * S6;
pub const THUMB_MAX_H: f32 = 20.0 * S6;

/// The gap between a diff line's number and its sign: the mockups'
/// `padding-right: 1.5ch`, inside the number's `DIFF_NUMBER_CELLS`.
pub const DIFF_NUMBER_PAD_CELLS: f32 = 1.5;
/// A diff's line-number column, in cells (its 1-cell pad included), and its
/// sign column.
pub const DIFF_NUMBER_CELLS: f32 = 5.0;
pub const DIFF_SIGN_CELLS: f32 = 2.0;
/// An answer's image frame in cells, its 1px `LINE` border
/// included (the prototype's `.img{width:48ch}`, 374.4px at Standard); the
/// picture fills it.
pub const IMAGE_CELLS: f32 = 48.0;

/// A running test's bar (the prototype's `.bar`): `TEST_BAR_CELLS` wide,
/// `TEST_BAR_H` tall on a `LINE` track, `OK` fill at sub-pixel
/// precision easing over `TEST_BAR_EASE_MS`, a cell's margin each side,
/// `HAIRLINE_W` corners.
pub const TEST_BAR_CELLS: f32 = 20.0;
pub const TEST_BAR_H: f32 = S3;
pub const TEST_BAR_EASE_MS: u64 = 300;
pub const TURN_FOLD_TEXT_B: f32 = S4;
pub const WORK_GUTTER: f32 = CTL_SM;
pub const WORK_ICON_ALPHA: f32 = 0.7;
pub const WORK_UPDATE_ALPHA: f32 = 0.8;
pub const TOOL_ERROR_ALPHA: f32 = 0.4;
/// **A work row's detail** (T3's `WorkLogDetails`): a thought's body and an
/// error's message stand `WORK_DETAIL_INDENT` in, past the icon gutter, a
/// thought's at most `THOUGHT_BODY_MAX_H` tall and scrolling in itself.
pub const WORK_DETAIL_INDENT: f32 = S7 + S4;
pub const THOUGHT_BODY_MAX_H: f32 = 24.0 * S6;
/// **An open group's list** (T3's `ExpandedWorkGroupEntries`): its rows
/// plainly, no card, no rules, at most `WORK_LIST_MAX_H` (or half the view,
/// whichever is less) plus what its opened rows add, scrolling in itself;
/// `WORK_LIST_FADE` fades at whichever edge has rows past it, and
/// `S2` under it.
pub const WORK_LIST_MAX_H: f32 = 18.0 * S6;
pub const WORK_LIST_FADE: f32 = S7;
/// **Message actions**: a prompt's (its send time, `Edit from here` and
/// `Copy`, `S2` under its bubble's right edge) and a turn's
/// answer's meta (`Copy`, `Fork` and the time it finished,
/// `S3` under its left edge), laid out at rest so the
/// pointer never moves the transcript. Times read T3's way (`8:26 pm`,
/// `yesterday at 8:26 pm`: `clock::day_aware_label`). They show
/// under the pointer anywhere on the message, and always under the
/// thread's latest answer (Codex: the last answer is where you act). Each is
/// a `MESSAGE_ACTION` square at `R_CTL`, its `ICON_SM` icon
/// in `TEXT_2`, the raised hover blend; a copy turns to a check for
/// `COPIED_HOLD_MS`. The time is meta type in `TEXT_2`.
pub const MESSAGE_ACTION: f32 = S7;
pub const COPIED_HOLD_MS: u64 = 1_500;
/// **The edge fades**: what scrolls under the top of the transcript fades
/// out over this height into the card, so no row ends on a hard cut; while rows run on under the foot (into the
/// Composer, Codex's fade), the foot fades the same way. The nav tree fades at whichever edge still
/// has rows past it, into the frame. A fade is solid over its first half,
/// so a row cut right at the edge is hidden, held near-solid
/// (`EDGE_FADE_KNEE`) over the next quarter, then eases out
/// (`components::edge_fade`).
pub const EDGE_FADE: f32 = S7;
pub const EDGE_FADE_KNEE: f32 = 0.85;
/// **A turn's cards** (Claude's preview cards): under a finished turn's
/// answer, one card for each page it wrote or named, `S4`
/// apart, each at most `OUTPUT_CARD_W` wide and `OUTPUT_CARD_H` tall at
/// `R_CARD` on `SEL` in a 1px `LINE` ring,
/// `S4` in. It leads with its thumbnail (`OUTPUT_THUMB_W` by
/// the card's inner height, the globe in `TEXT_2` on `GROUND`); then the
/// name in `TEXT` at `W_LABEL` over what it is in `TEXT_2` meta
/// type, and at the right `Open` and `⋯`. Its menu is a context menu's.
pub const OUTPUT_CARD_W: f32 = 25.0 * S6;
pub const OUTPUT_CARD_H: f32 = 7.0 * S4;
pub const OUTPUT_THUMB_W: f32 = 4.0 * S6;
pub const CHANGES_INDENT_STEP: f32 = 14.0;
/// **The lightbox** (Claude's): an image over the whole window on
/// `VEIL_LIGHTBOX`, darkening in over `FADE_QUICK`. A bar
/// `LIGHTBOX_BAR_H` tall along its top holds the file's name at the left
/// and its doors at the right — zoom, save, open in its app, × —
/// `CTL` squares in `TEXT`. With more than one image, ← →
/// stand `LIGHTBOX_ARROW` round in `LIGHTBOX_SIDE` gutters, and `1 of N`
/// in `TEXT_2` meta type in a `LIGHTBOX_FOOT_H` foot. The stage is
/// what the bar, the gutters and the foot leave; a press on the dim
/// around it closes the lightbox.
pub const LIGHTBOX_BAR_H: f32 = S7 * 2.;
pub const LIGHTBOX_SIDE: f32 = S7 * 2. + S6;
pub const LIGHTBOX_FOOT_H: f32 = S7 + S6;
pub const LIGHTBOX_ARROW: f32 = S7 + S5;
/// **The line-end fade** (Claude's sidebar titles): a line too long for its
/// box fades into the ground over its last `LINE_FADE`, where it would
/// otherwise end in "…" (the nav's `fade::title_line`).
pub const LINE_FADE: f32 = S7;
pub const SELECTION_CITE_EDGE: f32 = S4;
pub const SELECTION_CITE_NEAR: f32 = S4;
pub const SELECTION_CITE_BELOW: f32 = S2;
pub const SELECTION_CITE_MULTI_CLICK_MS: u64 = 500;
/// How long the cursor stays lit, then dark, while it blinks.
pub const TERMINAL_BLINK_MS: u64 = 530;
/// The terminal's 16 ANSI colours, normal then bright, on the base hues.
pub const TERMINAL_ANSI: [u32; 16] = [
    ANSI_BLACK, DANGER, OK, WARN, ANSI_BLUE, MERGED, ANSI_CYAN, TEXT_2, // normal
    TEXT_3, DANGER, OK, WARN, ANSI_BLUE, MERGED, ANSI_CYAN, TEXT, // bright
];
/// The rows a shell is first told it has, before its pane measures them.
pub const TERMINAL_FIRST_ROWS: f32 = 40.0;
/// How many lines of scrollback a new terminal keeps.
pub const TERMINAL_SCROLLBACK: usize = 10_000;
/// How far over its selection the `Attach as context` pill hangs.
pub const TERMINAL_PILL_LIFT: f32 = S7 + S4;
/// The least the editor beside the tree keeps; a Panel narrower than the
/// tree and this has the tree as a page over the editor.
pub const FILES_EDITOR_MIN_W: f32 = 16.0 * S6;
/// The Panel's least width while Files or Changes shows (`files-code.png`:
/// the column 1000 of 1666, the thread 666): `FILES_SHARE` of the room
/// right of the nav, never under `FILES_MIN_W`. Wide or maximized, the
/// thread keeps at least `DOCK_THREAD_MIN_W`.
pub const FILES_SHARE: f32 = 0.6;
pub const FILES_MIN_W: f32 = 26.0 * S6;
pub const DOCK_THREAD_MIN_W: f32 = 30.0 * S6;
// ------------------------------------------------- markdown and scrollbars

/// A quote's rule. Its text inset is the hang less the rule
/// (`PROSE_HANG − QUOTE_RULE_W`, 26 at Standard), so quoted text starts
/// where list text does.
pub const QUOTE_RULE_W: f32 = S1;
/// A Quote row (a selection's Reply, over the draft and the sent
/// prompt) shows at most this many of its passage's lines.
pub const QUOTE_ROW_LINES: usize = 2;
/// A fence's code sits this many cells (at the fence's size) in from the
/// block's sides. Its header — the language at the left, html `Preview` and
/// `Copy`/`Copied` at the right — keeps the same inset on both sides and
/// stands in the block's top (`CODE_HEADER_H` high, `S3` down). The
/// header is an overlay over the whole block, always laid out; the language
/// shows at rest, the actions only under the pointer (the 100ms hover
/// blend), while their keys have focus, or while the caret or a selection is
/// inside the block — those two instantly.
pub const CODE_PAD_CELLS: f32 = 2.0;
/// A fence's header row: one `LH_LG` line of its own over the code, with
/// `S2` between it and the first line. The block's top padding makes
/// room for it.
pub const CODE_HEADER_H: f32 = LH_LG + S2;
/// Code actions keep a stable target when Copy becomes Copied.
pub const CODE_ACTION_MIN_W: f32 = 7.0 * S4;
/// A reading dialog (the html preview, What's New): the reading column's
/// width, and a height cap before its body scrolls.
pub const READING_DIALOG_MAX_H: f32 = 32.0 * S6;
pub const INLINE_FILE_MIN_W: f32 = CH;
pub const INLINE_FILE_MAX_W: f32 = 18.0 * S6;
/// **Scrollbars** are a thin overlay with no track, never in layout: a
/// hit strip at the scroller's right edge; while scrolling a `TEXT_3`
/// thumb, wider and `TEXT_2` under the pointer (or dragged); idle, nothing.
/// The thumb keeps `S1` from the edge and never gets shorter than `BAR_LG`.
pub const SCROLLBAR_THUMB_W: f32 = S2;
pub const SCROLLBAR_THUMB_W_HOVER: f32 = S3;
pub const SCROLLBAR_GUTTER: f32 = 2.0 * S1 + SCROLLBAR_THUMB_W_HOVER;
// ---------------------------------------------------- pane frame and board
//
// **One plane** (SPEC §4). The window is the nav and the
// board column under the head row (`HEAD`), all the plane's grey,
// parted by the Cockpit's seams (`plane_seams`). The board column starts at the
// nav's seam; its left edge moves with the nav's width when cmd-B folds
// it, at once. A Pane fills it flush, square and unringed. Cells on a
// board are `BOARD_SEAM` apart; a seam is the gutter's centre line and its
// 9px grab band (`SEAM_GRAB` in the cockpit) that resizes its two sides,
// clamped to 22–78% of the board. A default grid's aligned seams are one
// line that drags as one, and under the pointer and while held the whole
// line draws `SEAM_LINE_W` of `TEXT_3` in the gutter, fading in over
// `MOTION_BUTTON_HOVER`.
//
// **The Pane.** `GROUND`, its content starting at its own edges: no
// ring, no radius.
//
// **Solo has no head**: the nav's selected row names the Thread and the
// body starts at the plane's top edge.
//
// **The window chrome** (ADR 0014, SPEC §4). The head row is the nav's top
// chrome, the traffic lights' row and the window's drag strip, and the slot
// the view head and the panel's tabs fill; the cards start below it. There
// is no bottom bar: the view switcher sits in the nav's foot.
//
// **Text rasterisation** (F-17). The prototype's glyphs are greyscale with
// no stem darkening (`-webkit-font-smoothing: antialiased`); gpui-pre-macos
// thickens light ink on dark ground whenever `AppleFontSmoothing` is not an
// explicit 0 for the app, read once per process. `platform_text::
// disable_font_smoothing` sets it to 0 in the app's own domain before the
// first glyph (from `main`, and from a scene before its first render), so
// `done`, titles and the state words carry the prototype's weight.

/// The Windows caption buttons (`titlebar.rs`), which exist only where the
/// app draws its own titlebar. 46px is the width Windows gives each of its
/// own — the snap-layout flyout aligns to it, so a narrower button would
/// hang the flyout off-centre — and they run the band's full height,
/// flush to the window's top-right corner.
pub const CAPTION_W: f32 = 46.0;
/// What the caption buttons take from the Panel's head beyond the Panel's
/// own right padding, where the app draws its own titlebar. The Panel at
/// every floor, and the window at its least, is that much wider, so the
/// Panel's tabs and the Thread beside it get the room they have on macOS.
pub const CAPTION_ALLOWANCE: f32 = if crate::frame::CUSTOM {
    3.0 * CAPTION_W - S6
} else {
    0.0
};
/// 10px — the caption mark inside that button. Window chrome is smaller
/// than UI: `ICON` at 16px would read as an app control.
pub const CAPTION_GLYPH: f32 = 10.0;
/// 4px — the top edge a drag region leaves untagged, so the window can
/// still be resized from its top border. `SM_CYFRAME` is 4 logical pixels,
/// and gpui only reaches its own `HTTOP` fallback where no control area
/// answered first: a drag region flush to y = 0 would eat the resize edge
/// along the whole strip. A maximized window has no such edge and insets
/// nothing.
pub const CAPTION_RESIZE_EDGE: f32 = 4.0;
/// The smallest window the chrome still lays out in.
pub const WINDOW_MIN_W: f32 = 640.0 + CAPTION_ALLOWANCE;
pub const WINDOW_MIN_H: f32 = 26.0 * S6;

/// 8px — the gutter between two cards on a board, the tree's gap
/// (`layout::Tree::rects`): the core's `GRID_GAP`. Its centre line is the
/// seam.
pub const BOARD_SEAM: f32 = GRID_GAP;
/// 2px — the line a seam draws in its gutter under the pointer and while
/// held (`TEXT_3`); at rest the gutter alone separates the cards.
pub const SEAM_LINE_W: f32 = S1;

/// A dragged slot's ghost head's inline inset: one cell.
pub const HEAD_PAD_X: f32 = CH;

/// The `Background work` dialog (T3's `BackgroundWorkDetails`): a sheet
/// 512 wide, one section per task 20px apart.
pub const BACKGROUND_DIALOG_W: f32 = 32.0 * S6;
pub const BACKGROUND_DIALOG_MAX_H: f32 = 35.0 * S6;
/// What follows the title (`label: activity`) reads at 60% of the muted ink.
pub const BACKGROUND_LINE_DETAIL_OPACITY: f32 = 0.6;
/// The checks card (`open_checks`, a palette command): wide enough for a
/// matrix job's own name — `test (windows-latest, stable)` — beside its
/// state word, which is the whole reason the card exists.
pub const CHECKS_CARD_W: f32 = 20.0 * S6;
/// The card's widest: it grows to its tally and run names up to here.
pub const CHECKS_CARD_MAX_W: f32 = 26.0 * S6;
/// The card's heading row and one run's row: a menu row's height, so the
/// card lists at the same pitch as every other floating list.
pub const CHECKS_HEAD_H: f32 = ROW;
pub const CHECKS_ROW_H: f32 = ROW;

/// A file's numbered lines in the Panel's preview (`cockpit/panel/
/// preview.rs`): line numbers in a 6-cell column, right-aligned, two cells
/// before the code.
pub const READER_NUMBER_W: f32 = 6.0 * CH;
pub const READER_NUMBER_GAP: f32 = 2.0 * CH;
/// The share of a Pane's slot a Review opening beside it takes, and how
/// far a drag can take the seam between them (the board's 22–78%).
pub const READER_SHARE: f32 = 0.5;

/// The Pane a live drag picked up, dimmed in its slot until the release.
pub const DRAG_SOURCE_OPACITY: f32 = 0.5;
/// The miniature that rides the pointer while a slot is dragged: see-through
/// enough that the board under it still reads.
pub const DRAG_GHOST_OPACITY: f32 = 0.86;

/// **The home**: what an empty board shows — the steel mark `HOME_MARK_H`
/// tall, then `S6` lower the greeting (`components::greeting`)
/// in `T_2XL` on its own line height, centred.
pub const HOME_MARK_H: f32 = 2.0 * LH_LG;
pub const LH_HOME_TITLE: f32 = T_2XL * 1.2;
/// The empty board: one column, the reading column's `TX_W`
/// wide as the Composer is (narrower in a narrow board, `EMPTY_PAD` clear
/// of its edges), centred and lifted `EMPTY_LIFT` over the middle (the
/// optical centre is above the measured one). Under the
/// greeting, `S3` down, the CLIs found in `T_SM`; then,
/// `EMPTY_SECTION_GAP` apart, the start actions and the recent Threads.
pub const EMPTY_PAD: f32 = S7;
pub const EMPTY_LIFT: f32 = 4.0 * S6;
pub const EMPTY_SECTION_GAP: f32 = S7 + S4;
/// A home row (an action or a recent Thread): `EMPTY_ROW_H`, radius
/// `R_CTL`, `S5` in; an `EMPTY_ICON_W` column for its
/// icon or state mark, `S5` before the label; the key or the
/// project and age at the right in `T_SM` `TEXT_2`. The selected
/// action is `SEL`, the rest the row hover.
pub const EMPTY_ROW_H: f32 = LH_LG + S5;
pub const EMPTY_ICON_W: f32 = ICON_LG;
/// How many recent Threads the empty board lists (R13).
pub const EMPTY_RECENT_MAX: usize = 4;

/// **The start hero**, an empty Thread's or a draft's, Codex's home
/// (codex/home.png): the mark `HERO_MARK` square in `TEXT_3` (its
/// #5d5d5d, x1148–1195, y399–446), `HERO_MARK_GAP` over `What should we
/// build in <project>?` at `T_2XL`, centred over the body.
pub const HERO_MARK: f32 = 3.0 * S6;
pub const HERO_MARK_GAP: f32 = S7 + S4;
/// Under this window height the hero's lead words give way and the project
/// word stands alone (T3's `max-height: 28rem`).
pub const HERO_SHORT_WINDOW: f32 = 28.0 * S6;
/// The Project switcher's word and rule as alphas of `TEXT_2` (T3's
/// muted at 60% over a rule at 35%; 80% and 60% under the pointer).
pub const HERO_SWITCHER_INK: u32 = 0x99;
pub const HERO_SWITCHER_INK_HOVER: u32 = 0xcc;
pub const HERO_SWITCHER_RULE: u32 = 0x59;
pub const HERO_SWITCHER_RULE_HOVER: u32 = 0x99;
// --------------------------------------------- composer, pickers and usage

/// **The Composer is a box in the card** (SPEC §5.5). In Solo it stands
/// under the reading column: at most `TX_W` wide, centred as
/// the transcript is, and never nearer the card's sides and foot than
/// `S5` (the shelf keeps the same column):
/// `FLOAT` at `R_CARD`, a 1px `LINE_2` laid outside it (it takes
/// no layout).
///
/// - **The working line** is not the stack's: it is the transcript's last
///   row while a turn runs (`pane::working_tail`), spaced as the work is.
/// - **The shelf** stands `S2` above the box its files are for:
///   pending files at left, background tasks at right, chips
///   `SHELF_CHIP_H` high at `R_CTL` on `SEL`, `T_SM`.
/// - **The queue strip** (Claude's, when anything is queued): its own card
///   at `R_CARD` on `SEL`, as wide as the box and
///   `S4` over it, a `HEAD` row per message in the
///   order they go. `N messages queued` at `W_LABEL` leads the first;
///   each message in `TEXT_2` on one cut line, then its own
///   `QUEUED_ACTION` icon buttons: send now, edit, remove. ↑ and ⌫ act
///   on the latest.
/// - **The input** is SF Pro `T_LG` on `COMPOSER_ROW_H`, padded
///   `S5` / `S5` / `S4`,
///   growing to `composer::MAX_ROWS` rows. No `❯`: the box says "type
///   here". The placeholder (`TEXT_3`) overlays its first row.
/// - **The caret is a bar** `CARET_W` wide and a row high at the cursor's
///   shaped x, in `TEXT`, blinking softly (`MOTION_CARET_BLINK_MS`,
///   `components::caret_blink`) in Solo and the focused board Pane whoever
///   holds the keyboard; an unfocused board Pane draws none (SPEC §5.9).
///   Typing restarts the blink solid.
/// - **The toolbar** (`BAR_LG`, `S4`): the `+` attach button (`CTL`), a
///   draft's Project and Workspace chips, the permission mode chip, a
///   spacer, the model chip, the effort chip, and the send circle
///   (`BAR`, `ACCENT`, `COMPOSER_SEND_GAP` after the chips).
///   A chip is `T_MD`, `SEL` under the pointer; its menu
///   rests above it.
///
/// A Group Pane's Composer is the compact box (`COMPACT_COMPOSER_*`, SPEC
/// §5.9).
///
/// Any pad or line change here must update `pane::composer_fixed_height` in
/// the same commit.
pub const COMPOSER_ROW_H: f32 = LH_LG;
/// The context meter's state steps (`pane::ctx_meter_ink`):
/// `WARN` from `CTX_METER_WARN`, `DANGER` from `CTX_METER_FULL`.
pub const CTX_METER_WARN: f32 = 0.60;
pub const CTX_METER_FULL: f32 = 0.85;
/// Multiline drafts, controls and queued prompts share a bounded part of
/// the Pane, keeping most of its height available to the conversation.
pub const COMPOSER_MAX_PANE_FRACTION: f32 = 0.45;
/// The caret's bar: 2px wide (off the space scale: a caret is a hairline
/// you can find), the row high.
pub const CARET_W: f32 = S1;
pub const TOKEN_ICON: f32 = T_LG;
/// Between a sent token's icon and its name (T3's `gap-[0.2em]`).
pub const TOKEN_ICON_GAP_EM: f32 = 0.2;
/// The skill's card above it: the description wraps at this width.
pub const SKILL_TIP_W: f32 = 16.0 * S6;
pub const USAGE_CARD_BAR_H: f32 = S2;
/// Where a usage reading turns from neutral to `WARN` (80%) — a fraction
/// of the window, not a count — on the status line's
/// account windows and the card alike.
pub const USAGE_TIGHT: f32 = 0.80;
/// The session-controls card: permission modes, MCP servers and background
/// tasks as sections of menu rows, wide enough for a server's name beside
/// its state and two quiet actions (`needs sign-in`, `Sign in`,
/// `Reconnect`).
pub const SESSION_CARD_W: f32 = 26.0 * S6;
pub const USAGE_LEGEND_TEXT_X: f32 = S7;
pub const USAGE_SHARE_W: f32 = 44.0;
/// What fills the context window, one ink per category in the stacked bar
/// and its legend: Claude's saturated category hues (sampled on
/// claude/side-panel.png) — blue messages, orange-red system tools, teal
/// MCP tools, amber system prompt — and its light grey for every other
/// category (skills, memory files, any it names anew), a dark grey for the
/// autocompact buffer and the deferred tools, the track's for free space.
pub const CTX_MESSAGES: u32 = STEEL;
pub const CTX_TOOLS: u32 = OXIDE;
pub const CTX_MCP: u32 = OK;
pub const CTX_PROMPT: u32 = WARN;
pub const CTX_OTHER: u32 = TEXT_2;
pub const CTX_BUFFER: u32 = TEXT_3;
pub const CTX_FREE: u32 = SUNKEN;
pub const CTX_DEFERRED: u32 = CTX_BUFFER;
/// 28px — the air a fitted image keeps from its preview card's edges (the
/// image viewer): a Solo transcript's text inset. Zoomed past the card,
/// the picture pans right to them.
pub const IMAGE_INSET: f32 = S6;
/// The scales ⌘= and ⌘- step an image through (1 is actual size: an image
/// pixel to a point). Below the fit there is no stop: ⌘- lands on the fit.
pub const IMAGE_ZOOM_STOPS: [f32; 11] = [
    0.25,
    1.0 / 3.0,
    0.5,
    2.0 / 3.0,
    1.0,
    1.5,
    2.0,
    3.0,
    4.0,
    6.0,
    8.0,
];
/// 8× — the closest an image zooms, by key or by pinch.
pub const IMAGE_ZOOM_MAX: f32 = IMAGE_ZOOM_STOPS[IMAGE_ZOOM_STOPS.len() - 1];
/// 3px — how far a press on an image travels before it is a pan rather
/// than a click.
pub const IMAGE_DRAG_SLOP: f32 = 3.0;
/// A pending file (a shelf chip; in Solo inside the box, over the input):
/// the image mark (or a 12px thumbnail) and the name in `TEXT`, cut at
/// 32 cells, then the `close` icon (`ICON_SM`) in `TEXT_2` on
/// an `ATTACH_REMOVE`-wide, chip-high slot, a ghost fill under the pointer.
pub const ATTACH_CHIP_H: f32 = SHELF_CHIP_H;
pub const ATTACH_CHIP_MAX_W: f32 = 32.0 * CH;
pub const ATTACH_REMOVE: f32 = S6;
/// The pending tray never grows past this: a narrow Pane wraps its chips
/// into more rows, and the rows scroll here so the field and Send stay on
/// screen. A shut tray is one `ATTACH_CHIP_H` row, its count.
pub const ATTACH_TRAY_MAX_H: f32 = 7.0 * S7;
/// A shelf chip: 24 high.
pub const SHELF_CHIP_H: f32 = S7;
pub const QUEUE_ROWS_SHOWN: usize = 3;
pub const QUEUED_ACTION: f32 = S7;
/// The hero box's line (a draft's, an empty Thread's: Codex's home
/// composer, codex/home.png y932–986): at least 54 high over its toolbar
/// row, so the box stands two rows tall, 96 in all (Codex's 98).
pub const COMPOSER_HERO_INPUT_H: f32 = 7.0 * S4;
/// The widest a lead chip (the permission mode, a draft's Project and
/// Workspace) stands in the Solo toolbar. Lead chips never give way to the
/// model chip, whose label cuts instead, so the permission in force stays
/// readable; a longer label (a provider's native mode) cuts here
/// (`pane::composer_toolbar`).
pub const TOOLBAR_LEAD_MAX_W: f32 = 11.0 * S6;
pub const MOTION_SEND_HOVER_SCALE: f32 = 1.05;
/// T3's send arrow strokes 1.8 at 14.
pub const SEND_ARROW_STROKE: f32 = 1.8;
pub const COMPOSER_TEXT_PAD_Y: f32 = (CTL - COMPOSER_ROW_H) / 2.0;
/// The plan-usage popover a click on the ring opens (Claude's, measured on
/// claude/usage-popover.png): `USAGE_POP_W` wide, its lines
/// `S5` in from top and foot and `S6` from the
/// sides, its head and each window `S5` apart, each window's
/// bar `USAGE_POP_BAR_H` on `SEL`, `S1` under its
/// line. Its foot rests `S4` above the ring's box, its right
/// edge on the box's.
pub const USAGE_POP_W: f32 = 22.0 * S6;
pub const USAGE_POP_BAR_H: f32 = S2;
pub const CONTEXT_RING: f32 = ICON;
pub const CONTEXT_RING_STROKE: f32 = 2.0;
// ----------------------------------------- menus, sheets and notifications

pub const FLOAT_FOOT_H: f32 = ROW + 1.0;
/// The `/` and `@` menus, hung over the Composer: a name column and its
/// description, so wider than Claude's names-only 238
/// (claude/slash-picker.png) but not the palette's 640, which left a
/// third of every row empty. A longer description cuts and keeps its
/// tooltip.
pub const SLASH_MENU_W: f32 = 30.0 * S6;
/// The Workspace menu once it offers a previous worktree, kept
/// `S6` inside each window edge (T3's
/// `min(21rem, 100vw - 2rem)`).
pub const WORKSPACE_MENU_W: f32 = 21.0 * S6;
/// The `/`, `@` and `$` drawer's cap (T3's `max-h-72`); its rows scroll.
pub const SLASH_MENU_MAX_H: f32 = 18.0 * S6;
/// The Composer's menus at Claude's widths: an effort ladder, the
/// permission menu (its segmented modes over the hovered mode's line), and
/// the `+` menu. A submenu opens `S1` beside its menu.
pub const EFFORT_MENU_W: f32 = 20.0 * S6;
pub const MODE_MENU_W: f32 = 20.0 * S6;
pub const ATTACH_MENU_W: f32 = 14.0 * S6;
/// The model picker (T3's docked `ProviderModelPicker`): one popover over
/// the Composer with no padding of its own, its columns a provider rail
/// (`w-11`, `p-1 gap-1`), the searchable list (rail and list together
/// `max-w-90`) and the Reasoning column (`w-48`), then a footer. The
/// columns stand `MODEL_PICKER_H` tall whatever they show (`h-86.5`), so a
/// tab, a search or a model with more rungs never resizes it.
pub const MODEL_PICKER_H: f32 = 22.0 * S6;
pub const MODEL_PICKER_LIST_W: f32 = 22.0 * S6;
pub const MODEL_PICKER_RAIL_W: f32 = 11.0 * S2;
/// A rail button's provider mark (`size-5` in its `size-6` box).
pub const MODEL_PICKER_RAIL_ICON: f32 = ICON_LG + S2;
/// The rail's selected pill: `right-1 h-5 w-0.75 rounded-full`, sliding
/// between buttons (`RAIL_SLIDE`).
pub const MODEL_PICKER_PILL_W: f32 = S2;
pub const REASONING_W: f32 = 12.0 * S6;
/// A form field or a sheet's text button: one row in a cell of padding,
/// inside a 1px edge at `R_CTL` (a field's the `LINE_2` hairline,
/// `TEXT` while it holds the caret).
pub const FORM_CONTROL_H: f32 = LH_LG + 2.0 * S2 + 2.0;
pub const FORM_FIELD_PAD_X: f32 = CH;
pub const FORM_BUTTON_PAD_X: f32 = CH;
pub const TOOLTIP_MAX_W: f32 = 20.0 * S6;
/// **A toast** hangs top right of the transcript's column, `TOAST_TOP`
/// under what it clears, never over the Composer the operator types in nor
/// the right panel: `TOAST_W` wide (less where the board is narrower), its
/// right edge `TOAST_BOX_RIGHT` in from the board's (the panel's left while
/// it shows), under a Pane's head or tab strip (`HEAD`), so it
/// covers no head's controls (the kit's toast stack stands low on the
/// right, `TOAST_FOOT`).
/// One row of head (`◆ needs you · <title>`), one body line, then
/// the quick answers: `CTL_XS` buttons (`Allow 1`, `Deny 3`, `Open ⏎`),
/// `S4` over the float's edge.
pub const TOAST_BOX_RIGHT: f32 = S6;
pub const TOAST_TOP: f32 = S4;
/// The kit's toasts (a copy's, a setup sync's) stand over the Composer of
/// the board's lower right Pane, the newest lowest: their right edge on
/// the Composer box's, their foot `TOAST_TOP` over its band, or over what
/// the operator answers at the transcript's foot (a Decision's card, a
/// failed turn's Retry) when they would cover it
/// (`cockpit::toasts::toast_home`).
/// They never move for a sheet. With no Composer there, they stand
/// `TOAST_FOOT` over the window's foot, `TOAST_BOX_RIGHT` in from the
/// board's right edge, clear of where a draft's Composer and band would
/// be.
pub const TOAST_FOOT: f32 =
    BAR_LG + COMPOSER_HERO_INPUT_H + BAR_LG + BAR_LG + TOAST_TOP;
/// A kit toast at its tallest: its title, a bar or two lines, and the
/// caption row its buttons end.
pub const TOAST_KIT_H: f32 = 7.0 * S6;
pub const PALETTE_TOP: f32 = 7.0 * S4;
/// 24 — Claude's query, tabs, row marks and footer all start here.
pub const PALETTE_PAD_X: f32 = S7;
/// 14 — a row's inset: with `S4` its mark lands
/// `PALETTE_PAD_X` in, under the input's icon.
pub const PALETTE_ROW_PAD_X: f32 = PALETTE_PAD_X - S4;
/// The note a list with nothing to show stands in (`No matches`), centred
/// in two rows' height, so an empty result does not collapse the dialog.
pub const PALETTE_EMPTY_H: f32 = 2.0 * ROW;
/// The key column: wide enough for a four-glyph chord (`⌃⌥⌘K`) at 12px.
pub const PALETTE_KEYS_W: f32 = S7 + S6;
pub const PALETTE_MAX_H: f32 = 12.0 * ROW;
/// **Floats are opaque** (FL-15). gpui blurs no element, and a float as a
/// blurred window of its own is a titled window that takes the keyboard
/// and anchors to nothing (gpui-pre-macos 0.3.3), so floats render
/// in-window (`float::hang`) on their own opaque steps over `FLOAT`.
/// Its ground is `FLOAT`, its edge `LINE_2`, its cursor row `SEL` and a
/// row under the pointer `HOVER` (FL-14). A quick
/// answer's pill on a float (a toast's buttons) is `HOVER`,
/// stepping up to `SEL` under the pointer.
/// A sheet (Settings, the Project editor, the image preview) is a float at
/// sheet size: its head two rows (the title and the one close control over
/// a `LINE`), its body `S6` in, a footer under a `LINE`.
pub const MODAL_HEAD_H: f32 = 2.0 * LH_LG;
pub const MODAL_GAP: f32 = S4;
/// Editors leave an even breathing edge while making room for a scrolling
/// form at short desktop heights.
pub const MODAL_VIEWPORT_FRACTION: f32 = 0.92;
/// A kit-hosted choice menu (`menu::ChoiceMenu`: model, effort, mode,
/// subagent overflow): wide enough for a model name beside its check.
pub const CHOICE_MENU_MIN_W: f32 = 15.0 * S6;
pub const CHOICE_MENU_MAX_W: f32 = 20.0 * S6;
/// About 48 characters — how much of a long directory a menu row keeps,
/// cut at its head behind `…/` (the tail names the place).
pub const MENU_PATH_TAIL: usize = 48;
// ---------------------------------------------------------- Settings sheet
//
// **The Settings sheet** (`prefs.rs`) is a float at sheet size: the
// float's shell (radius `R_PANE`, the `LINE_2` ring), SF Pro on the
// space scale, rows and whitespace (no rules between rows), no cards —
// the Claude app's settings.
//
// - **Sidebar** (`SETTINGS_SIDEBAR_W`): the search line on top (the
//   `search` icon, then the field), a `LINE_2` rule under it, then one
//   `SETTINGS_NAV_ROW_H` row per page, inset `S2` like a menu's,
//   radius `R_CTL` — `SEL` and `TEXT` on the page shown,
//   `TEXT` on the rest — and `About` at the foot. ↑/↓ step pages while the
//   sheet holds focus.
// - **Content:** the page title in `TEXT` `W_LABEL`, then groups
//   `S7` apart: a group's label is a `TEXT_2` row (a
//   provider's led by its logomark), then its rows; a list with nothing in
//   it says so in a sentence (`Group::note`).
// - **Row:** the label (`T_MD`, `TEXT`) over its description
//   (`TEXT_2`, wrapping to a second line where it needs one) at the
//   left, `S4` of air above and below; the control at the
//   right, on the label's line. A dependent setting (`Row::nested`) stands
//   `SETTINGS_NEST` in under its parent.
// - **Controls** sit at the row's right: an on/off setting is the one
//   switch (`components::switch`, `SWITCH_*`: a `PRIMARY` track with a dark
//   knob on, a `CONTROL_HOVER` track with a `TEXT_2` knob off, the knob
//   sliding over `FADE_QUICK`); a choice of two or three is a segmented
//   control (a `LINE_2` ring, the chosen segment `SEL`,
//   `SETTINGS_SEGMENT_*`); a longer list is the value and a chevron in a
//   quiet bordered button that opens a menu; an action is the quiet
//   bordered button (`CTL_SM`; Settings has no filled button);
//   a size is `‹ 14px ›`. Each is a tab stop with the one focus outline.
// - **About** is a list of facts: the key at the left, the value at the
//   right in `TEXT_2`. A path copies on click.
// - **Search** filters every page at once: matching rows keep their groups,
//   each labelled `Page · Group`; pages with no match read `TEXT_2`.
pub const SETTINGS_SIDEBAR_W: f32 = 12.0 * S6;
pub const SETTINGS_NAV_ROW_H: f32 = ROW;
pub const SETTINGS_ROW_GAP: f32 = S7;
/// How far a dependent setting stands in under its parent.
pub const SETTINGS_NEST: f32 = S7;
pub const SETTINGS_TITLE_GAP: f32 = S4;
/// Every control in a row is one row high.
pub const SETTINGS_CONTROL_H: f32 = LH_LG;
/// The text-size stepper's value slot: `24px` never moves the `›`.
pub const SETTINGS_STEPPER_VALUE_W: f32 = 3.0 * S6;
/// A chooser's widest value before it truncates (a model's name).
pub const SETTINGS_MENU_MAX_W: f32 = 14.0 * S6;
/// An About key's column, so every value starts on one edge.
pub const SETTINGS_FACT_KEY_W: f32 = 7.0 * S6;
/// A typed field on a Settings row (Machines' ssh target).
pub const SETTINGS_FIELD_W: f32 = 12.0 * S6;
/// The on/off switch (`components::switch`): a `SWITCH_W` × `MARK`
/// pill, its round knob `S1` inside it.
pub const SWITCH_W: f32 = CTL;
// --------------------------------------------------------------- decisions

/// The Decision (approvals, questions, forms, links — Main's and a
/// Subagent's alike, rule 2.8) is the transcript's tail row, drawn as a box
/// (SPEC §5.9 item 3) across the transcript column, Solo's and a Group
/// Pane's alike: on the plane at `R_CARD`, an inset 1px `LINE` (the
/// transcript cards' one ring), padded `S6`, its sections
/// `S4` apart, its answer row `DECISION_ACTIONS_GAP` under the
/// rest, in SF Pro. The head (a `shield` in
/// `WARN`, a question's `?`; the lead 13 at `W_LABEL` `TEXT`;
/// the context at the right in 12 `TEXT_2`), the command well (`SUNKEN`
/// at `R_CTL`, Geist Mono 12.5, a `TEXT_2` `$ `), then the options:
/// `CTL` rows at `R_CTL`, the key in Geist Mono 12 `TEXT_2`,
/// the label in SF Pro 13, the cursor's row `SEL` and `TEXT`.
/// No hint line: the keys are on the buttons and the option rows. An
/// approval's box is at most `DECISION_CARD_W` wide, on the column's left
/// (Claude's 480); its head band is 48 (`LH_LG` and `S5`
/// above and below), its body inside 16 of padding.
///
/// Where a card still docks over the transcript's foot (the requests
/// overlay) it lies on the plane, `DECISION_PAD_Y` inside.
pub const DECISION_PAD_Y: f32 = S4;
pub const DECISION_CARD_W: f32 = 30.0 * S6;
pub const DECISION_MENU_W: f32 = 19.0 * S6;
/// 24px — the well to the answer row (Claude's approval).
pub const DECISION_ACTIONS_GAP: f32 = S7;
/// Option rows sit flush; a description adds a line under the label.
pub const DECISION_ROW_GAP: f32 = 0.0;
/// A question's text to its rows, and one question to the next.
pub const DECISION_QUESTION_GAP: f32 = S4;
pub const DECISION_WELL_MIN_H: f32 = LH_LG + 2.0 * S3;
pub const DECISION_INPUT_MAX_H: f32 = 10.0 * S6;
/// A question body's scroll cap inside the card (head and footer stay
/// pinned); container-relative, never a window fraction.
pub const DECISION_BODY_MAX_H: f32 = 20.0 * S6;
/// Below a 360px Pane the body caps at two described option rows and
/// scrolls, so the head and the answer row always stay in reach.
pub const DECISION_SHORT_PANE_H: f32 = 22.0 * S6;
pub const DECISION_SHORT_BODY_MAX_H: f32 = 2.0 * (CTL + LH_LG) + DECISION_ROW_GAP;
/// The scroll gutter a body keeps free for its thumb.
pub const DECISION_SCROLL_GUTTER: f32 = S2;
/// A question's own answer (rule 2.8.6) is not a second field: it is one
/// bare input line on the option labels' column and in their face (SF Pro,
/// SPEC §5.9), `LH_LG` high, placeholder `Or type your own answer…` in
/// `TEXT_2`; the digit one past the last option arms it.
pub const QUESTION_OTHER_H: f32 = LH_LG;

// ----------------------------------------------------------------- sidebar
//
// **Titles truncate against a definite width.** gpui only measures an
// ellipsis against a width it knows on the line's first measure, so every
// truncating box is pinned to what its row leaves it, measured from the
// face's own advances (`nav::Measure`).

pub const NAV_INSET: f32 = 0.0;
pub const NAV_INSET_Y: f32 = 0.0;
pub const NAV_R: f32 = 0.0;
pub const NAV_EDGE_TAB_W: f32 = S5 + S1;
/// The parked mark's `terminal`, at half ink.
pub const NAV_PARKED_OPACITY: f32 = 0.5;
pub const NAV_SCROLLBAR_GUTTER: f32 = S4;
const _: () = assert!(NAV_SCROLLBAR_GUTTER == 2. * HAIRLINE_W + SCROLLBAR_THUMB_W_HOVER);
pub const NAV_AUTO_FOLD_BOARD_W: f32 = 35.0 * S6;
/// The narrowest the Pane is let fall to: the nav folds to its rail
/// rather than let the Pane drop under it.
pub const NAV_AUTO_FOLD_PANE_W: f32 = 12.0 * S6;
pub const NAV_AUTO_FOLD_HYSTERESIS: f32 = 24.0;

// **The Thread card** (`nav::card`, T3 Code's `SidebarThreadRow`,
// docs/design/t3-reference/sidebar.md §3). Three lines in a fixed 78px
// box: line 1 the Project badge, the Project's name and the status slot
// (12px); line 2 the title (14px); line 3 the checkout — worktree,
// branch, PR chip, Provider logo (12px). With nothing for line 3 the box
// hugs lines 1 and 2 (60px) and the logo ends line 2. At rest a card has
// no fill and no border: it is a fill only under the pointer (8% white),
// for the shown Thread (11%) or selected (7%), and every fill snaps.
//
// **Colour is state, on line 1 alone.** Working is blue (a static dashed
// ring, `Working 12m`), Done green (`CircleCheck`, `Done`), needs-you
// amber (approval, plan) or indigo (a question), failed red; idle says
// its age in the secondary label grey. Project hues live on badges only.
// Busy cards recede so what needs the operator reads brightest: a
// working card paints at 70% and comes up over 150ms under the pointer,
// and every receded card's title is 400 at 75% ink.

/// A card's two lines, its box without a checkout line, and with one.
pub const NAV_CARD_LINE1_H: f32 = LH_LG;
pub const NAV_CARD_LINE2_H: f32 = LH_LG;
pub const NAV_CARD_H_SHORT: f32 = 2.0 * S4 + NAV_CARD_LINE1_H + S2 + NAV_CARD_LINE2_H;
pub const NAV_CARD_H: f32 = NAV_CARD_H_SHORT + S1 + MARK;
/// A working card's opacity while it recedes; it comes up to 1 under the
/// pointer over `MOTION_HOVER_REVEAL`.
pub const NAV_CARD_RECEDED_OPACITY: f32 = 0.70;
/// The title while the titler rewrites it.
pub const NAV_CARD_RETITLING_OPACITY: f32 = 0.55;
/// The status slot: at least 32px wide, its icon 16px, 4px before the word.
pub const NAV_STATUS_MIN_W: f32 = 2.0 * S6;
pub const NAV_PROVIDER_OPACITY: f32 = 0.60;
/// A branch's kept tail (`nav::middle_truncate`): the last `/` segment up
/// to 16 characters, else the last 10 snapped to a word boundary, never
/// under 4; no cut while the branch is within 4 of its tail.
pub const NAV_BRANCH_SEGMENT_MAX: usize = 16;
pub const NAV_BRANCH_TAIL: usize = 10;
pub const NAV_BRANCH_TAIL_MIN: usize = 4;
/// A branch is cut only when it runs this many characters past its tail.
pub const NAV_BRANCH_MIN_CUT: usize = 4;

// --- The nav's one list (ADR 0040; `docs/design/t3-reference/sidebar.md`
// §0-2, §4-13): cards stacked from the top, the Working, Snoozed and
// Parked shelves anchored over the foot.

/// 12px — the list's edge fade (T3's `--fade-size: .75rem`), not the
/// transcript's `EDGE_FADE`.
pub const NAV_EDGE_FADE: f32 = S5;
/// The column's surface grain (T3's `surface-grain`): a fractal-noise tile
/// this wide, painted over the whole column.
pub const NAV_GRAIN_TILE: f32 = 256.0;
/// The first `NAV_PARKED_PAGE_FIRST` parked rows show, then `Show 25 more`
/// pages `NAV_PARKED_PAGE` at a time (T3's settled tail).
pub const NAV_PARKED_PAGE_FIRST: usize = 10;
pub const NAV_PARKED_PAGE: usize = 25;
pub const NAV_SLIM_BADGE_OPACITY: f32 = 0.40;
pub const NAV_SLIM_SLOT_MIN_W: f32 = 2.0 * S6;
/// How long the undo notice stands before it fades out.
pub const NAV_UNDO_SHOWN_MS: u64 = 5000;
pub const NAV_RESULT_AGE_W: f32 = 2.0 * S6;
pub const NAV_RESULT_AGE_OPACITY: f32 = 0.55;
/// The empty list's words: 12px in the muted ink at 60%, centred, 8px ×
/// 24px padding, 8px between lines.
pub const NAV_EMPTY_OPACITY: f32 = 0.60;
pub const NAV_EMPTY_PAD_X: f32 = S7;
pub const NAV_HOVER_CARD_MAX_W: f32 = 20.0 * S6;
pub const NAV_TOOLTIP_DELAY_MS: u64 = 150;
pub const NAV_TOOLTIP_HANDOFF_MS: u64 = 400;
/// A list move travels at most this far (T3's `travel(h) = min(h, 40)`).
pub const MOTION_NAV_LIST_TRAVEL: f32 = 40.0;
/// More rows than this fading in one update snap instead.
pub const NAV_LIST_MAX_FADED: usize = 40;

pub const PROJECT_BADGE_GLYPH_W: f32 = S3;
pub const PROJECT_BADGE_GROUND_ALPHA: u32 = 0x24;
/// The badge's hues, in hash order: the base hues.
pub const PROJECT_HUES: [u32; 8] = [WORK, DANGER, OXIDE, WARN, OK, STEEL, MERGED, TEXT_2];
// ======================================== motion
//
// The README's rows are the base block's `MOTION_*`; these are Ferrite's
// own motions, each one `Timing` (a loop, its period). `motion.rs` turns
// each into its spec and holds the rules every animated surface follows.

/// CSS `ease-out`: the nav's folds and list, the columns' slide.
pub const EASE_OUT_CSS: [f32; 4] = [0.0, 0.0, 0.58, 1.0];
/// Tailwind's `ease-out`: a line or a notice arriving at the foot.
pub const EASE_OUT_TW: [f32; 4] = [0.0, 0.0, 0.2, 1.0];
/// An entrance that answers at once and settles softly: a Panel preview
/// swapping in, the image viewer's zoom.
pub const EASE_EXPO: [f32; 4] = [0.16, 1.0, 0.3, 1.0];
/// Leaves at speed and spends its second half settling: tooltips and a
/// board slot sliding across half the board.
pub const EASE_SNAP: [f32; 4] = [0.32, 0.72, 0.0, 1.0];
/// The working line's label roll.
pub const EASE_MORPH: [f32; 4] = [0.2, 0.0, 0.0, 1.0];
/// The approval card settling.
pub const EASE_OUT_CUBIC: [f32; 4] = [0.215, 0.61, 0.355, 1.0];

/// The Composer's box easing to its new height as its text gains or loses
/// a row.
pub const MOTION_COMPOSER_GROW: Timing = Timing { ms: 200, ease: EASE_OUT };
/// A Panel preview or tab body swapping in, opacity only.
pub const MOTION_ROW_IN: Timing = Timing { ms: 180, ease: EASE_EXPO };
/// When a turn ends, a streamed run with more than this left is sped up
/// to land within it.
pub const MOTION_STREAM_LAND_MS: u64 = 120;
/// The approval card settles in from `MOTION_PROMOTE_FROM_OPACITY`,
/// `MOTION_PROMOTE_DROP` above its place and `MOTION_PROMOTE_FROM_SCALE`
/// from its top.
pub const MOTION_PROMOTE: Timing = Timing { ms: 220, ease: EASE_OUT_CUBIC };
pub const MOTION_PROMOTE_FROM_OPACITY: f32 = 0.75;
pub const MOTION_PROMOTE_DROP: f32 = S3;
pub const MOTION_PROMOTE_FROM_SCALE: f32 = 0.97;
/// The working line's label rolls when its words change: the old face
/// leaves `MOTION_MORPH_SHIFT` up as the new one comes in from as far
/// below.
pub const MOTION_MORPH: Timing = Timing { ms: 180, ease: EASE_MORPH };
pub const MOTION_MORPH_SHIFT: f32 = 3.0;
/// A quick fade, opacity only: an image landing, the find bar, a notice.
pub const MOTION_FADE_QUICK: Timing = Timing { ms: 150, ease: EASE };
/// The send circle's glyph swap: the leaving glyph shrinks to this scale
/// as it fades, the arriving one grows from it.
pub const MOTION_SEND_GLYPH_FROM: f32 = 0.5;
/// How far a menu comes in off its opener, and the opacity it starts
/// from: it is already legible on its first frame.
pub const MOTION_MENU_SHIFT: f32 = S1;
pub const MOTION_MENU_FROM_OPACITY: f32 = 0.3;
/// The palette comes in as a dialog does and leaves quicker; its veil
/// fades both ways.
pub const MOTION_PALETTE_OUT: Timing = Timing { ms: 120, ease: EASE_OUT };
pub const MOTION_PALETTE_VEIL: Timing = Timing { ms: 50, ease: EASE_OUT };
/// The scale a sheet, a menu or a tooltip grows from and shrinks to.
pub const MOTION_FLOAT_FROM_SCALE: f32 = 0.98;
/// A lightbox's picture starts this small, about the spot it was opened at.
pub const MOTION_LIGHTBOX_FROM_SCALE: f32 = 0.3;
/// A tooltip, after gpui's 300ms delay; the nav's, T3's.
pub const MOTION_TOOLTIP_IN: Timing = Timing { ms: 120, ease: EASE_SNAP };
pub const MOTION_NAV_TOOLTIP_IN: Timing = Timing { ms: 150, ease: EASE_STANDARD };
/// A board slot (the Review beside its Pane) slides in, and out a little
/// quicker before it is removed.
pub const MOTION_SLOT_OPEN: Timing = Timing { ms: 240, ease: EASE_SNAP };
pub const MOTION_SLOT_CLOSE: Timing = Timing { ms: 200, ease: EASE_SNAP };
/// The image viewer's zoom between fit and actual size.
pub const MOTION_IMAGE_ZOOM: Timing = Timing { ms: 240, ease: EASE_EXPO };
/// What a row shows under the pointer: a turn fold's words brightening, a
/// receded nav card coming up to full, a slim row's time giving way to its
/// action.
pub const MOTION_HOVER_REVEAL: Timing = Timing { ms: 150, ease: EASE_STANDARD };
/// A nav fold (a Project, a Group, a shelf) opening and shutting.
pub const MOTION_FOLD: Timing = Timing { ms: 150, ease: EASE_OUT_CSS };
/// The nav list's FLIP: a row that moves, enters or leaves travels
/// `MOTION_NAV_LIST_TRAVEL` at most.
pub const MOTION_NAV_LIST: Timing = Timing { ms: 150, ease: EASE_OUT_CSS };
/// The sidebar, the panel and the model picker's rail pill sliding.
pub const MOTION_SLIDE: Timing = Timing { ms: 200, ease: EASE_OUT_CSS };
/// The Panel's tab strip easing to where a chevron sent it.
pub const MOTION_TAB_SCROLL: Timing = Timing { ms: 200, ease: EASE_STANDARD };
/// A programmatic transcript scroll eases on `EASE_STANDARD` for
/// Chromium's smooth-scroll length, `min(√|Δpx|, 12) / 60` s: at most this.
pub const MOTION_SCROLL_MAX_MS: u64 = 200;
/// Scroll to end shows this long after it is first wanted, so it never
/// flashes through a thread switch; it hides at once.
pub const SCROLL_END_SHOW_DELAY_MS: u64 = 150;
/// A message's actions under the pointer, in and out.
pub const MOTION_ACTIONS: Timing = Timing { ms: 200, ease: EASE_STANDARD };
/// A toast comes in sliding its own height out from under its edge, and
/// leaves shrinking to `MOTION_TOAST_OUT_SCALE` as it fades.
pub const MOTION_TOAST: Timing = Timing { ms: 200, ease: EASE_OUT };
pub const MOTION_TOAST_OUT_SCALE: f32 = 0.85;
/// The usage ring's arc and ink moving to a new reading.
pub const MOTION_USAGE_ARC: Timing = Timing { ms: 300, ease: EASE_OUT };
pub const MOTION_USAGE_INK: Timing = Timing { ms: 200, ease: EASE_OUT };
/// A switch's knob slides; its track snaps.
pub const MOTION_SWITCH: Timing = Timing { ms: 120, ease: EASE_OVERSHOOT };
/// A scrollbar thumb holds this long after the last scroll frame, then
/// fades out; it widens under the pointer over the same fade.
pub const MOTION_SCROLLBAR_LINGER_MS: u64 = 1_400;
pub const MOTION_SCROLLBAR_FADE: Timing = Timing { ms: 100, ease: EASE_STANDARD };
/// The foot's undo notice fading in and out, and a line of thread state
/// arriving at the transcript's foot.
pub const MOTION_UNDO_NOTICE: Timing = Timing { ms: 200, ease: EASE_OUT_TW };
pub const MOTION_LINE_IN: Timing = Timing { ms: 150, ease: EASE_OUT_TW };
/// The pulse clock's grid: one ~30fps tick shared by every loop in the
/// window, parked when nothing is declared.
pub const MOTION_PULSE_TICK_MS: u64 = 33;
/// One loop of the working mark, drawn at the display's rate.
pub const MOTION_WORKING_MARK_MS: u64 = 2_500;
/// One sweep of a live label's shine, in `SHIMMER_STEPS` steps, its window
/// a fixed `SHIMMER_BAND` wide.
pub const MOTION_SHIMMER_MS: u64 = 2_200;
pub const SHIMMER_STEPS: usize = 30;
pub const SHIMMER_BAND: f32 = 72.0;
/// The focused Composer's caret: shown for the first half of the period,
/// hidden for the second.
pub const MOTION_CARET_BLINK_MS: u64 = 1_000;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::face::{be16, covers, table, GEIST_MONO};

    const SOURCE: &str = include_str!("theme.rs");
    const PROTOTYPE: &str = include_str!("../../../docs/design/look/prototype.html");
    const README: &str = include_str!("../../../docs/design/look/README.md");

    /// One waiting agent `needs you`; more `need you`, on every surface.
    #[test]
    fn a_needs_you_count_agrees_with_its_number() {
        assert_eq!(words::needs_you(1), "1 needs you");
        assert_eq!(words::needs_you(2), "2 need you");
    }

    /// WCAG 2.x relative luminance of an opaque `0xRRGGBB`.
    fn luminance(rgb: u32) -> f32 {
        let channel = |shift: u32| {
            let c = ((rgb >> shift) & 0xff) as f32 / 255.;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }

    /// `0xRRGGBBAA` laid over an opaque plane, as the eye sees it.
    fn over(rgba: u32, plane: u32) -> u32 {
        let alpha = (rgba & 0xff) as f32 / 255.;
        let mix = |shift: u32| {
            let top = ((rgba >> (shift + 8)) & 0xff) as f32;
            let bottom = ((plane >> shift) & 0xff) as f32;
            ((top * alpha + bottom * (1. - alpha)).round() as u32) << shift
        };
        mix(16) | mix(8) | mix(0)
    }

    fn contrast(ink: u32, plane: u32) -> f32 {
        let (a, b) = (luminance(ink), luminance(plane));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    /// Text clears its floor on every ground it is set on: `TEXT` reads
    /// anywhere, `TEXT_2` (meta) clears 4.5:1.
    #[test]
    fn text_clears_its_floor_on_every_ground() {
        for ground in [GROUND, SUNKEN, FLOAT, over(FLOAT_MENU.rgba(), GROUND)] {
            assert!(contrast(TEXT, ground) >= 12., "{ground:06x}");
            assert!(contrast(TEXT_2, ground) >= 4.5, "{ground:06x}");
            assert!(contrast(TEXT_3, ground) >= 3., "{ground:06x}");
        }
    }

    /// The source between the base block's banners, and everything else
    /// up to the tests.
    fn split_source() -> (&'static str, String) {
        let start = SOURCE.find("// ===").expect("the base block opens");
        let end = SOURCE.find("end of base").expect("the base block closes");
        let tests = SOURCE.find("#[cfg(test)]\nmod tests").expect("the tests");
        (&SOURCE[start..end], format!("{}{}", &SOURCE[..start], &SOURCE[end..tests]))
    }

    /// Every `0x` literal of six or eight hex digits in `text`.
    fn colour_literals(text: &str) -> Vec<String> {
        let bytes = text.as_bytes();
        let mut found = Vec::new();
        for (at, _) in text.match_indices("0x") {
            let digits = bytes[at + 2..].iter().take_while(|b| b.is_ascii_hexdigit()).count();
            if digits == 6 || digits == 8 {
                found.push(text[at..at + 2 + digits].to_string());
            }
        }
        found
    }

    /// The base block is the only place a colour is written as a literal:
    /// every other token is a base token or arithmetic over them.
    #[test]
    fn the_base_block_is_the_only_place_a_colour_literal_appears() {
        let (base, rest) = split_source();
        assert!(!colour_literals(base).is_empty(), "the base block holds the colours");
        assert_eq!(colour_literals(&rest), Vec::<String>::new());
    }

    /// The prototype's `:root` custom property `name`, as written.
    fn root(name: &str) -> &'static str {
        let at = PROTOTYPE.find(&format!("{name}:")).unwrap_or_else(|| panic!("{name} in :root"));
        let value = &PROTOTYPE[at + name.len() + 1..];
        value[..value.find([';', '}']).unwrap()].trim()
    }

    fn root_px(name: &str) -> f32 {
        root(name).trim_end_matches("px").parse().unwrap()
    }

    fn root_hex(name: &str) -> u32 {
        u32::from_str_radix(root(name).trim_start_matches('#'), 16).unwrap()
    }

    /// The base block is the prototype's `:root`, name for name.
    #[test]
    fn the_base_block_is_the_prototypes_root() {
        let colours = [
            ("--ground", GROUND),
            ("--surface", SURFACE),
            ("--sunken", SUNKEN),
            ("--float", FLOAT),
            ("--ink", INK),
            ("--accent", ACCENT),
            ("--on-accent", ON_ACCENT),
            ("--ok", OK),
            ("--warn", WARN),
            ("--danger", DANGER),
            ("--work", WORK),
            ("--oxide", OXIDE),
            ("--steel", STEEL),
            ("--merged", MERGED),
        ];
        for (name, token) in colours {
            assert_eq!(root_hex(name), token, "{name}");
        }
        let sizes = [
            ("--t-xs", T_XS),
            ("--t-sm", T_SM),
            ("--t-md", T_MD),
            ("--t-lg", T_LG),
            ("--t-xl", T_XL),
            ("--t-2xl", T_2XL),
            ("--s1", S1),
            ("--s2", S2),
            ("--s3", S3),
            ("--s4", S4),
            ("--s5", S5),
            ("--s6", S6),
            ("--row", ROW),
            ("--ctl", CTL),
            ("--head", HEAD),
        ];
        for (name, token) in sizes {
            assert_eq!(root_px(name), token, "{name}");
        }
        let mixes = [
            ("--line", LINE, "7", 0.07),
            ("--line-2", LINE_2, "13", 0.13),
            ("--hover", HOVER, "4.5", 0.045),
            ("--sel", SEL, "8", 0.08),
        ];
        for (name, token, percent, amount) in mixes {
            let css = format!("color-mix(in oklab,var(--ink) {percent}%,transparent)");
            assert_eq!(root(name), css, "{name}");
            assert_eq!(token, mix(INK, amount), "{name}");
        }
    }

    /// The type scale and the radii are exactly the prototype's sets: its
    /// root steps and the 10 of key caps and tags (its launch wordmark has
    /// no surface here); its three radii and the four small ones it
    /// measures. The transcript's line is its size at the ratio, whole.
    #[test]
    fn the_type_scale_and_radii_are_the_prototypes() {
        assert_eq!(
            [T_2XS, T_XS, T_SM, T_MD, T_LG, T_XL, T_2XL],
            [10., 11., 12., 13., 14., 16., 20.]
        );
        assert_eq!(prose_line_height(T_MD), LH_TX);
        assert_eq!(
            [R_CTL, R_CARD, R_PANE],
            [root_px("--r-ctl"), root_px("--r-card"), root_px("--r-pane")]
        );
        assert_eq!([R_CHIP, R_CAP, R_MARK, R_TIGHT], [5., 4., 3., 2.]);
    }

    /// Every `Nms` in a README motion cell, in order.
    fn durations(cell: &str) -> Vec<u64> {
        let mut found = Vec::new();
        for (at, _) in cell.match_indices("ms") {
            let digits: String = cell[..at].chars().rev().take_while(char::is_ascii_digit).collect();
            if !digits.is_empty() {
                found.push(digits.chars().rev().collect::<String>().parse().unwrap());
            }
        }
        found
    }

    /// Every `cubic-bezier(..)` in a README motion cell.
    fn curves(cell: &str) -> Vec<[f32; 4]> {
        cell.match_indices("cubic-bezier(")
            .map(|(at, open)| {
                let args = &cell[at + open.len()..];
                let args = &args[..args.find(')').unwrap()];
                let points: Vec<f32> = args.split(',').map(|p| p.trim().parse().unwrap()).collect();
                [points[0], points[1], points[2], points[3]]
            })
            .collect()
    }

    /// Each row of the README's motion table that Ferrite draws is its
    /// named spec: every duration, curve and scale it states. The rest
    /// name motion Ferrite does not draw yet.
    #[test]
    fn each_readme_motion_row_is_its_spec() {
        let rows: Vec<(&str, &str)> = README[README.find("| What | Timing |").unwrap()..]
            .lines()
            .skip(2)
            .take_while(|line| line.starts_with('|'))
            .map(|line| {
                let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
                (cells[0], cells[1])
            })
            .collect();
        let ms = |timings: &[Timing]| timings.iter().map(|t| t.ms).collect::<Vec<_>>();
        let specs: Vec<(&str, Vec<u64>, Vec<[f32; 4]>)> = vec![
            ("Streamed text", ms(&[MOTION_STREAM]), vec![MOTION_STREAM.ease]),
            ("Prompt bubble arriving", ms(&[MOTION_BUBBLE]), vec![MOTION_BUBBLE.ease]),
            ("Chevron", ms(&[MOTION_CHEVRON]), vec![MOTION_CHEVRON.ease]),
            ("Buttons", ms(&[MOTION_BUTTON_HOVER]), vec![]),
            ("Icon buttons, rows, tabs, Send", ms(&[MOTION_CONTROL_HOVER]), vec![]),
            ("Menus", ms(&[MOTION_MENU_IN, MOTION_MENU_OUT]), vec![]),
            ("Popovers", ms(&[MOTION_POPOVER_IN, MOTION_POPOVER_OUT]), vec![]),
            ("Dialog", ms(&[MOTION_DIALOG]), vec![]),
            ("Chips", ms(&[MOTION_CHIP_IN, MOTION_CHIP_OUT]), vec![MOTION_CHIP_IN.ease]),
            ("Lightbox", ms(&[MOTION_LIGHTBOX]), vec![MOTION_LIGHTBOX.ease]),
        ];
        let not_drawn = ["Composer menus", "Launch"];
        let drawn: Vec<_> = rows.iter().filter(|(what, _)| !not_drawn.contains(what)).collect();
        assert_eq!(drawn.len(), specs.len(), "a spec for every row: {rows:?}");
        for ((what, timing), (name, want_ms, want_curves)) in drawn.iter().zip(specs) {
            assert_eq!(*what, name);
            assert_eq!(durations(timing), want_ms, "{what}");
            assert_eq!(curves(timing), want_curves, "{what}");
        }
        let row = |name: &str| rows.iter().find(|(what, _)| *what == name).unwrap().1;
        let bubble = row("Prompt bubble arriving");
        assert!(bubble.contains(&format!("scale from {}", trim(MOTION_BUBBLE_FROM))));
        assert!(bubble.contains(&format!("{}px rise", MOTION_BUBBLE_RISE)));
        assert!(row("Buttons").contains(&format!("press scales to {}", trim(MOTION_BUTTON_PRESS))));
        assert!(row("Chips").contains(&format!("{}ms out", MOTION_CHIP_OUT.ms)));
    }

    /// `0.97` as the README writes it, `.97`.
    fn trim(scale: f32) -> String {
        format!("{scale}").trim_start_matches('0').to_string()
    }

    #[gpui::test]
    fn kit_tokens_follow_ferrite_roles(cx: &mut gpui::TestAppContext) {
        use gpui::{component::Theme, rgb, Hsla};
        cx.update(|cx| {
            init_components(cx);
            let theme = Theme::global(cx);
            let solid = |value: u32| -> Hsla { rgb(value).into() };
            // The resolved tokens, which kit widgets actually paint from.
            let tokens = &theme.tokens;
            assert_eq!(tokens.button_primary.color, PRIMARY.hsla());
            assert_eq!(tokens.button_primary_hover.color, PRIMARY_HOVER.hsla());
            assert_eq!(tokens.button_primary_foreground.color, solid(TEXT));
            assert_eq!(tokens.primary.color, PRIMARY.hsla());
            assert_eq!(tokens.accent.color, SEL.hsla());
            assert_eq!(tokens.popover.color, solid(FLOAT));
            assert_eq!(tokens.muted.color, SEL.hsla());
            assert_eq!(tokens.tab_active.color, SEL.hsla());
            assert_eq!(tokens.ring.color, solid(TEXT));
            assert_eq!(tokens.input.color, LINE_2.hsla());
            assert_eq!(tokens.border.color, LINE.hsla());
            assert_eq!(tokens.selection.color, ACCENT_SOFT.hsla());
            assert_eq!(tokens.caret.color, solid(TEXT));
            assert_eq!(tokens.link.color, solid(TEXT));
            assert_eq!(tokens.sidebar.color, solid(GROUND));
            assert_eq!(tokens.drop_target.color, SEL.hsla());
            // And the colours the non-token paths read.
            assert_eq!(theme.primary, PRIMARY.hsla());
            assert_eq!(theme.info, solid(TEXT), "no accent hue");
            assert_eq!(theme.muted, SEL.hsla());
            assert_eq!(theme.background, solid(GROUND));
            assert!(!theme.shadow, "floats wear Ferrite's own shadow");
            assert_eq!(
                theme.notification.ring,
                Some(LINE_2.hsla()),
                "a toast edges itself as every float does"
            );
            assert_eq!(theme.radius, gpui::px(R_CTL));
            assert_eq!(theme.radius_lg, gpui::px(R_PANE));
            assert_eq!(theme.font_size, gpui::px(T_MD));
            assert_eq!(theme.mono_font_size, gpui::px(T_MD));
            assert_eq!(theme.font_family.as_ref(), FONT_UI);
            assert_eq!(theme.mono_font_family.as_ref(), "Geist Mono");
        });
    }

    /// Copy equals what is drawn, so the code face
    /// must not ship ligatures (`calt`/`liga`) that would draw `->` or `!=`
    /// as one glyph. Geist Mono ships none (its GSUB carries only case,
    /// fractions, ordinals and stylistic sets), so no feature needs turning
    /// off; this pins that, and a face update that adds them fails here.
    #[test]
    fn the_code_face_ships_no_ligatures() {
        for (face, font) in [("Geist Mono", GEIST_MONO)] {
            let gsub = table(font, b"GSUB");
            let features = &gsub[be16(gsub, 6) as usize..];
            let tags: Vec<String> = (0..be16(features, 0) as usize)
                .map(|i| String::from_utf8_lossy(&features[2 + 6 * i..][..4]).into_owned())
                .collect();
            assert!(!tags.is_empty(), "{face}: read its GSUB features");
            for ligature in ["calt", "liga", "dlig"] {
                assert!(
                    !tags.iter().any(|tag| tag == ligature),
                    "{face} ships `{ligature}`: turn it off on every code run ({tags:?})"
                );
            }
        }
    }

    /// The typographic family (name ID 16), or the family (ID 1).
    fn family(font: &[u8]) -> String {
        let name = table(font, b"name");
        let strings = be16(name, 4) as usize;
        let records: Vec<(u32, u32, usize, usize)> = (0..be16(name, 2) as usize)
            .map(|i| 6 + 12 * i)
            .map(|at| {
                (
                    be16(name, at),
                    be16(name, at + 6),
                    be16(name, at + 8) as usize,
                    be16(name, at + 10) as usize,
                )
            })
            .collect();
        [16, 1]
            .into_iter()
            .find_map(|id| {
                records
                    .iter()
                    .find(|(platform, name_id, ..)| *platform == 3 && *name_id == id)
            })
            .map(|(_, _, len, offset)| {
                let bytes = &name[strings + offset..][..*len];
                String::from_utf16_lossy(
                    &bytes
                        .chunks(2)
                        .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
                        .collect::<Vec<_>>(),
                )
            })
            .expect("a Windows family name")
    }

    /// Inter sets the chrome and prose, Geist Mono the code (and every
    /// visual page, which is served `CODE_FACES` by index).
    #[test]
    fn the_ui_faces_are_inter_and_the_code_faces_geist_mono() {
        assert!(crate::UI_FACES.iter().all(|face| family(face) == FONT_UI));
        assert!(crate::CODE_FACES.iter().all(|face| family(face) == FONT_CODE));
    }

    /// What Geist Mono sets is in the face; what the platform's
    /// fallback sets is not.
    #[test]
    fn chrome_glyphs_are_in_the_face_and_fallback_glyphs_are_not() {
        assert!(covers(GEIST_MONO, 'a') && covers(GEIST_MONO, '$'));
        for glyph in CHROME_GLYPHS {
            assert!(covers(GEIST_MONO, *glyph), "{glyph} is not in Geist Mono");
        }
        for glyph in FALLBACK_GLYPHS {
            assert!(
                !covers(GEIST_MONO, *glyph),
                "{glyph} is in Geist Mono now (move it to CHROME_GLYPHS)"
            );
        }
    }

    /// The glyph rule over this crate's render code (`face`); the Pane, the
    /// Cockpit and the app each check their own.
    #[test]
    fn render_code_draws_only_covered_glyphs() {
        crate::face::assert_render_code_draws_only_covered_glyphs(&[
            ("menu.rs", include_str!("menu.rs")),
            ("components.rs", include_str!("components.rs")),
            ("field.rs", include_str!("field.rs")),
            ("form.rs", include_str!("form.rs")),
            ("keymap.rs", include_str!("keymap.rs")),
            ("scrollbar.rs", include_str!("scrollbar.rs")),
            ("lib.rs", include_str!("lib.rs")),
        ]);
    }
}
