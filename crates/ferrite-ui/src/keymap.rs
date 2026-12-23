//! The cockpit's whole key table, spelled per platform.
//!
//! Windows has no cmd key, so every primary shortcut is ctrl there and cmd
//! on macOS. The table is data — plain strings, no gpui dispatch — so both
//! platforms' bindings are asserted by tests that run on any host. gpui
//! 0.2.2 does offer a `secondary-` token with the same mapping, but a token
//! resolved inside gpui's platform cfg cannot be checked for the other
//! platform from one machine; explicit strings can.
//!
//! The operator's own keys (Settings `keys`) are laid over the defaults at
//! launch (`with_user_keys`), and the result is the table this launch binds
//! and draws (`install`, `active`).

use std::collections::BTreeMap;
use std::sync::RwLock;

use gpui::Keystroke;

// The verbs no view owns: the app's and the window's (`ferrite::lib`).
gpui::actions!(ferrite, [Quit, Hide, HideOthers, ShowAll, Minimize, Zoom]);

/// The macOS application and window verbs: the system's own chords (⌘H,
/// ⌥⌘H, ⌘M), bound only there. Windows gives them to the caption buttons
/// and the taskbar; its ctrl-h and ctrl-m mean nothing of the kind.
const MAC_ONLY: [&str; 3] = ["ferrite::Hide", "ferrite::HideOthers", "ferrite::Minimize"];

/// The Emacs line keys every macOS text field honours beside its cmd
/// chords: ctrl-a / ctrl-e to the line's ends, ctrl-w kills the word
/// before the caret. Bound only there: on Windows and Linux ctrl is the
/// primary modifier, so ctrl-a selects all and ctrl-w closes, and an Emacs
/// row in the Composer would shadow them.
const MAC_EMACS: [(&str, &str); 3] = [
    ("ctrl-a", "composer::Home"),
    ("ctrl-e", "composer::End"),
    ("ctrl-w", "composer::DeleteWordLeft"),
];

/// Alt with an arrow goes back and forward in every Windows browser. On
/// macOS it steps a word, in a page as in any field.
const WINDOWS_HISTORY: [(&str, &str); 2] = [("alt-left", "browser::Back"), ("alt-right", "browser::Forward")];

/// Which convention the primary modifier follows. Linux, when it arrives,
/// sits on the ctrl side.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Platform {
    Mac,
    Windows,
}

impl Platform {
    /// The primary modifier's key-table word: `cmd-w` on macOS, `ctrl-w`
    /// on Windows.
    pub fn primary(self) -> &'static str {
        match self {
            Platform::Mac => "cmd",
            Platform::Windows => "ctrl",
        }
    }

    /// `key` under the primary modifier: `cmd-w`, `ctrl-w`.
    pub fn chord(self, key: &str) -> String {
        format!("{}-{key}", self.primary())
    }
}

/// The convention this build follows.
#[cfg(target_os = "macos")]
pub const PLATFORM: Platform = Platform::Mac;
#[cfg(not(target_os = "macos"))]
pub const PLATFORM: Platform = Platform::Windows;

/// The key context of a keystroke no text field takes: the cockpit's own
/// root holds the keyboard (the transcript, the board), and neither
/// a Composer nor a kit input is on the focus path.
pub const NO_TEXT_FIELD: &str = "Ferrite && !Composer && !Input && !Popup";

/// The Composer's caret keys a popup takes over while it is up.
pub const COMPOSER_TEXT: &str = "Composer && !Popup";

/// The name of the window root's key context. It carries `Popup` while a
/// popup is up, beside it.
pub const ROOT: &str = "Ferrite";

/// The key context a Pane's Composer carries while the Thread's next-steps box
/// offers its steps and no Decision waits.
pub const NEXT_STEPS: &str = "NextSteps";

/// Where the operator's own key for the box's first step acts: an empty line
/// under it.
pub const NEXT_STEPS_EMPTY: &str = "NextSteps > ComposerEmpty";

/// The Cockpit's own key context: a row bound in it acts anywhere in the
/// Cockpit, and every deeper context — a Composer, a float, the kit's menus,
/// popovers and dialogs — outranks it. A popup (a context menu, the mode
/// menu, a card) takes the keyboard whole (⎋ closes it, ⇥ goes nowhere,
/// and a menu's ↵ presses its row), so the Cockpit's keys, this one's and
/// `NO_TEXT_FIELD`'s, stand down.
pub const COCKPIT: &str = "Ferrite && !Popup";

/// The root's key context, whole: `Ferrite`, with `Popup` while a popup is
/// up. A key context set on an element replaces the one before it, so the
/// root builds this once.
pub fn root_context(popup: bool) -> String {
    let mut context = String::from(ROOT);
    if popup {
        context.push_str(" Popup");
    }
    context
}

/// One row of the table: (keystroke, action name, key context).
pub type Binding = (String, &'static str, Option<&'static str>);

/// Every key the cockpit binds by default: (keystroke, action name, key
/// context). Action names are the registered `namespace::Action` strings,
/// so the table stays buildable without touching gpui.
pub fn bindings(platform: Platform) -> Vec<Binding> {
    let primary = platform.primary();
    // The word modifier: alt on macOS (alt-backspace, alt-left), ctrl on
    // Windows (ctrl-backspace, ctrl-left) — each platform's own text-field
    // grammar. On Windows ctrl-left is a word step and home is the line
    // edge; on macOS cmd-left is the line edge and there is no other.
    let word = match platform {
        Platform::Mac => "alt",
        Platform::Windows => "ctrl",
    };
    let with_word = |key: &str| format!("{word}-{key}");
    // The line-edge modifier for deleting and jumping: cmd on macOS. Windows
    // has no native spelling for "delete to line start", so ctrl-shift
    // carries it there.
    let edge = match platform {
        Platform::Mac => "cmd",
        Platform::Windows => "ctrl-shift",
    };
    let with_edge = |key: &str| format!("{edge}-{key}");
    let with_primary = |key: &str| format!("{primary}-{key}");
    let mut table = vec![
        ("backspace".into(), "composer::Backspace", Some("Composer")),
        ("delete".into(), "composer::Delete", Some("Composer")),
        ("left".into(), "composer::Left", Some(COMPOSER_TEXT)),
        ("right".into(), "composer::Right", Some(COMPOSER_TEXT)),
        ("home".into(), "composer::Home", Some("Composer")),
        ("end".into(), "composer::End", Some("Composer")),
        (with_primary("v"), "composer::Paste", Some("Composer")),
        // Outside a text field, paste into the focused Pane's Composer.
        // Kit inputs (including question answers) keep their native paste.
        (with_primary("v"), "cockpit::Paste", Some(NO_TEXT_FIELD)),
        // Word-wise editing, the basic text-field grammar: one word at a
        // time backwards and forwards, the line halves, word steps, and
        // shift-selection — all scoped to the Composer so nothing else
        // ever sees them.
        (
            with_word("backspace"),
            "composer::DeleteWordLeft",
            Some("Composer"),
        ),
        (
            with_word("delete"),
            "composer::DeleteWordRight",
            Some("Composer"),
        ),
        (
            with_edge("backspace"),
            "composer::DeleteToStart",
            Some("Composer"),
        ),
        (
            with_edge("delete"),
            "composer::DeleteToEnd",
            Some("Composer"),
        ),
        (with_word("left"), "composer::WordLeft", Some("Composer")),
        (with_word("right"), "composer::WordRight", Some("Composer")),
        (with_edge("left"), "composer::Home", Some("Composer")),
        (with_edge("right"), "composer::End", Some("Composer")),
        (
            "shift-left".into(),
            "composer::SelectLeft",
            Some("Composer"),
        ),
        (
            "shift-right".into(),
            "composer::SelectRight",
            Some("Composer"),
        ),
        (
            format!("shift-{word}-left"),
            "composer::SelectWordLeft",
            Some("Composer"),
        ),
        (
            format!("shift-{word}-right"),
            "composer::SelectWordRight",
            Some("Composer"),
        ),
        (
            format!("shift-{edge}-left"),
            "composer::SelectHome",
            Some("Composer"),
        ),
        (
            format!("shift-{edge}-right"),
            "composer::SelectEnd",
            Some("Composer"),
        ),
        (
            "shift-home".into(),
            "composer::SelectHome",
            Some("Composer"),
        ),
        ("shift-end".into(), "composer::SelectEnd", Some("Composer")),
        (with_primary("a"), "composer::SelectAll", Some("Composer")),
        // The Composer's own copy and cut, in a deeper context than the
        // cockpit's cmd-c below. With no selection on the line they
        // propagate, so the transcript's copy still answers.
        (with_primary("c"), "composer::Copy", Some("Composer")),
        (with_primary("x"), "composer::Cut", Some("Composer")),
        (with_primary("z"), "composer::Undo", Some("Composer")),
        (with_primary("shift-z"), "composer::Redo", Some("Composer")),
        // A hard line break in the draft: the box grows a row and enter
        // still sends the whole thing.
        ("shift-enter".into(), "composer::Newline", Some("Composer")),
        // Copy the transcript selection a drag made; with nothing selected
        // the key does nothing. In the Cockpit's context, for a row with none
        // outranks the copy of whatever field holds the keyboard.
        (with_primary("c"), "cockpit::CopySelection", Some(COCKPIT)),
        // Quote the selection into the Composer, as the Cite button does.
        (with_primary("shift-l"), "cockpit::CiteSelection", None),
        // The Cockpit's own, not every context's: a binding with none ranks
        // as deep as the deepest, so it outranked the kit's menus, popovers
        // and dialogs, whose Enter picks and Escape closes.
        ("enter".into(), "cockpit::Submit", Some(COCKPIT)),
        // One key, whose act the Composer's state decides
        // (`cockpit/sends/command_enter.rs`).
        (with_primary("enter"), "cockpit::CommandEnter", Some(COCKPIT)),
        // Kit buttons synthesize clicks from Enter/Space; do not submit a prompt.
        ("enter".into(), "zed::NoAction", Some("PromptAttachment")),
        ("escape".into(), "cockpit::Interrupt", Some(COCKPIT)),
        // No bare y/n/a under a Decision: its Composer is a live text
        // field, so those are the first letters of "yes", "no", "also". The
        // approval's own keys are the chords below and its buttons.
        // The approval card's buttons (Claude's), with ⌘⏎ to allow once: ⇧⌘⏎
        // always allows. They act with text on the line too.
        (
            with_primary("shift-enter"),
            "cockpit::AlwaysAllow",
            Some("Decision"),
        ),
        // Deny, the card's other button: ⌘. (stop this).
        (with_primary("."), "cockpit::DenyOnce", Some("Decision")),
        // A Subagent's tab has no Composer; its cards' own fields still type.
        ("y".into(), "cockpit::Allow", Some(SUBAGENT_DECISION)),
        ("n".into(), "cockpit::Deny", Some(SUBAGENT_DECISION)),
        ("a".into(), "cockpit::Always", Some(SUBAGENT_DECISION)),
        // A question Decision's options, by number.
        ("1".into(), "cockpit::PickOption1", Some("Decision")),
        ("2".into(), "cockpit::PickOption2", Some("Decision")),
        ("3".into(), "cockpit::PickOption3", Some("Decision")),
        ("4".into(), "cockpit::PickOption4", Some("Decision")),
        // Back and forward through where the operator has been, Claude's
        // and the browser's ⌘[ / ⌘].
        (with_primary("["), "cockpit::GoBack", None),
        (with_primary("]"), "cockpit::GoForward", None),
        // The cockpit: walk the sidebar's Threads (the browser's next and
        // previous tab, ⌘⇧] / ⌘⇧[, typed as their shifted faces), and jump
        // to whoever needs answering.
        (with_primary("}"), "cockpit::NextThread", None),
        // F6 walks the screen's areas (the conversation, the panel), as it
        // does in a browser or an editor; ⇧F6 walks back.
        ("f6".into(), "cockpit::FocusNextArea", None),
        ("shift-f6".into(), "cockpit::FocusPreviousArea", None),
        (with_primary("{"), "cockpit::PreviousThread", None),
        (with_primary("d"), "cockpit::NextDecision", None),
        // The Composer's `+` menu's first verb: attach files or photos.
        (with_primary("u"), "cockpit::AttachFiles", None),
        // The sidebar's ordinals: ⌘1…⌘9 show its first nine open Threads,
        // in its order.
        (with_primary("1"), "cockpit::FocusThread1", None),
        (with_primary("2"), "cockpit::FocusThread2", None),
        (with_primary("3"), "cockpit::FocusThread3", None),
        (with_primary("4"), "cockpit::FocusThread4", None),
        (with_primary("5"), "cockpit::FocusThread5", None),
        (with_primary("6"), "cockpit::FocusThread6", None),
        (with_primary("7"), "cockpit::FocusThread7", None),
        (with_primary("8"), "cockpit::FocusThread8", None),
        (with_primary("9"), "cockpit::FocusThread9", None),
        (with_primary("n"), "cockpit::NewThread", None),
        // #20: browser-tab muscle memory — cmd-t is the same new Thread,
        // and cmd-n stays as an alias beside it.
        (with_primary("t"), "cockpit::NewThread", None),
        // Find in the focused Pane's transcript (or its reader): the
        // platform's find key.
        (with_primary("f"), "find::Open", None),
        // #21: fold the nav to its LED rail and back — the VS Code sidebar
        // muscle memory (cmd-t/w are spoken for by #20, cmd-f by find).
        (with_primary("b"), "cockpit::ToggleNav", None),
        // The right panel (SPEC §5.6) beside it: ⌥⌘B, the sidebar's chord
        // with the option key, as the editors pair their two sidebars.
        (with_primary("alt-b"), "cockpit::TogglePanel", None),
        (with_primary("shift-b"), "cockpit::ToggleDetails", None),
        // The platform's own Settings chord.
        (with_primary(","), "cockpit::OpenSettings", None),
        // Usage. ⌘U attaches files, so T3 Code's chord takes a shift here.
        (with_primary("shift-u"), "cockpit::OpenUsage", None),
        // The Inbox: what finished while the operator looked elsewhere.
        (with_primary("i"), "cockpit::ToggleNotifications", None),
        // The nav tree takes the keys (VS Code's explorer chord): ↑↓ walk
        // its rows, ⏎ opens, ←→ fold, esc hands the keys back.
        (with_primary("shift-e"), "nav::Focus", None),
        // Shift: the same draft, aimed straight at "new worktree" instead
        // of the checkout the operator is sitting in.
        (with_primary("shift-n"), "cockpit::NewWorktreeThread", None),
        // ⌘K: the command palette — every Thread, then every command.
        (with_primary("k"), "palette::Toggle", None),
        // The palette's two keyed commands: the parked Threads, and the
        // focused Thread's branch in the Review beside it.
        (with_primary("shift-p"), "palette::ShowParked", None),
        // The title-bar tools: Changes and Files (Claude's ⇧⌘D and ⇧⌘F)
        // and the Terminal (⌘J). The Review beside the Pane keeps its
        // palette command, but not ⇧⌘D, which Changes has.
        (with_primary("shift-d"), "cockpit::ToggleChanges", None),
        (with_primary("shift-f"), "cockpit::ToggleFiles", None),
        (with_primary("j"), "cockpit::ToggleTerminal", None),
        (with_primary("shift-y"), "cockpit::ToggleFileTree", None),
        (with_primary("p"), "cockpit::GoToFile", None),
        // The transcript's reading size, the browser's zoom keys: `=` (and
        // `+`, its shifted face) steps up, `-` down, `0` back to Standard.
        (with_primary("="), "cockpit::TextLarger", None),
        (with_primary("+"), "cockpit::TextLarger", None),
        (with_primary("-"), "cockpit::TextSmaller", None),
        (with_primary("0"), "cockpit::TextReset", None),
        // Tab accepts a highlighted command first, then keeps #29's draft-band
        // walk or L1 tool disclosure walk. Shift-Tab cycles the permission
        // mode (the status line's `⇧⇥ mode`); inside a tool disclosure walk
        // it stays the walk's reverse step.
        ("tab".into(), "cockpit::BandCycle", Some(COCKPIT)),
        ("shift-tab".into(), "status::CycleMode", Some(COCKPIT)),
        // Effort, a rung down and up: T3's ⌃⇧, and ⌃⇧. as their shifted
        // faces, which is how both platforms report them. Ctrl on macOS
        // too: ⌘⇧. is the system's and ⌘. denies.
        ("ctrl-<".into(), "status::LowerEffort", Some(COCKPIT)),
        ("ctrl->".into(), "status::RaiseEffort", Some(COCKPIT)),
        (
            "shift-tab".into(),
            "cockpit::ToolCyclePrevious",
            Some("ToolDisclosure"),
        ),
        // `?`: the shortcuts sheet, read from this table. Only on an empty
        // Composer line; anywhere else a `?` is a character, and with the
        // keyboard off the Composer it types into it like any other.
        ("?".into(), "shortcuts::Toggle", Some("ComposerEmpty")),
        // A page of the transcript up and down, and its ends, wherever no
        // text needs the keys: an empty Composer line (bound after its
        // own home and end, so the empty line's context wins the tie) or
        // no text field at all.
        (
            "pageup".into(),
            "cockpit::TranscriptPageUp",
            Some("ComposerEmpty"),
        ),
        (
            "pageup".into(),
            "cockpit::TranscriptPageUp",
            Some(NO_TEXT_FIELD),
        ),
        (
            "pagedown".into(),
            "cockpit::TranscriptPageDown",
            Some("ComposerEmpty"),
        ),
        (
            "pagedown".into(),
            "cockpit::TranscriptPageDown",
            Some(NO_TEXT_FIELD),
        ),
        (
            "home".into(),
            "cockpit::TranscriptTop",
            Some("ComposerEmpty"),
        ),
        ("home".into(), "cockpit::TranscriptTop", Some(NO_TEXT_FIELD)),
        (
            "end".into(),
            "cockpit::TranscriptBottom",
            Some("ComposerEmpty"),
        ),
        (
            "end".into(),
            "cockpit::TranscriptBottom",
            Some(NO_TEXT_FIELD),
        ),
        (with_primary("up"), "cockpit::TranscriptTop", Some(NO_TEXT_FIELD)),
        (with_primary("down"), "cockpit::TranscriptBottom", Some(NO_TEXT_FIELD)),
        // ⌘/ anywhere, a text field's too: the desktop apps' shortcuts key,
        // and the Help menu's chord.
        (with_primary("/"), "shortcuts::Toggle", None),
        // Close parks the Thread; it is still there, and reopening revives it.
        (with_primary("w"), "cockpit::CloseThread", None),
        // And back again: the most recently parked Thread, revived.
        (with_primary("o"), "cockpit::ReopenThread", None),
        // cmd-q is the macOS convention; Windows has no cmd, so ctrl-q there
        // (alt-f4 comes free from the OS).
        (with_primary("q"), "ferrite::Quit", None),
        (
            "up".into(),
            "cockpit::HistoryOlder",
            Some("ComposerHistory"),
        ),
        (
            "down".into(),
            "cockpit::HistoryNewer",
            Some("ComposerHistory"),
        ),
        // On a draft of more than one visual row the arrows walk the
        // caret between rows. Bound AFTER the history rows: gpui tries
        // the later same-depth binding first, so the Composer sees the
        // key and hands it on (propagates) only from the first or last
        // row — where history recall keeps its single-line meaning.
        ("up".into(), "composer::Up", Some("Composer")),
        ("down".into(), "composer::Down", Some("Composer")),
        // A Decision row under an empty line: ↑↓ walk its options, ⏎ picks
        // the selected one, esc denies, tab amends (a note sent with the
        // answer). Bound after the history and row walks, so the empty
        // line's own context wins their same-depth tie; it is deeper than the
        // Cockpit's enter and escape. With text on the line every key edits
        // it.
        (
            "up".into(),
            "decision::SelectPrevious",
            Some("Decision > ComposerEmpty"),
        ),
        (
            "down".into(),
            "decision::SelectNext",
            Some("Decision > ComposerEmpty"),
        ),
        (
            "enter".into(),
            "decision::Confirm",
            Some("Decision > ComposerEmpty"),
        ),
        (
            "escape".into(),
            "decision::Dismiss",
            Some("Decision > ComposerEmpty"),
        ),
        (
            "tab".into(),
            "decision::Amend",
            Some("Decision > ComposerEmpty"),
        ),
        // The PRs destination: ↑↓ walk its list, ⏎ opens the marked PR, esc
        // goes back to the list, then closes the view.
        ("up".into(), "pull_requests::Previous", Some("PullRequests")),
        ("down".into(), "pull_requests::Next", Some("PullRequests")),
        ("enter".into(), "pull_requests::Open", Some("PullRequests")),
        ("escape".into(), "pull_requests::Back", Some("PullRequests")),
        // The Usage destination: a letter for each thing it shows, and esc
        // closes it.
        ("c".into(), "usage::ShowCost", Some("Usage")),
        ("t".into(), "usage::ShowTokens", Some("Usage")),
        ("l".into(), "usage::ShowLimits", Some("Usage")),
        ("escape".into(), "usage::Back", Some("Usage")),
        // The floats' own keys, each in its float's context, deeper than the
        // Cockpit's: the palette (↑↓ or ⇥ select, ⏎ open, esc), the notifications list (↑↓ select, ⏎
        // open, ⌫ dismiss, esc) and the shortcuts sheet (↑↓ scroll, esc).
        ("up".into(), "palette::SelectPrevious", Some("Palette")),
        ("down".into(), "palette::SelectNext", Some("Palette")),
        ("enter".into(), "palette::Confirm", Some("Palette")),
        ("tab".into(), "palette::SelectNext", Some("Palette")),
        ("escape".into(), "palette::Dismiss", Some("Palette")),
        // The model picker's own keys on its search line, after the
        // Composer's so they win there: ↑↓ walk the list or the Reasoning
        // column, ⏎ picks in it, ← → cross between them, ⌘1–⌘9 pick the
        // listed models (T3's `modelPicker.jump.N`), esc shuts it.
        ("up".into(), "model_picker::Up", Some("ModelPicker")),
        ("down".into(), "model_picker::Down", Some("ModelPicker")),
        ("enter".into(), "model_picker::Confirm", Some("ModelPicker")),
        ("escape".into(), "model_picker::Dismiss", Some("ModelPicker")),
        ("left".into(), "model_picker::Left", Some("ModelPicker")),
        ("right".into(), "model_picker::Right", Some("ModelPicker")),
        (with_primary("1"), "model_picker::Jump1", Some("ModelPicker")),
        (with_primary("2"), "model_picker::Jump2", Some("ModelPicker")),
        (with_primary("3"), "model_picker::Jump3", Some("ModelPicker")),
        (with_primary("4"), "model_picker::Jump4", Some("ModelPicker")),
        (with_primary("5"), "model_picker::Jump5", Some("ModelPicker")),
        (with_primary("6"), "model_picker::Jump6", Some("ModelPicker")),
        (with_primary("7"), "model_picker::Jump7", Some("ModelPicker")),
        (with_primary("8"), "model_picker::Jump8", Some("ModelPicker")),
        (with_primary("9"), "model_picker::Jump9", Some("ModelPicker")),
        // A folder browser's keys on its lines, after the Composer's so they
        // win there: ↑↓ walk its rows, ⏎ goes into the one they rest on,
        // esc leaves a new folder unnamed. Each hands the key on when it has
        // nothing to do, so ⏎ still confirms the sheet.
        ("up".into(), "folder_browser::Up", Some("FolderBrowser")),
        ("down".into(), "folder_browser::Down", Some("FolderBrowser")),
        ("enter".into(), "folder_browser::Open", Some("FolderBrowser")),
        ("escape".into(), "folder_browser::Cancel", Some("FolderBrowser")),
        // A compact sheet's lines, after the Composer's: ⏎ goes on, ⇥ and
        // ⇧⇥ walk its lines and stay on the sheet.
        ("enter".into(), "form_sheet::Submit", Some("FormSheet")),
        ("tab".into(), "form_sheet::Next", Some("FormSheet")),
        ("shift-tab".into(), "form_sheet::Previous", Some("FormSheet")),
        ("up".into(), "nav::SelectPrevious", Some("NavTree")),
        ("down".into(), "nav::SelectNext", Some("NavTree")),
        ("enter".into(), "nav::Open", Some("NavTree")),
        ("left".into(), "nav::Fold", Some("NavTree")),
        ("right".into(), "nav::Unfold", Some("NavTree")),
        ("escape".into(), "nav::CloseView", Some("NavTree")),
        ("f2".into(), "nav::Rename", Some("NavTree")),
        // A row's rename field lives under the tree, whose own ↵ and ⎋
        // would open and close views: its deeper context keeps them.
        ("enter".into(), "cockpit::Submit", Some("NavRename")),
        ("escape".into(), "cockpit::Interrupt", Some("NavRename")),
        ("up".into(), "nav::SearchPrevious", Some("NavSearch")),
        ("down".into(), "nav::SearchNext", Some("NavSearch")),
        ("enter".into(), "nav::Open", Some("NavSearch")),
        ("escape".into(), "nav::CloseView", Some("NavSearch")),
        ("home".into(), "nav::SelectFirst", Some("NavTree")),
        ("end".into(), "nav::SelectLast", Some("NavTree")),
        ("menu".into(), "nav::OpenMenu", Some("NavTree")),
        ("shift-f10".into(), "nav::OpenMenu", Some("NavTree")),
        (with_primary("z"), "nav::Undo", Some("NavTree")),
        ("up".into(), "shortcuts::ScrollUp", Some("Shortcuts")),
        ("down".into(), "shortcuts::ScrollDown", Some("Shortcuts")),
        ("escape".into(), "shortcuts::Dismiss", Some("Shortcuts")),
        // Enter in the sheet's filter line submits nothing: the Cockpit's
        // would send the Pane's draft from under the sheet.
        ("enter".into(), NO_ACTION, Some("Shortcuts")),
        // #23: the Composer's `/` and `@` popovers (and #29's band
        // popovers, which ride the same keys). The Composer's context is
        // deeper than the Cockpit's, so the open menu takes the keys —
        // enter picks instead of submitting, escape dismisses instead of
        // interrupting — and escape with no popover keeps its existing
        // meaning.
        ("up".into(), "cockpit::MenuPrevious", Some("ComposerMenu")),
        ("down".into(), "cockpit::MenuNext", Some("ComposerMenu")),
        ("enter".into(), "cockpit::MenuPick", Some("ComposerMenu")),
        (
            "enter".into(),
            "cockpit::ToggleTool",
            Some("ToolDisclosure"),
        ),
        // Space too, as on any button (a turn's fold, T3's).
        (
            "space".into(),
            "cockpit::ToggleTool",
            Some("ToolDisclosure"),
        ),
        // On an agent's row, ⌫ stops it (Claude's Delete on a row).
        (
            "backspace".into(),
            "cockpit::StopAgent",
            Some("ToolDisclosure"),
        ),
        (
            "escape".into(),
            "cockpit::MenuDismiss",
            Some("ComposerMenu"),
        ),
        // The Review slot (ADR 0021), while it holds the keyboard and no
        // field in it is open: ↑↓ walk the lines, ⇧↑↓ stretch the pick, c
        // or ⏎ comment on it, ⌫ takes a comment back, ⇥ steps the scope,
        // r rereads it, / searches the checkout, m renders Markdown, p
        // shows the pull request, a lists every file, ⇧B picks the branch
        // scope's base, esc goes back or closes the slot. In its comment
        // field ⏎ adds and esc cancels; in its search field ↑↓ walk the
        // results, ⏎ opens one and esc closes it; in its base field ↑↓ walk
        // the bases, ⏎ picks one and esc closes it. Each context is deeper
        // than the Cockpit's.
        ("up".into(), "review::Previous", Some(REVIEW)),
        ("down".into(), "review::Next", Some(REVIEW)),
        ("shift-up".into(), "review::ExtendPrevious", Some(REVIEW)),
        ("shift-down".into(), "review::ExtendNext", Some(REVIEW)),
        ("c".into(), "review::Comment", Some(REVIEW)),
        ("enter".into(), "review::Comment", Some(REVIEW)),
        ("backspace".into(), "review::Uncomment", Some(REVIEW)),
        ("tab".into(), "review::NextScope", Some(REVIEW)),
        ("r".into(), "review::Reread", Some(REVIEW)),
        ("/".into(), "review::Search", Some(REVIEW)),
        ("m".into(), "review::ToggleMarkdown", Some(REVIEW)),
        ("p".into(), "review::ShowPullRequest", Some(REVIEW)),
        ("a".into(), "review::AllFiles", Some(REVIEW)),
        ("shift-b".into(), "review::PickBase", Some(REVIEW)),
        ("escape".into(), "review::Close", Some(REVIEW)),
        // A preview's own text (a selection in it) or the Review's slot
        // holding the keyboard: esc closes it, not the Pane's turn.
        ("escape".into(), "reader::Close", Some(READER)),
        ("escape".into(), "lightbox::Close", Some(LIGHTBOX)),
        ("enter".into(), "review::SaveComment", Some("ReviewComment")),
        ("enter".into(), "cite::SaveComment", Some("CiteComment")),
        (with_primary("enter"), "cite::SaveAndSendComment", Some("CiteComment")),
        ("escape".into(), "cite::CancelComment", Some("CiteComment")),
        ("escape".into(), "cite::CancelComment", Some("CitationPopup")),
        (
            "escape".into(),
            "review::CancelComment",
            Some("ReviewComment"),
        ),
        ("up".into(), "review::Previous", Some("ReviewSearch")),
        ("down".into(), "review::Next", Some("ReviewSearch")),
        ("enter".into(), "review::OpenFound", Some("ReviewSearch")),
        ("escape".into(), "review::CloseSearch", Some("ReviewSearch")),
        ("up".into(), "review::Previous", Some("ReviewBase")),
        ("down".into(), "review::Next", Some("ReviewBase")),
        ("enter".into(), "review::ChooseBase", Some("ReviewBase")),
        ("escape".into(), "review::CloseBases", Some("ReviewBase")),
        // The image viewer (an image in the Panel's preview), while it holds
        // the keyboard: ⌘= and ⌘- step the zoom and ⌘0 fits it again (the
        // image's zoom, not the reading size) and ← → step among the images
        // it was opened with; esc is the preview's, around it. Its context is
        // deeper than the Cockpit's.
        (
            with_primary("="),
            "image_viewer::ZoomIn",
            Some(IMAGE_VIEWER),
        ),
        (
            with_primary("+"),
            "image_viewer::ZoomIn",
            Some(IMAGE_VIEWER),
        ),
        (
            with_primary("-"),
            "image_viewer::ZoomOut",
            Some(IMAGE_VIEWER),
        ),
        (with_primary("0"), "image_viewer::Fit", Some(IMAGE_VIEWER)),
        ("left".into(), "image_viewer::Previous", Some(IMAGE_VIEWER)),
        ("right".into(), "image_viewer::Next", Some(IMAGE_VIEWER)),
        // The find bar's line: ⏎ and ⌘G step forward, ⇧⏎ and ⌘⇧G back, esc
        // closes it. Last, so its context wins every same-depth tie: the
        // Composer's new line.
        ("enter".into(), "find::Next", Some("Find")),
        (with_primary("g"), "find::Next", Some("Find")),
        ("shift-enter".into(), "find::Previous", Some("Find")),
        (with_primary("shift-g"), "find::Previous", Some("Find")),
        ("escape".into(), "find::Close", Some("Find")),
        // A shell's find starts at the newest match, so ⏎ goes up from it.
        ("enter".into(), "find::Previous", Some(TERMINAL_FIND)),
        ("shift-enter".into(), "find::Next", Some(TERMINAL_FIND)),
        ("escape".into(), "find::Close", Some("FindBar")),
        ("escape".into(), "cockpit::CloseDetails", Some("ThreadDetails")),
        // Words for a pull request, public once sent: ⏎ is a new line, ⌘⏎
        // sends them and esc gives a reply up, from their buttons too. On
        // one, ⏎ presses it.
        ("enter".into(), NO_ACTION, Some("PrWordsCard")),
        (with_primary("enter"), "pr_words::Send", Some("PrWordsCard")),
        ("escape".into(), "pr_words::Cancel", Some("PrWordsCard")),
        ("tab".into(), "pr_words::Next", Some("PrWordsCard")),
        ("shift-tab".into(), "pr_words::Previous", Some("PrWordsCard")),
        ("enter".into(), "composer::Newline", Some("PrWords")),
        (with_primary("enter"), "pr_words::Send", Some("PrWords")),
        ("escape".into(), "pr_words::Cancel", Some("PrWords")),
    ];
    // The file editor edits as the Composer does: every key of the
    // Composer's own grammar, in its own context, then the keys only a
    // file has (⏎ and ⇥ type, ⌘S saves).
    let editing: Vec<Binding> = table
        .iter()
        .filter(|(_, action, context)| {
            matches!(*context, Some("Composer" | COMPOSER_TEXT)) && action.starts_with("composer::")
        })
        .map(|(keystroke, action, _)| (keystroke.clone(), *action, Some(FILE_EDITOR)))
        .collect();
    table.extend(editing);
    table.extend([
        ("enter".into(), "editor::Enter", Some(FILE_EDITOR)),
        ("tab".into(), "editor::Tab", Some(FILE_EDITOR)),
        ("pageup".into(), "editor::PageUp", Some(FILE_EDITOR)),
        ("pagedown".into(), "editor::PageDown", Some(FILE_EDITOR)),
        (with_primary("s"), "editor::Save", Some(FILE_EDITOR)),
        // The Terminal's grid: its own copy, paste and attach, and the keys
        // the window would otherwise take for its own (⏎, ⇥, ⇧⇥, esc),
        // which the shell wants.
        (with_primary("c"), "terminal::Copy", Some(TERMINAL)),
        (with_primary("v"), "terminal::Paste", Some(TERMINAL)),
        (with_primary("shift-l"), "terminal::Attach", Some(TERMINAL)),
        ("enter".into(), "terminal::Enter", Some(TERMINAL)),
        ("tab".into(), "terminal::Tab", Some(TERMINAL)),
        ("shift-tab".into(), "terminal::ShiftTab", Some(TERMINAL)),
        ("escape".into(), "terminal::Escape", Some(TERMINAL)),
        // The Files tree's filter: ⏎ opens the first match, Escape empties
        // it.
        ("enter".into(), "files::OpenFirst", Some("FilesFilter")),
        ("escape".into(), "files::ClearFilter", Some("FilesFilter")),
        // A surface that reads its own keys: the keys the window binds
        // (⏎, ⇥, ⇧⇥, esc, and the clipboard chords) stand down, so the raw
        // key handler under them gets the keystroke. Last, so these win
        // every same-depth tie.
        ("enter".into(), NO_ACTION, Some(PANEL_EMPTY)),
        // The Browser's page reads its own, and what holds the keyboard
        // around it, a field's own keys aside, has nothing in the rest of
        // the window: ⌘⏎ sends no draft and ⇧⇥ changes no mode.
        // The Browser's own keys, on its page, its address and its find bar
        // alike. Every other chord the window binds stays the window's: F6
        // leaves the page, ⌘K and ⌘1–⌘9 act as they do anywhere.
        (with_primary("["), "browser::Back", Some(BROWSER_SURFACE)),
        (with_primary("]"), "browser::Forward", Some(BROWSER_SURFACE)),
        (with_primary("r"), "browser::Reload", Some(BROWSER_SURFACE)),
        ("f5".into(), "browser::Reload", Some(BROWSER_SURFACE)),
        (with_primary("l"), "browser::FocusAddress", Some(BROWSER_SURFACE)),
        (with_primary("t"), "browser::NewTab", Some(BROWSER_SURFACE)),
        (with_primary("w"), "browser::CloseTab", Some(BROWSER_SURFACE)),
        (with_primary("f"), "find::Open", Some(BROWSER_SURFACE)),
        (with_primary("g"), "find::Next", Some(BROWSER_SURFACE)),
        (with_primary("shift-g"), "find::Previous", Some(BROWSER_SURFACE)),
        (with_primary("="), "browser::ZoomIn", Some(BROWSER_SURFACE)),
        (with_primary("+"), "browser::ZoomIn", Some(BROWSER_SURFACE)),
        (with_primary("-"), "browser::ZoomOut", Some(BROWSER_SURFACE)),
        (with_primary("0"), "browser::ZoomReset", Some(BROWSER_SURFACE)),
        (
            match platform {
                Platform::Mac => "cmd-alt-i".into(),
                Platform::Windows => "ctrl-shift-i".into(),
            },
            "browser::DevTools",
            Some(BROWSER_SURFACE),
        ),
        ("f12".into(), "browser::DevTools", Some(BROWSER_SURFACE)),
        // ⇥ walks the row to the page, which has its own.
        ("tab".into(), "browser::NextControl", Some(BROWSER_BODY)),
        ("shift-tab".into(), "browser::PreviousControl", Some(BROWSER_BODY)),
        // A Panel control (a tab, `+`, maximize, a pull request's number or
        // segment) is one stop of a roving row: ←→ ⇱ ⇲ move between stops,
        // ↓ goes into the lines of a diff shown under them,
        // ⏎ presses (the button's own key-up click, so ⏎ stands down), ⌫ or
        // ⌦ closes a tab, ⇧F10 opens its menu and ⇥ ⇧⇥ leave for the next
        // or previous area.
        ("enter".into(), NO_ACTION, Some(PANEL_CONTROL)),
        ("left".into(), "cockpit::PanelControlPrevious", Some(PANEL_CONTROL)),
        ("right".into(), "cockpit::PanelControlNext", Some(PANEL_CONTROL)),
        ("down".into(), "cockpit::PanelControlInto", Some(PANEL_CONTROL)),
        ("home".into(), "cockpit::PanelControlFirst", Some(PANEL_CONTROL)),
        ("end".into(), "cockpit::PanelControlLast", Some(PANEL_CONTROL)),
        ("delete".into(), "cockpit::PanelControlClose", Some(PANEL_CONTROL)),
        ("backspace".into(), "cockpit::PanelControlClose", Some(PANEL_CONTROL)),
        ("shift-f10".into(), "cockpit::PanelControlMenu", Some(PANEL_CONTROL)),
        ("tab".into(), "cockpit::FocusNextArea", Some(PANEL_CONTROL)),
        ("shift-tab".into(), "cockpit::FocusPreviousArea", Some(PANEL_CONTROL)),
    ]);
    match platform {
        Platform::Mac => table.extend([
            (with_primary("a"), "terminal::SelectAll", Some(TERMINAL)),
            (with_primary("f"), "find::Open", Some(TERMINAL)),
        ]),
        // Ctrl with a letter is what a shell and its programs read (^D ends
        // the input, ^W cuts a word, ^F pages down in vim), so the window's
        // own such keys stand down and the grid's own take shift, as in
        // Windows Terminal. Ctrl-C copies a selection and is else the
        // shell's (`TerminalView`), Ctrl-V pastes, Ctrl-J is the way out.
        Platform::Windows => {
            table.extend(
                TERMINAL_CTRL
                    .chars()
                    .map(|key| (format!("ctrl-{key}"), NO_ACTION, Some(TERMINAL))),
            );
            table.extend([
                ("ctrl-shift-c".into(), "terminal::Copy", Some(TERMINAL)),
                ("ctrl-shift-v".into(), "terminal::Paste", Some(TERMINAL)),
                ("ctrl-shift-a".into(), "terminal::SelectAll", Some(TERMINAL)),
            ]);
            // Its find bar's too: the shell it stands over is the one meant.
            for context in [TERMINAL, TERMINAL_FIND] {
                table.push(("ctrl-shift-w".into(), "cockpit::CloseThread", Some(context)));
                table.push(("ctrl-shift-f".into(), "find::Open", Some(context)));
            }
        }
    }
    for keys in ["enter", "escape", "pageup", "pagedown", "home", "end"] {
        table.extend([BROWSER, BROWSER_BODY].map(|context| (keys.into(), NO_ACTION, Some(context))));
    }
    for keys in ["c", "v", "x", "a", "up", "down", "enter"] {
        table.extend([BROWSER, BROWSER_BODY].map(|context| (with_primary(keys), NO_ACTION, Some(context))));
    }
    // The window's in every context, a field's too.
    for keys in ["b", "i", "u"] {
        table.push((with_primary(keys), NO_ACTION, Some(BROWSER_SURFACE)));
    }
    for keys in ["tab", "shift-tab"] {
        table.push((keys.into(), NO_ACTION, Some(BROWSER)));
    }
    if platform == Platform::Mac {
        table.extend([
            ("cmd-h".into(), MAC_ONLY[0], None),
            ("cmd-alt-h".into(), MAC_ONLY[1], None),
            ("cmd-m".into(), MAC_ONLY[2], None),
        ]);
        table.extend(
            MAC_EMACS.map(|(keys, action)| (keys.to_string(), action, Some("Composer"))),
        );
    } else {
        table.extend(
            WINDOWS_HISTORY.map(|(keys, action)| (keys.to_string(), action, Some(BROWSER_SURFACE))),
        );
    }
    table
}

/// Actions with no default key, for the operator to bind (Settings
/// `keys`): each name and the context its key acts in.
pub const UNBOUND: [(&str, Option<&str>); 4] = [
    ("cockpit::AllowOnce", Some("Decision")),
    ("cockpit::SendNextStep", Some(NEXT_STEPS_EMPTY)),
    ("cockpit::RefreshPrStatus", None),
    ("cockpit::OpenPrInBrowser", None),
];

/// The Review slot holds the keyboard itself, not a field inside it.
const REVIEW: &str = "Review && !Composer";

/// A reading surface, around whatever it shows: the Panel's preview card
/// (`cockpit/panel/preview.rs`) and the Review's slot beside a Pane
/// (`cockpit/beside.rs`). A review, the find bar or the image viewer inside
/// binds its own keys deeper; this context's esc beats the Cockpit's
/// interrupt.
pub const READER: &str = "Reader";
/// The embedded browser's page (`ferrite-pane`'s `WebView`): it forwards
/// raw keys to the page, so the host's own bindings on them stand down.
pub const BROWSER: &str = "Browser";
/// Anywhere in the Browser's body: its page, its controls row, its find
/// bar. It names the deepest context inside `BrowserSurface`, since a row
/// with no context ranks as deep as the deepest and a shallower one here
/// would lose to it.
pub const BROWSER_SURFACE: &str = "BrowserSurface || (BrowserSurface > !Popup)";
/// The Browser's body itself, under every field in it: a row here outranks
/// the window's own (`COCKPIT`) and gives way to a field's.
pub const BROWSER_BODY: &str = "BrowserSurface";
/// A Subagent tab's body while its request pends. It has no Composer, so the
/// bare answer letters bind there unless one of its cards' fields types.
pub const SUBAGENT_DECISION: &str = "SubagentDecision && !Input && !Composer";
/// The Panel's "Open a surface" list, which opens its highlighted row on ⏎.
pub const PANEL_EMPTY: &str = "PanelEmpty";
/// One control of the Panel's head or a pull request's header
/// (`cockpit/panel/controls.rs`).
pub const PANEL_CONTROL: &str = "PanelControl";
/// The Files editor's key context (`ferrite_tools::files::editor`).
pub const FILE_EDITOR: &str = "FileEditor";
/// The Terminal grid's key context (`ferrite_terminal::KEY_CONTEXT`'s first
/// word).
pub const TERMINAL: &str = "Terminal";
/// Around the Terminal's row and shells (`ferrite_tools::terminal`).
pub const TERMINAL_PANE: &str = "TerminalPane";
/// The find bar over a shell.
pub const TERMINAL_FIND: &str = "TerminalPane > Find";
/// The keys that with ctrl are a control byte to a shell, but for the three
/// the Terminal keeps on Windows (C, V and J).
const TERMINAL_CTRL: &str = "abdefghiklmnopqrstuwxyz[]\\/";
/// The lightbox around the image viewer (`cockpit/lightbox.rs`).
pub const LIGHTBOX: &str = "Lightbox";
/// The image viewer's key context (`image_viewer::KEY_CONTEXT`).
pub const IMAGE_VIEWER: &str = "ImageViewer";

/// The contexts where no text field takes typing (a Decision answers its
/// own letters), so a plain key may act there.
const LETTER_CONTEXTS: [&str; 3] = [NO_TEXT_FIELD, REVIEW, SUBAGENT_DECISION];

/// gpui's "no action": a row that keeps a key from the bindings under it.
const NO_ACTION: &str = "zed::NoAction";

/// The operator's keys (Settings `keys`) laid over the defaults, and a
/// sentence for each one refused.
///
/// `None` unbinds an action; every unbinding applies first, so a key may
/// take a keystroke from an action the operator unbinds. A key replaces
/// every default spelling of its action, in each context the action is
/// bound in, so the table's precedence order holds. The key is the
/// operator's: a default of another action on the same keystroke in the
/// same context gives it up. An action with no default (`UNBOUND`) is bound
/// in its own context. Refused, the action keeping its defaults: an
/// action Ferrite does not know, a keystroke gpui cannot parse, `cmd` on
/// Windows, one keystroke given to two actions, a key that `types` for an
/// action bound anywhere a text field may hold the keyboard, and a key
/// another action holds where one of the two is bound with no context —
/// the other would act there instead, or lose its key unsaid. The
/// Browser's keys are its own under any of the window's.
pub fn with_user_keys(
    platform: Platform,
    keys: &BTreeMap<String, Option<String>>,
) -> (Vec<Binding>, Vec<String>) {
    let mut table = bindings(platform);
    let mut refused = Vec::new();
    let mut rebound = Vec::new();
    for (name, keys) in keys {
        let unbound = UNBOUND.iter().find(|(action, _)| action == name);
        let Some(action) = table
            .iter()
            .map(|(_, action, _)| *action)
            .chain(unbound.map(|(action, _)| *action))
            .find(|action| action == name)
        else {
            refused.push(format!("`{name}` is not an action Ferrite binds"));
            continue;
        };
        match keys {
            Some(keys) => {
                // Its one row, spelled as asked; dropped below if refused.
                if let Some((_, context)) = unbound {
                    table.push((keys.clone(), action, *context));
                }
                rebound.push((action, keys));
            }
            None => table.retain(|(_, bound, _)| *bound != action),
        }
    }
    // Each user binding, parsed, by the contexts it holds.
    let mut taken: Vec<(Vec<Keystroke>, Option<&'static str>, &'static str)> = Vec::new();
    for (action, keys) in rebound {
        let strokes = match parse(keys, platform) {
            Ok(strokes) => strokes,
            Err(why) => {
                refused.push(format!("`{keys}` for {action}: {why}"));
                continue;
            }
        };
        let contexts: Vec<Option<&'static str>> = table
            .iter()
            .filter(|(_, bound, _)| *bound == action)
            .map(|(_, _, context)| *context)
            .collect();
        let lettered = |context: &Option<&str>| {
            context.is_some_and(|context| LETTER_CONTEXTS.contains(&context))
        };
        if types(&strokes[0]) && !contexts.iter().all(lettered) {
            refused.push(format!(
                "`{keys}` for {action} would take that key from typing; give it a modifier"
            ));
            continue;
        }
        if let Some((_, _, other)) = taken
            .iter()
            .find(|(held, context, _)| *held == strokes && contexts.contains(context))
        {
            refused.push(format!(
                "`{keys}` is given to both {other} and {action}; {action} keeps its default"
            ));
            continue;
        }
        let clash = table.iter().find(|(spelled, bound, context)| {
            *bound != action
                && *bound != NO_ACTION
                && !contexts.contains(context)
                && *context != Some(BROWSER_SURFACE)
                && !contexts.contains(&Some(BROWSER_SURFACE))
                && (context.is_none() || contexts.contains(&None))
                && parse(spelled, platform).ok().as_ref() == Some(&strokes)
        });
        if let Some((_, other, context)) = clash {
            refused.push(format!(
                "`{keys}` for {action} is {other}'s {}; pick another key, or unbind {other}",
                context.map_or("everywhere".to_string(), |context| format!("in {context}"))
            ));
            continue;
        }
        let mut seen: Vec<Option<&'static str>> = Vec::new();
        table.retain_mut(|(spelled, bound, context)| {
            if *bound != action {
                return true;
            }
            // Two default spellings in one context become one row.
            if seen.contains(context) {
                return false;
            }
            seen.push(*context);
            *spelled = keys.clone();
            true
        });
        taken.extend(
            seen.into_iter()
                .map(|context| (strokes.clone(), context, action)),
        );
    }
    table.retain(|(spelled, bound, context)| {
        let refused_unbound = UNBOUND.iter().any(|(action, _)| action == bound)
            && !taken.iter().any(|(_, _, holder)| holder == bound);
        let strokes = parse(spelled, platform).ok();
        !refused_unbound
            && !taken.iter().any(|(held, held_context, holder)| {
                holder != bound && held_context == context && Some(held) == strokes.as_ref()
            })
    });
    (table, refused)
}

/// A table spelling as keystrokes (a chord is several, space-separated),
/// or why it is not one.
fn parse(keys: &str, platform: Platform) -> Result<Vec<Keystroke>, String> {
    let strokes = keys
        .split_whitespace()
        .map(Keystroke::parse)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    if strokes.is_empty() || strokes.iter().any(|stroke| stroke.key.is_empty()) {
        return Err("no key".into());
    }
    if platform == Platform::Windows && strokes.iter().any(|stroke| stroke.modifiers.platform) {
        return Err("Windows has no cmd key; use ctrl".into());
    }
    Ok(strokes)
}

/// Whether `stroke` types a character in a text field: a character or
/// space, alone or with shift. Bound where a text field may hold the
/// keyboard it would outrank the typing there.
fn types(stroke: &Keystroke) -> bool {
    let modifiers = stroke.modifiers;
    let held = modifiers.control || modifiers.alt || modifiers.platform || modifiers.function;
    !held && (stroke.key.chars().count() == 1 || stroke.key == "space")
}

/// The table this launch bound: the defaults until `install` says
/// otherwise. The shortcuts sheet and every drawn chord read it, so they
/// show the operator's keys.
static ACTIVE: RwLock<Option<Vec<Binding>>> = RwLock::new(None);

/// Make `table` the one `active` answers.
pub fn install(table: Vec<Binding>) {
    *ACTIVE
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(table);
}

/// The bound table on this platform.
pub fn active() -> Vec<Binding> {
    ACTIVE
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
        .unwrap_or_else(|| bindings(PLATFORM))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Windows has no cmd key: a binding spelled cmd-* is dead there.
    #[test]
    fn windows_never_binds_the_cmd_modifier() {
        for (keystroke, action, _) in bindings(Platform::Windows) {
            assert!(!keystroke.contains("cmd"), "{action} bound to {keystroke}");
        }
    }

    #[test]
    fn primary_shortcuts_are_cmd_on_mac_and_ctrl_on_windows() {
        let expected = [
            ("composer::Paste", "v"),
            ("composer::SelectAll", "a"),
            ("composer::Copy", "c"),
            ("composer::Cut", "x"),
            ("composer::Undo", "z"),
            ("composer::Redo", "shift-z"),
            ("cockpit::CopySelection", "c"),
            ("cockpit::CiteSelection", "shift-l"),
            ("cockpit::GoBack", "["),
            ("cockpit::GoForward", "]"),
            ("cockpit::NextThread", "}"),
            ("cockpit::PreviousThread", "{"),
            ("cockpit::NextDecision", "d"),
            ("cockpit::NewThread", "n"),
            // #20: cmd-t is the browser-tab spelling of the same new Thread.
            ("cockpit::NewThread", "t"),
            ("find::Open", "f"),
            // #21: the nav collapses to its rail on both platforms.
            ("cockpit::ToggleNav", "b"),
            ("cockpit::TogglePanel", "alt-b"),
            ("cockpit::ToggleDetails", "shift-b"),
            ("cockpit::OpenSettings", ","),
            ("cockpit::OpenUsage", "shift-u"),
            ("cockpit::NewWorktreeThread", "shift-n"),
            ("palette::Toggle", "k"),
            ("palette::ShowParked", "shift-p"),
            ("cockpit::ToggleChanges", "shift-d"),
            ("cockpit::ToggleFiles", "shift-f"),
            ("cockpit::ToggleTerminal", "j"),
            ("cockpit::ToggleFileTree", "shift-y"),
            ("cockpit::GoToFile", "p"),
            ("cockpit::TextLarger", "="),
            ("cockpit::TextSmaller", "-"),
            ("cockpit::TextReset", "0"),
            ("cockpit::CloseThread", "w"),
            ("cockpit::ReopenThread", "o"),
            ("ferrite::Quit", "q"),
        ];
        let strokes = |platform: Platform| -> Vec<(String, &'static str)> {
            bindings(platform)
                .into_iter()
                .map(|(keystroke, action, _)| (keystroke, action))
                .collect()
        };
        let mac = strokes(Platform::Mac);
        let windows = strokes(Platform::Windows);
        for (action, key) in expected {
            assert!(
                mac.contains(&(format!("cmd-{key}"), action)),
                "mac is missing cmd-{key} for {action}"
            );
            assert!(
                windows.contains(&(format!("ctrl-{key}"), action)),
                "windows is missing ctrl-{key} for {action}"
            );
        }
    }

    /// The two platforms differ in spelling only: same actions, same order,
    /// same key contexts. The Terminal's differ on Windows, where ctrl is
    /// the shell's too.
    #[test]
    fn both_platforms_bind_the_same_actions_in_the_same_contexts() {
        let shape = |platform: Platform| -> Vec<(&'static str, Option<&'static str>)> {
            bindings(platform)
                .into_iter()
                .filter(|(keys, action, context)| {
                    let row = (keys.as_str(), *action);
                    !MAC_ONLY.contains(action)
                        && !MAC_EMACS.contains(&row)
                        && !WINDOWS_HISTORY.contains(&row)
                        && !matches!(*context, Some(TERMINAL | TERMINAL_FIND))
                })
                .map(|(_, action, context)| (action, context))
                .collect()
        };
        assert_eq!(shape(Platform::Mac), shape(Platform::Windows));
    }

    /// On Windows a ctrl key the window binds elsewhere is the shell's in
    /// the Terminal, but for copy, paste and the way out.
    #[test]
    fn the_terminal_leaves_ctrl_keys_to_the_shell_on_windows() {
        let table = bindings(Platform::Windows);
        // A later row wins, in one context or in none.
        let bound = |key: &str| {
            table
                .iter()
                .rev()
                .find(|(keys, _, context)| keys == key && *context == Some(TERMINAL))
                .or_else(|| {
                    table
                        .iter()
                        .rev()
                        .find(|(keys, _, context)| keys == key && context.is_none())
                })
                .map(|(_, action, _)| *action)
        };
        for letter in 'a'..='z' {
            let expected = match letter {
                'c' => "terminal::Copy",
                'v' => "terminal::Paste",
                'j' => "cockpit::ToggleTerminal",
                _ => NO_ACTION,
            };
            assert_eq!(
                bound(&format!("ctrl-{letter}")),
                Some(expected),
                "ctrl-{letter}"
            );
        }
        assert_eq!(bound("ctrl-shift-w"), Some("cockpit::CloseThread"));
        assert_eq!(bound("ctrl-shift-f"), Some("find::Open"));
        for shifted in ["ctrl-shift-w", "ctrl-shift-f"] {
            let find = table.iter().find(|(keys, _, context)| keys == shifted && *context == Some(TERMINAL_FIND));
            assert_eq!(find.map(|(_, action, _)| *action), bound(shifted), "{shifted} in its find bar");
        }
    }

    /// The Files editor moves and edits by every key the Composer does.
    #[test]
    fn the_file_editor_takes_the_composers_caret_keys() {
        for platform in [Platform::Mac, Platform::Windows] {
            let table = bindings(platform);
            for key in ["left", "right", "up", "down", "home", "end", "backspace", "delete"] {
                assert!(
                    table.iter().any(|(keys, _, context)| keys == key && *context == Some(FILE_EDITOR)),
                    "{key} does nothing in an open file"
                );
            }
        }
    }

    /// In a text field ctrl-a, ctrl-e and ctrl-w are the Emacs line keys
    /// on macOS only. Off it ctrl is the primary modifier: ctrl-a selects
    /// all, and ctrl-w closes the Thread, as it does outside a text field.
    #[test]
    fn the_emacs_line_keys_are_macos_only() {
        let in_composer = |platform: Platform, key: &str| -> Vec<&'static str> {
            bindings(platform)
                .into_iter()
                .filter(|(keys, _, context)| keys == key && *context == Some("Composer"))
                .map(|(_, action, _)| action)
                .collect()
        };
        assert_eq!(in_composer(Platform::Mac, "ctrl-a"), ["composer::Home"]);
        assert_eq!(in_composer(Platform::Mac, "ctrl-e"), ["composer::End"]);
        assert_eq!(in_composer(Platform::Mac, "ctrl-w"), ["composer::DeleteWordLeft"]);
        assert_eq!(in_composer(Platform::Windows, "ctrl-a"), ["composer::SelectAll"]);
        assert!(in_composer(Platform::Windows, "ctrl-e").is_empty());
        assert!(in_composer(Platform::Windows, "ctrl-w").is_empty());
    }

    #[test]
    fn close_remains_and_the_group_and_fullscreen_shortcuts_are_absent() {
        let removed = [
            "cockpit::ToggleGroup",
            "cockpit::MoveToGroup",
            "cockpit::RenameGroup",
            "cockpit::MoveGroupUp",
            "cockpit::MoveGroupDown",
            "cockpit::NewGroup",
            "cockpit::ToggleFullscreen",
            "palette::OpenGroups",
        ];
        for platform in [Platform::Mac, Platform::Windows] {
            let actions: Vec<_> = bindings(platform)
                .into_iter()
                .map(|(_, action, _)| action)
                .collect();
            assert!(actions.contains(&"cockpit::CloseThread"));
            assert!(removed.iter().all(|action| !actions.contains(action)));
        }
    }

    /// Tab stays the draft band's chip walk and doubles as the forward L1
    /// disclosure walk; Shift-Tab cycles the permission mode, and stays the
    /// disclosure walk's reverse step only inside that walk.
    #[test]
    fn tab_cycles_the_band_and_shift_tab_cycles_the_mode() {
        for platform in [Platform::Mac, Platform::Windows] {
            let table = bindings(platform);
            assert!(
                table.contains(&("tab".into(), "cockpit::BandCycle", Some(COCKPIT))),
                "{platform:?} is missing tab for cockpit::BandCycle"
            );
            assert!(table.contains(&("shift-tab".into(), "status::CycleMode", Some(COCKPIT))));
            assert!(table.contains(&(
                "shift-tab".into(),
                "cockpit::ToolCyclePrevious",
                Some("ToolDisclosure")
            )));
            assert!(
                !table.contains(&(
                    "shift-tab".into(),
                    "cockpit::ToolCyclePrevious",
                    Some(COCKPIT)
                )),
                "the mode owns shift-tab outside a disclosure walk"
            );
        }
    }

    #[test]
    fn f6_moves_between_areas_and_a_panel_control_roves_with_the_arrows() {
        for platform in [Platform::Mac, Platform::Windows] {
            let table = bindings(platform);
            for row in [
                ("f6", "cockpit::FocusNextArea", None),
                ("shift-f6", "cockpit::FocusPreviousArea", None),
                ("left", "cockpit::PanelControlPrevious", Some(PANEL_CONTROL)),
                ("right", "cockpit::PanelControlNext", Some(PANEL_CONTROL)),
                ("down", "cockpit::PanelControlInto", Some(PANEL_CONTROL)),
                ("home", "cockpit::PanelControlFirst", Some(PANEL_CONTROL)),
                ("end", "cockpit::PanelControlLast", Some(PANEL_CONTROL)),
                ("delete", "cockpit::PanelControlClose", Some(PANEL_CONTROL)),
                ("shift-f10", "cockpit::PanelControlMenu", Some(PANEL_CONTROL)),
                ("tab", "cockpit::FocusNextArea", Some(PANEL_CONTROL)),
                ("shift-tab", "cockpit::FocusPreviousArea", Some(PANEL_CONTROL)),
                ("enter", "zed::NoAction", Some(PANEL_CONTROL)),
            ] {
                assert!(
                    table.contains(&(row.0.into(), row.1, row.2)),
                    "{platform:?} is missing {row:?}"
                );
            }
        }
    }

    /// The position of the first row binding `key` to `action`.
    fn at(
        table: &[(String, &'static str, Option<&'static str>)],
        key: &str,
        action: &str,
    ) -> usize {
        table
            .iter()
            .position(|(keys, bound, _)| keys == key && *bound == action)
            .unwrap_or_else(|| panic!("{key} → {action} is not in the table"))
    }

    /// A Decision row's keys live under an empty Composer line only, and
    /// sit after the Composer rows they shadow, so gpui's same-depth
    /// tie-break hands them ↑↓ past history and the row walk. The
    /// ComposerMenu rows stay later still. The number keys answer by number in the Decision
    /// context.
    /// Enter sends and Escape interrupts in the Cockpit's own context,
    /// never in none: a binding with none ranks as deep as the deepest and
    /// would take both keys from every float, menu, popover and dialog.
    #[test]
    fn the_root_context_carries_a_popup_beside_ferrite() {
        assert_eq!(root_context(false), "Ferrite");
        assert_eq!(root_context(true), "Ferrite Popup");
        for stands_down in [COCKPIT, NO_TEXT_FIELD] {
            assert!(stands_down.ends_with("!Popup"), "{stands_down}");
        }
    }

    #[test]
    fn enter_and_escape_are_the_cockpits_own() {
        for platform in [Platform::Mac, Platform::Windows] {
            let table = bindings(platform);
            assert!(table.contains(&("enter".into(), "cockpit::Submit", Some(COCKPIT))));
            assert!(table.contains(&("escape".into(), "cockpit::Interrupt", Some(COCKPIT))));
            for key in ["enter", "escape"] {
                assert!(
                    !table
                        .iter()
                        .any(|(keys, _, context)| keys == key && context.is_none()),
                    "{platform:?} binds a bare {key}"
                );
            }
        }
    }

    #[test]
    fn decision_keys_win_on_an_empty_line_and_numbers_pick() {
        for platform in [Platform::Mac, Platform::Windows] {
            let table = bindings(platform);
            for (key, action) in [
                ("up", "decision::SelectPrevious"),
                ("down", "decision::SelectNext"),
                ("enter", "decision::Confirm"),
                ("escape", "decision::Dismiss"),
                ("tab", "decision::Amend"),
            ] {
                assert!(
                    table.contains(&(key.into(), action, Some("Decision > ComposerEmpty"))),
                    "{platform:?} is missing {key} for {action}"
                );
            }
            assert!(
                at(&table, "up", "cockpit::HistoryOlder")
                    < at(&table, "up", "decision::SelectPrevious")
            );
            assert!(
                at(&table, "up", "composer::Up") < at(&table, "up", "decision::SelectPrevious")
            );
            assert!(
                at(&table, "down", "composer::Down") < at(&table, "down", "decision::SelectNext")
            );
            assert!(
                at(&table, "up", "decision::SelectPrevious")
                    < at(&table, "up", "cockpit::MenuPrevious")
            );
            for (key, action) in [
                ("1", "cockpit::PickOption1"),
                ("2", "cockpit::PickOption2"),
                ("3", "cockpit::PickOption3"),
            ] {
                assert!(table.contains(&(key.into(), action, Some("Decision"))));
            }
            for (key, action) in [
                ("y", "cockpit::Allow"),
                ("n", "cockpit::Deny"),
                ("a", "cockpit::Always"),
            ] {
                assert!(
                    !table.contains(&(key.into(), action, Some("Decision"))),
                    "{key} types under a Decision"
                );
                assert!(table.contains(&(key.into(), action, Some(SUBAGENT_DECISION))));
            }
        }
    }

    /// Every float's keys sit in its own context; `?` opens the shortcuts sheet only where no text is
    /// being typed; ⌘⌫ parks from an empty line or with no text field.
    #[test]
    fn the_floats_have_their_keys() {
        for platform in [Platform::Mac, Platform::Windows] {
            let table = bindings(platform);
            for (key, action, context) in [
                ("up", "palette::SelectPrevious", "Palette"),
                ("down", "palette::SelectNext", "Palette"),
                ("enter", "palette::Confirm", "Palette"),
                ("tab", "palette::SelectNext", "Palette"),
                ("escape", "palette::Dismiss", "Palette"),
                ("home", "nav::SelectFirst", "NavTree"),
                ("end", "nav::SelectLast", "NavTree"),
                ("menu", "nav::OpenMenu", "NavTree"),
                ("shift-f10", "nav::OpenMenu", "NavTree"),
                ("up", "model_picker::Up", "ModelPicker"),
                ("down", "model_picker::Down", "ModelPicker"),
                ("enter", "model_picker::Confirm", "ModelPicker"),
                ("escape", "model_picker::Dismiss", "ModelPicker"),
                ("left", "model_picker::Left", "ModelPicker"),
                ("right", "model_picker::Right", "ModelPicker"),
                ("up", "shortcuts::ScrollUp", "Shortcuts"),
                ("down", "shortcuts::ScrollDown", "Shortcuts"),
                ("escape", "shortcuts::Dismiss", "Shortcuts"),
                ("enter", NO_ACTION, "Shortcuts"),
                ("?", "shortcuts::Toggle", "ComposerEmpty"),
            ] {
                assert!(
                    table.contains(&(key.into(), action, Some(context))),
                    "{platform:?} is missing {key} for {action} in {context}"
                );
            }
            assert!(
                table.iter().all(|(key, action, _)| {
                    *action != "cockpit::CloseThread" || !key.contains("backspace")
                }),
                "text deletion must never park a thread"
            );
        }
    }

    /// #23: the Composer menus' keys exist on both platforms, only inside
    /// the ComposerMenu key context — a bare arrow key must never steal
    /// from anything else.
    #[test]
    fn the_composer_menu_keys_are_scoped_to_its_context_on_both_platforms() {
        for platform in [Platform::Mac, Platform::Windows] {
            let table = bindings(platform);
            for (key, action) in [
                ("up", "cockpit::MenuPrevious"),
                ("down", "cockpit::MenuNext"),
                ("enter", "cockpit::MenuPick"),
                ("escape", "cockpit::MenuDismiss"),
            ] {
                assert!(
                    table.contains(&(key.into(), action, Some("ComposerMenu"))),
                    "{platform:?} is missing {key} for {action} in ComposerMenu"
                );
            }
            assert!(table.contains(&(
                "enter".into(),
                "cockpit::ToggleTool",
                Some("ToolDisclosure")
            )));
            assert!(table.contains(&(
                "space".into(),
                "cockpit::ToggleTool",
                Some("ToolDisclosure")
            )));
            assert!(table.contains(&(
                "backspace".into(),
                "cockpit::StopAgent",
                Some("ToolDisclosure")
            )));
        }
    }

    #[test]
    fn prompt_history_arrows_are_scoped_and_menu_arrows_stay_later() {
        for platform in [Platform::Mac, Platform::Windows] {
            let table = bindings(platform);
            for (key, action) in [
                ("up", "cockpit::HistoryOlder"),
                ("down", "cockpit::HistoryNewer"),
            ] {
                assert!(
                    table.contains(&(key.into(), action, Some("ComposerHistory"))),
                    "{platform:?} is missing {key} for {action}"
                );
            }
            let history = table
                .iter()
                .position(|(_, action, _)| *action == "cockpit::HistoryOlder")
                .unwrap();
            let menu = table
                .iter()
                .position(|(_, action, _)| *action == "cockpit::MenuPrevious")
                .unwrap();
            assert!(history < menu, "menu arrows must retain precedence");
        }
    }

    /// The Composer's own row walk sits between history and the menu:
    /// the menu still owns the arrows while it is up, and a row step that
    /// propagates from the first or last row reaches history next.
    #[test]
    fn row_arrows_sit_between_history_and_the_menu() {
        for platform in [Platform::Mac, Platform::Windows] {
            let table = bindings(platform);
            let at = |wanted: &str| {
                table
                    .iter()
                    .position(|(_, action, _)| *action == wanted)
                    .unwrap_or_else(|| panic!("{wanted} is not in the table"))
            };
            for (key, action) in [("up", "composer::Up"), ("down", "composer::Down")] {
                assert!(
                    table.contains(&(key.into(), action, Some("Composer"))),
                    "{platform:?} is missing {key} for {action}"
                );
            }
            assert!(at("cockpit::HistoryOlder") < at("composer::Up"));
            assert!(at("composer::Up") < at("cockpit::MenuPrevious"));
            assert!(at("cockpit::HistoryNewer") < at("composer::Down"));
            assert!(at("composer::Down") < at("cockpit::MenuNext"));
            assert!(table.contains(&("shift-enter".into(), "composer::Newline", Some("Composer"))));
        }
    }

    /// The word grammar follows each platform's own text fields: alt on
    /// macOS, ctrl on Windows; the line halves are cmd on macOS.
    #[test]
    fn word_editing_follows_each_platforms_text_field_grammar() {
        let table = bindings(Platform::Mac);
        for (key, action) in [
            ("alt-backspace", "composer::DeleteWordLeft"),
            ("alt-delete", "composer::DeleteWordRight"),
            ("cmd-backspace", "composer::DeleteToStart"),
            ("cmd-delete", "composer::DeleteToEnd"),
            ("alt-left", "composer::WordLeft"),
            ("alt-right", "composer::WordRight"),
            ("cmd-left", "composer::Home"),
            ("cmd-right", "composer::End"),
            ("shift-alt-left", "composer::SelectWordLeft"),
            ("shift-cmd-right", "composer::SelectEnd"),
            ("shift-left", "composer::SelectLeft"),
        ] {
            assert!(
                table.contains(&(key.into(), action, Some("Composer"))),
                "mac is missing {key} for {action}"
            );
        }
        let table = bindings(Platform::Windows);
        for (key, action) in [
            ("ctrl-backspace", "composer::DeleteWordLeft"),
            ("ctrl-delete", "composer::DeleteWordRight"),
            ("ctrl-left", "composer::WordLeft"),
            ("ctrl-right", "composer::WordRight"),
            ("shift-ctrl-left", "composer::SelectWordLeft"),
        ] {
            assert!(
                table.contains(&(key.into(), action, Some("Composer"))),
                "windows is missing {key} for {action}"
            );
        }
    }

    /// The Review slot's keys live in its own context — never while its
    /// comment or search field takes text.
    #[test]
    fn the_review_keys_are_scoped_to_the_slot_and_its_fields() {
        for platform in [Platform::Mac, Platform::Windows] {
            let table = bindings(platform);
            for (key, action) in [
                ("up", "review::Previous"),
                ("shift-down", "review::ExtendNext"),
                ("c", "review::Comment"),
                ("backspace", "review::Uncomment"),
                ("tab", "review::NextScope"),
                ("r", "review::Reread"),
                ("/", "review::Search"),
                ("m", "review::ToggleMarkdown"),
                ("p", "review::ShowPullRequest"),
                ("a", "review::AllFiles"),
                ("shift-b", "review::PickBase"),
                ("escape", "review::Close"),
            ] {
                assert!(
                    table.contains(&(key.into(), action, Some("Review && !Composer"))),
                    "{platform:?} is missing {key} for {action}"
                );
            }
            assert!(table.contains(&(
                "escape".into(),
                "review::CancelComment",
                Some("ReviewComment")
            )));
        }
    }

    /// A keystroke gpui cannot parse would panic at startup on one platform
    /// only; parse is pure, so both spellings are checked from here.
    #[test]
    fn every_keystroke_in_the_table_parses() {
        for platform in [Platform::Mac, Platform::Windows] {
            for (keystroke, action, _) in bindings(platform) {
                if let Err(e) = Keystroke::parse(&keystroke) {
                    panic!("{action} ({platform:?}): {e:?}");
                }
            }
        }
    }

    fn user_keys(pairs: &[(&str, Option<&str>)]) -> BTreeMap<String, Option<String>> {
        pairs
            .iter()
            .map(|(action, keys)| (action.to_string(), keys.map(str::to_string)))
            .collect()
    }

    /// A key replaces every default spelling of its action in place, in
    /// each context it acts in; `null` unbinds; the rest stay as they were.
    #[test]
    fn the_operators_keys_replace_and_unbind_in_place() {
        let defaults = bindings(Platform::Mac);
        let (table, refused) = with_user_keys(
            Platform::Mac,
            &user_keys(&[
                ("cockpit::NewThread", Some("cmd-shift-t")),
                ("cockpit::Allow", Some("shift-y")),
                ("cockpit::ToggleNav", None),
            ]),
        );
        assert!(refused.is_empty(), "{refused:?}");
        let rows = |action: &str| -> Vec<(String, Option<&'static str>)> {
            table
                .iter()
                .filter(|(_, bound, _)| *bound == action)
                .map(|(keys, _, context)| (keys.clone(), *context))
                .collect()
        };
        assert_eq!(
            rows("cockpit::NewThread"),
            [("cmd-shift-t".to_string(), None)],
            "cmd-n and cmd-t become the one key"
        );
        assert_eq!(
            rows("cockpit::Allow"),
            [("shift-y".to_string(), Some(SUBAGENT_DECISION))]
        );
        assert!(rows("cockpit::ToggleNav").is_empty());
        assert_eq!(
            at(&table, "shift-y", "cockpit::Allow"),
            at(&defaults, "y", "cockpit::Allow"),
            "the row keeps its place"
        );
        let actions = |table: &[Binding]| table.len();
        assert_eq!(
            actions(&table),
            actions(&defaults) - 2,
            "one NewThread row, no ToggleNav"
        );
    }

    /// The operator's key is theirs: another action's default on the same
    /// keystroke in the same context gives it up, however it is spelled.
    #[test]
    fn a_users_key_takes_it_from_a_default() {
        let (table, refused) = with_user_keys(
            Platform::Mac,
            &user_keys(&[("cockpit::ToggleNav", Some("shift-cmd-k"))]),
        );
        assert!(refused.is_empty());
        assert!(table.contains(&("shift-cmd-k".into(), "cockpit::ToggleNav", None)));
        let (table, _) = with_user_keys(
            Platform::Mac,
            &user_keys(&[("cockpit::ToggleNav", Some("cmd-k"))]),
        );
        assert!(table.contains(&("cmd-k".into(), "cockpit::ToggleNav", None)));
        assert!(
            !table
                .iter()
                .any(|(_, action, _)| *action == "palette::Toggle"),
            "the palette gave cmd-k up"
        );
    }

    /// The Browser's own keys act only in it, so a key given to an action
    /// everywhere may be one of them.
    #[test]
    fn a_users_key_may_be_one_of_the_browsers() {
        for keys in ["cmd-r", "cmd-l"] {
            let (table, refused) = with_user_keys(
                Platform::Mac,
                &user_keys(&[("cockpit::ToggleNav", Some(keys))]),
            );
            assert_eq!(refused, Vec::<String>::new());
            assert!(table.contains(&(keys.into(), "cockpit::ToggleNav", None)));
            assert!(table
                .iter()
                .any(|(bound, _, context)| bound == keys && *context == Some(BROWSER_SURFACE)));
        }
    }

    /// A key another action holds where one of the two acts everywhere is
    /// refused, naming that action: one would shadow the other. Unbinding
    /// the other frees the key, whatever the order of the entries.
    #[test]
    fn a_key_held_in_another_context_is_refused_until_unbound() {
        let (table, refused) = with_user_keys(
            Platform::Mac,
            &user_keys(&[
                ("cockpit::ToggleNav", Some("cmd-a")),
                ("palette::SelectNext", Some("cmd-]")),
            ]),
        );
        assert_eq!(
            refused,
            [
                "`cmd-a` for cockpit::ToggleNav is composer::SelectAll's in Composer; \
                 pick another key, or unbind composer::SelectAll",
                "`cmd-]` for palette::SelectNext is cockpit::GoForward's everywhere; \
                 pick another key, or unbind cockpit::GoForward",
            ]
        );
        assert!(table.contains(&("cmd-b".into(), "cockpit::ToggleNav", None)));
        assert!(table.contains(&("cmd-a".into(), "composer::SelectAll", Some("Composer"))));
        let (table, refused) = with_user_keys(
            Platform::Mac,
            &user_keys(&[
                ("cockpit::ToggleNav", Some("cmd-a")),
                ("composer::SelectAll", None),
                ("terminal::SelectAll", None),
            ]),
        );
        assert!(refused.is_empty(), "{refused:?}");
        assert!(table.contains(&("cmd-a".into(), "cockpit::ToggleNav", None)));
    }

    /// A plain key may go only to an action that acts where no text field
    /// holds the keyboard; anywhere a field may, it would eat the letter.
    #[test]
    fn a_typing_key_goes_only_where_nothing_is_typed() {
        let (table, refused) = with_user_keys(
            Platform::Mac,
            &user_keys(&[
                ("composer::Home", Some("j")),
                ("shortcuts::ScrollDown", Some("j")),
                ("palette::SelectNext", Some("shift-j")),
                ("cockpit::Allow", Some("o")),
                ("review::Reread", Some("g")),
            ]),
        );
        assert_eq!(refused.len(), 3, "{refused:?}");
        for action in [
            "composer::Home",
            "shortcuts::ScrollDown",
            "palette::SelectNext",
        ] {
            assert!(refused
                .iter()
                .any(|refusal| refusal.contains(&format!("for {action} would take that key"))));
        }
        assert!(table.contains(&("o".into(), "cockpit::Allow", Some(SUBAGENT_DECISION))));
        assert!(table.contains(&("g".into(), "review::Reread", Some(REVIEW))));
    }

    /// Each refusal says which entry and why, and leaves that action on
    /// its defaults.
    #[test]
    fn bad_keys_are_refused_with_a_reason() {
        let (table, refused) = with_user_keys(
            Platform::Windows,
            &user_keys(&[
                ("cockpit::Nothing", Some("ctrl-j")),
                ("cockpit::NextThread", Some("ctrl-j-k")),
                ("cockpit::PreviousThread", Some("cmd-j")),
                ("cockpit::TextLarger", Some("ctrl-j")),
                ("cockpit::TextSmaller", Some("ctrl-j")),
                ("cockpit::ToggleNav", Some("j")),
                ("cockpit::ToggleNotifications", Some("shift-space")),
            ]),
        );
        assert_eq!(refused.len(), 6, "{refused:?}");
        let says = |words: &str| refused.iter().any(|refusal| refusal.contains(words));
        assert!(says("`cockpit::Nothing` is not an action"));
        assert!(says("`ctrl-j-k` for cockpit::NextThread"));
        assert!(says(
            "`cmd-j` for cockpit::PreviousThread: Windows has no cmd key"
        ));
        assert!(says("both cockpit::TextLarger and cockpit::TextSmaller"));
        assert!(says(
            "`j` for cockpit::ToggleNav would take that key from typing"
        ));
        assert!(says(
            "`shift-space` for cockpit::ToggleNotifications would take"
        ));
        assert!(table.contains(&("ctrl-}".into(), "cockpit::NextThread", None)));
        assert!(table.contains(&("ctrl-{".into(), "cockpit::PreviousThread", None)));
        assert!(table.contains(&("ctrl-j".into(), "cockpit::TextLarger", None)));
        assert!(table.contains(&("ctrl--".into(), "cockpit::TextSmaller", None)));
    }

    /// With no keys of the operator's the table is the defaults.
    /// The PR actions have no default key; the operator's key binds each
    /// everywhere, and a refused one leaves no row behind.
    #[test]
    fn an_action_with_no_default_takes_the_operators_key() {
        let (defaults, _) = with_user_keys(Platform::Mac, &BTreeMap::new());
        for (action, _) in UNBOUND {
            assert!(defaults.iter().all(|(_, bound, _)| *bound != action));
        }
        let (table, refused) = with_user_keys(
            Platform::Mac,
            &user_keys(&[
                ("cockpit::RefreshPrStatus", Some("cmd-shift-r")),
                ("cockpit::OpenPrInBrowser", Some("o")),
            ]),
        );
        assert!(table.contains(&("cmd-shift-r".into(), "cockpit::RefreshPrStatus", None)));
        assert!(table
            .iter()
            .all(|(_, action, _)| *action != "cockpit::OpenPrInBrowser"));
        assert_eq!(refused.len(), 1, "{refused:?}");
        assert!(refused[0].contains("would take that key from typing"));
    }

    /// ⌘↑ ⌘↓ go to the ends of the transcript, but not while the embedded
    /// browser holds the keyboard: the page owns its caret and scroll keys,
    /// so the later `Browser` row stands them down.
    #[test]
    fn the_end_chords_stand_down_for_the_browser() {
        for platform in [Platform::Mac, Platform::Windows] {
            let table = bindings(platform);
            for (suffix, action) in [
                ("-up", "cockpit::TranscriptTop"),
                ("-down", "cockpit::TranscriptBottom"),
            ] {
                let at = |wanted: &str, context: &str| {
                    table.iter().position(|(key, act, ctx)| {
                        key.ends_with(suffix) && *act == wanted && *ctx == Some(context)
                    })
                };
                let go = at(action, NO_TEXT_FIELD).expect("the chord goes to an end");
                let stand_down = at(NO_ACTION, BROWSER).expect("the browser row exists");
                assert!(stand_down > go, "{platform:?} {suffix}: the stand-down binds later");
            }
        }
    }

    #[test]
    fn no_user_keys_is_the_defaults() {
        for platform in [Platform::Mac, Platform::Windows] {
            let (table, refused) = with_user_keys(platform, &BTreeMap::new());
            assert_eq!(table, bindings(platform));
            assert!(refused.is_empty());
        }
    }
}
