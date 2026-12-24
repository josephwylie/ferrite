//! The context menu (theme WP-E, `menu`): what a right-click, a row's `⋯`
//! or a title's ▾ offers for a Thread, a Pane, a Project, the
//! Parked view, a Review line, a prompt's Rewind, a page or the lightbox's
//! picture — the rows each
//! target offers (`context_rows`), their one-letter keys, a destructive
//! row's arming, a parent row's submenu beside it (`Submenu`), and the
//! verbs the rows run (`run_menu_verb`).

use super::menu_button::Edge;
use super::*;
use ferrite_pane::link_target::{thread_link, Open};
use ferrite_core::spawn::NoConsoleWindow;

/// What a right-click was on.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum MenuTarget {
    /// A nav row.
    Thread(ThreadKey),
    /// A nav row's Snooze button: the reminder choices directly.
    Snooze(ThreadKey),
    /// A Pane — the same Thread, but the rename opens in the head.
    Pane(ThreadKey),
    /// The view head's title: the prototype's title menu, the Thread's own
    /// acts, the rename in the head.
    Title(ThreadKey),
    /// The Parked shelf's header at the foot of the nav.
    Parked,
    /// The search row's Filter button: a Project to filter by.
    NavFilter,
    /// The search row's Factory button: a Project's board to open.
    NavFactory,
    /// A diff line in the Review beside the Thread's Pane (ADR 0021).
    Review {
        thread: ThreadKey,
        line: usize,
    },
    /// A sent prompt's Rewind (the palette's `Rewind to last message`):
    /// how much of it to take back.
    Prompt {
        thread: ThreadKey,
        block: ferrite_core::transcript::BlockId,
    },
    /// The page a Pane's preview shows: its title's menu.
    Page(PaneIdentity),
    /// A Files tree row (the path is the Files state's `pressed`).
    File(ThreadKey),
    /// The Files pane's `⋯`.
    FilesMore(ThreadKey),
    /// The Changes scope picker: the scopes and the view's verbs.
    ChangesScope(ferrite_tools::changes::Diff),
    /// The Changes toolbar's base: the branches to compare against.
    ChangesBase(ferrite_tools::changes::Diff),
    /// The terminal's right-click: its verbs and its settings.
    Terminal(ThreadKey),
    /// The Panel head's `+`: every Surface the Thread's Panel can open.
    SurfaceMenu(ThreadKey),
    /// A Panel tab's right-click, by its place in the strip.
    SurfaceTab { thread: ThreadKey, at: usize },
    /// The pull request Surface's Merge: a row for each method.
    PrMerge(ferrite_core::pull_request::PrTarget),
    /// The pull request Surface's `⋯`.
    PrMore(ferrite_core::pull_request::PrTarget),
    /// The nav card's PR badge: the PR's own doors, not the Thread's.
    PrLink(ThreadKey),
    /// A Factory picker (#221): its rows are the Factory view's `picks`.
    Factory,
    /// The Thread's web page, right-clicked or its row's `⋯` pressed.
    BrowserPage(ThreadKey),
    Details(ThreadKey),
    /// A right-click on the lightbox's picture (`lightbox_rows`).
    Lightbox,
}

impl MenuTarget {
    /// The least width of its rows where the prototype draws the menu at
    /// its own (its `.pop`'s content): the snooze menu's; the title's, which
    /// a nav row's menu (the same Thread's) shares; the `+`'s. A row longer
    /// than that widens the menu rather than cutting.
    fn rows_w(&self) -> Option<f32> {
        match self {
            MenuTarget::Snooze(_) => Some(ferrite_ui::theme::MENU_ROWS_W),
            MenuTarget::Thread(_) | MenuTarget::Pane(_) | MenuTarget::Title(_) => {
                Some(ferrite_ui::theme::TITLE_MENU_ROWS_W)
            }
            MenuTarget::SurfaceMenu(_) => Some(ferrite_ui::theme::PLUS_MENU_ROWS_W),
            _ => None,
        }
    }

    /// How far under its button the menu drops: the prototype's pops in
    /// the content card 6, those over the sidebar (the snooze menu, a
    /// row's menu) 4.
    fn drop_gap(&self) -> f32 {
        match self {
            MenuTarget::Snooze(_) | MenuTarget::Thread(_) => ferrite_ui::theme::S2,
            _ => ferrite_ui::theme::S3,
        }
    }
}

/// One thing a context-menu row does.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum MenuVerb {
    Rename,
    /// A new Thread holding all of this one's conversation.
    Fork,
    Snooze(ferrite_core::snooze::Preset),
    SnoozeCustom,
    Wake,
    /// List the Thread under the nav's `Pinned`, or no longer.
    Pin,
    Unpin,
    Focus,
    /// Unfold or fold the Parked section.
    ToggleParked,
    /// Delete every Thread the Parked section lists — exactly those rows,
    /// so what the menu erases is what the operator can see.
    DeleteAllParked,
    /// Park the Thread in one act, on screen or not (`Cockpit::park_thread`),
    /// the same as cmd-w.
    Park,
    /// The transcript menu's own verbs: what is highlighted (in the
    /// Review, the pick), or all of it.
    CopySelection,
    CopyTranscript,
    /// The Review's own verbs: comment on the pick, read the line's file.
    Comment,
    OpenAtLine,
    NewThread,
    Reveal,
    CopyPath,
    /// The Thread's PR: ask `gh` again now, or open it in the browser.
    RefreshPr,
    OpenPr,
    Delete,
    /// Back to before the prompt (`MenuTarget::Prompt`): the conversation
    /// alone, or its files too.
    Rewind,
    RewindCode,
    /// A page's own verbs: read its file again, open it in the browser.
    Reload,
    OpenInBrowser,
    /// A parent row: its submenu opens beside it, under the pointer or on
    /// a press.
    Submenu(Submenu),
    /// The Thread's checkout in a Terminal window (`Open in › Terminal`).
    OpenTerminal,
    /// Claude's `Mark as unread` (`Notifications::mark_unread`).
    MarkUnread,
    /// A Files verb (`tools::FilesVerb`).
    Files(tools::FilesVerb),
    /// A Changes verb (`ferrite_tools::changes::Verb`).
    Changes(ferrite_tools::changes::Verb),
    /// A Terminal verb (`ferrite_tools::terminal::Verb`).
    Terminal(ferrite_tools::terminal::Verb),
    /// A web page verb (`browser::page_menu::PageVerb`).
    Browser(super::browser::PageVerb),
    /// The Thread's id in the form the CLI takes (`thread_link`).
    CopyLink,
    /// A `+` menu row: its Surface opens in the Panel.
    OpenSurface(panel::Opener),
    /// A Panel tab's closes.
    CloseSurface,
    CloseOtherSurfaces,
    CloseSurfacesRight,
    CloseAllSurfaces,
    /// A Panel tab's menu: the Panel maximized, or back to its width.
    TogglePanelMaximized,
    FilterProject(Option<ProjectKey>),
    OpenFactory(ProjectKey),
    /// A pull request Surface's row.
    Pr(ferrite_prs::pull_request::PrAction),
    /// A PR link's rows (`MenuTarget::PrLink`): open it by a door, copy
    /// its forge address, or watch it for changes (`true`) or stop.
    PrOpen(Open),
    PrCopy,
    PrWatch(bool),
    /// The Factory picker's row at this index.
    Factory(usize),
    DetailsItem(ferrite_core::settings::ContextCardItem),
    DetailsReset,
    /// The lightbox's rows: a copy of its image where the operator
    /// chooses, the image in its own app, a zoom level in percent (`None`
    /// the fit).
    SaveCopy,
    OpenOriginal,
    Zoom(Option<u16>),
}

/// A Files menu's rows as the window's: its verbs and submenus, and
/// `Show in` the file manager the window's own `Reveal`.
fn files_rows(rows: Vec<Option<(menu::Item, ferrite_tools::files::Row)>>) -> Vec<Option<(menu::Item, MenuVerb)>> {
    use ferrite_tools::files::Row;
    rows.into_iter()
        .map(|row| {
            row.map(|(item, row)| match row {
                Row::Verb(verb) => (item, MenuVerb::Files(verb)),
                Row::Sub(sub) => (item, MenuVerb::Submenu(Submenu::Files(sub))),
                Row::Reveal => (item, MenuVerb::Reveal),
            })
        })
        .collect()
}

/// A parent row's submenu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Submenu {
    /// Where the Thread's checkout opens: the file manager, a Terminal.
    OpenIn,
    Snooze,
    /// The Files menus' parent rows: `Copy ›` and `Tab size ›`.
    Files(tools::FilesSub),
    /// `Compare against ›`.
    Changes(ferrite_tools::changes::Sub),
    /// `Cursor style ›` and `Scrollback ›`.
    Terminal(ferrite_tools::terminal::Sub),
}

/// The context menu up on screen.
#[derive(Clone)]
pub(super) struct ContextMenu {
    pub(super) target: MenuTarget,
    pub(super) at: Point<Pixels>,
    /// The menu's corner at `at`: its top left at the pointer, the corner
    /// on its button's edge under a button (`open_context_menu_below`).
    pub(super) corner: gpui::Anchor,
    /// Opened under a button: `at` is `S2` over the button and
    /// this drops the menu to the same gap under it. Where the window has
    /// less room below than the menu needs, the menu scrolls there, or
    /// hangs over the button where even two rows would not fit (see
    /// `context_menu_element`). None at the pointer.
    pub(super) drop: Option<Pixels>,
    pub(super) rows: Vec<Option<(menu::Item, MenuVerb)>>,
    /// Opened from its own button (`menu_button::Door`): a press there is
    /// the button's, which shuts it.
    pub(super) from_door: bool,
    /// The destructive row pressed once, waiting for its confirmation.
    pub(super) armed: Option<usize>,
    /// The submenu open beside its parent row: that row's index and the
    /// submenu's rows.
    pub(super) sub: Option<(usize, Vec<(menu::Item, MenuVerb)>)>,
    /// Where the keyboard's cursor stands: on a picker's choice from the
    /// start, filled as the prototype's chosen row; else none until a key
    /// moves it.
    pub(super) cursor: MenuCursor,
}

/// The row the keyboard would press: in the menu, or in the submenu open
/// beside it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum MenuCursor {
    Idle,
    Row(usize),
    SubRow(usize),
}

/// What heads the text of only the latest part of a conversation.
const PARTIAL_HISTORY: &str =
    "[Earlier messages are not included: this view keeps only the latest.]";

/// What this window has of `open`'s conversation as text, and whether that is
/// all of it.
fn text_here(open: &ferrite_client::cockpit::ThreadView) -> (String, bool) {
    let main = open.activity().main();
    (plain_text(main.transcript().blocks()), open.history_loaded() && main.is_whole())
}

/// The latest of `open`'s conversation as text, which says so where there is
/// more.
pub(super) fn latest_text(open: &ferrite_client::cockpit::ThreadView) -> String {
    match text_here(open) {
        (text, true) => text,
        (text, false) if text.is_empty() => text,
        (text, false) => format!("{PARTIAL_HISTORY}\n\n{text}"),
    }
}

/// The key the open submenu records its bounds under: a press there is
/// the menu's, though it lies outside the menu.
pub(super) const SUBMENU: &str = "context-submenu";

impl CockpitView {
    /// `thread`'s conversation to the clipboard. Where this window has less than
    /// all of it, the whole of it is asked of the Thread's Server, which
    /// replays its log, on this computer and on a Machine alike. When that
    /// read fails, the part here is copied and says it is partial; a Server
    /// too old to replay it is named, to update.
    pub(super) fn copy_transcript(&mut self, thread: ThreadKey, cx: &mut Context<Self>) {
        let Some(open) = self.cockpit.read(cx).thread(thread) else {
            return;
        };
        let (kept, whole) = text_here(&open);
        if whole {
            if !kept.is_empty() {
                cx.write_to_clipboard(ClipboardItem::new_string(kept));
            }
            return;
        }
        let place = self.place_of(thread.machine(), cx);
        let whole = self.cockpit.update(cx, |cockpit, _| cockpit.read_transcript(thread));
        self.when_answered(
            whole,
            move |_, whole, cx| {
                let text = match whole {
                    Ok(text) if !text.is_empty() => text,
                    Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {
                        let update = super::machines::said(&error, &place);
                        format!("[Earlier messages are not included: {update} to copy them.]\n\n{kept}")
                    }
                    _ => format!("{PARTIAL_HISTORY}\n\n{kept}"),
                };
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            },
            cx,
        );
    }

    /// Summon the context menu for `target` at the pointer, in place of
    /// whatever popup was up (`show_popup`).
    pub(super) fn open_context_menu(
        &mut self,
        target: MenuTarget,
        at: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.open_context_menu_at(target, at, gpui::Anchor::TopLeft, None, cx);
    }

    /// The menu ⇧F10 opens under a row, as Claude's `⋯` does: under it,
    /// its right edge on the row's.
    pub(super) fn open_context_menu_under(
        &mut self,
        target: MenuTarget,
        row: gpui::Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.open_context_menu_below(target, row, Edge::Right, false, cx);
    }

    /// The menu under `button`, its `edge` on the button's matching edge,
    /// `S2` below it, scrolling where the window has less room
    /// below than its rows need and over the button where it has room for
    /// less than two.
    pub(super) fn open_context_menu_below(
        &mut self,
        target: MenuTarget,
        button: gpui::Bounds<Pixels>,
        edge: Edge,
        from_door: bool,
        cx: &mut Context<Self>,
    ) {
        let gap = px(target.drop_gap());
        let (x, corner) = match edge {
            Edge::Left => (button.left(), gpui::Anchor::TopLeft),
            Edge::Right => (button.right(), gpui::Anchor::TopRight),
        };
        let at = gpui::point(x, button.top() - gap);
        let drop = button.size.height + gap * 2.;
        self.show_context_menu(target, at, corner, Some(drop), from_door, cx);
    }

    pub(super) fn open_context_menu_at(
        &mut self,
        target: MenuTarget,
        at: Point<Pixels>,
        corner: gpui::Anchor,
        drop: Option<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.show_context_menu(target, at, corner, drop, false, cx);
    }

    fn show_context_menu(
        &mut self,
        target: MenuTarget,
        at: Point<Pixels>,
        corner: gpui::Anchor,
        drop: Option<Pixels>,
        from_door: bool,
        cx: &mut Context<Self>,
    ) {
        let rows = self.context_rows(target, cx);
        let cursor = chosen_row(&rows).map_or(MenuCursor::Idle, MenuCursor::Row);
        self.show_popup(
            Popup::ContextMenu(ContextMenu {
                target,
                at,
                corner,
                drop,
                rows,
                from_door,
                armed: None,
                sub: None,
                cursor,
            }),
            cx,
        );
    }

    /// The rows a target offers. `None` is a gap between groups of rows.
    pub(super) fn context_rows(
        &self,
        target: MenuTarget,
        cx: &gpui::App,
    ) -> Vec<Option<(menu::Item, MenuVerb)>> {
        use ferrite_ui::components::bound_chord;
        let mut rows: Vec<Option<(menu::Item, MenuVerb)>> = Vec::new();
        match target {
            // The nav row: where a Thread lives in the roster — open it,
            // park it, delete it.
            MenuTarget::Thread(key) => self.thread_rows(key, &mut rows, cx),
            // The title: Rename, Pin, Snooze, Park thread, Fork, as the
            // prototype's title menu lists them.
            MenuTarget::Title(key) => {
                rows.push(Some((menu::Item::new("Rename"), MenuVerb::Rename)));
                rows.push(Some(if self.pins(cx).contains(&key) {
                    (menu::Item::new("Unpin"), MenuVerb::Unpin)
                } else {
                    (menu::Item::new("Pin"), MenuVerb::Pin)
                }));
                rows.push(Some((menu::Item::new("Snooze"), MenuVerb::Submenu(Submenu::Snooze))));
                rows.push(Some((
                    menu::Item::new("Park thread")
                        .shortcut(bound_chord("cockpit::CloseThread").unwrap_or_default()),
                    MenuVerb::Park,
                )));
                rows.push(Some((menu::Item::new("Fork"), MenuVerb::Fork)));
            }
            // A row's Snooze: the presets, then past a rule a time of its
            // own, as the prototype's snooze menu sets its field apart.
            MenuTarget::Snooze(_) => {
                for (item, verb) in self.snooze_rows() {
                    if verb == MenuVerb::SnoozeCustom {
                        rows.push(None);
                    }
                    rows.push(Some((item, verb)));
                }
            }
            // The transcript: what is on screen — copy it, name it, size
            // it, and the Pane's own park/close. Deleting a Thread is the
            // nav's act; the transcript never offers it.
            MenuTarget::Pane(key) => {
                let machine = key.machine();
                let selected = self.native_copy.is_some();
                rows.push(Some((
                    menu::Item::new("Copy")
                        .shortcut(bound_chord("cockpit::CopySelection").unwrap_or_default())
                        .disabled(!selected),
                    MenuVerb::CopySelection,
                )));
                rows.push(Some((
                    menu::Item::new("Copy transcript"),
                    MenuVerb::CopyTranscript,
                )));
                rows.push(None);
                rows.push(Some((menu::Item::new("Rename"), MenuVerb::Rename)));
                rows.push(None);
                if !self.elsewhere(machine, cx) {
                    rows.push(Some((
                        menu::Item::new(format!("Reveal in {}", menu::FILE_MANAGER)),
                        MenuVerb::Reveal,
                    )));
                }
                rows.push(Some((menu::Item::new("Copy path"), MenuVerb::CopyPath)));
                rows.push(None);
                // cmd-w parks in one act (`Cockpit::park_thread`).
                rows.push(Some((
                    menu::Item::new("Park thread")
                        .shortcut(bound_chord("cockpit::CloseThread").unwrap_or_default()),
                    MenuVerb::Park,
                )));
            }
            // The Parked shelf's header: the shelf, and the one bulk act it
            // exists for — clearing the parked history it holds.
            MenuTarget::NavFilter => rows.extend(self.filter_rows(cx)),
            MenuTarget::NavFactory => rows.extend(self.factory_rows(cx)),
            MenuTarget::Parked => {
                rows.push(Some((
                    menu::Item::new(if self.shelf_open(nav::Shelf::Parked) {
                        "Hide parked threads"
                    } else {
                        "Show parked threads"
                    }),
                    MenuVerb::ToggleParked,
                )));
                rows.push(None);
                rows.push(Some((
                    menu::Item::new("Delete parked threads")
                        .destructive()
                        .disabled(self.parked_threads(cx).is_empty()),
                    MenuVerb::DeleteAllParked,
                )));
            }
            // The Review's diff: the pick — comment on it, read its file,
            // copy it. The reader reads this computer's files only.
            MenuTarget::Review { thread, .. } => {
                rows.push(Some((
                    menu::Item::new("Comment").shortcut("c"),
                    MenuVerb::Comment,
                )));
                rows.push(Some((
                    menu::Item::new("Open file at this line").disabled(self.elsewhere(thread.machine(), cx)),
                    MenuVerb::OpenAtLine,
                )));
                rows.push(Some((menu::Item::new("Copy"), MenuVerb::CopySelection)));
            }
            // A prompt's Rewind: each row says what does not come back, and
            // arms before it runs. The code comes back only where the agent
            // keeps file checkpoints.
            MenuTarget::Prompt { thread, .. } => {
                rows.push(Some((
                    menu::Item {
                        note: Some("Your files stay as they are now".into()),
                        ..menu::Item::new("Rewind conversation").destructive()
                    },
                    MenuVerb::Rewind,
                )));
                let files = self.cockpit.read(cx).thread(thread).is_some_and(|open| {
                    open.supports_control(ferrite_core::ControlKind::RewindFiles)
                });
                rows.extend(files.then(|| {
                    Some((
                        menu::Item {
                            note: Some(
                                "Edits made by Bash or subagents don't come back; see git".into(),
                            ),
                            ..menu::Item::new("Rewind conversation and code").destructive()
                        },
                        MenuVerb::RewindCode,
                    ))
                }));
            }
            MenuTarget::File(thread) => {
                rows = files_rows(tools::FilesView::row_rows(self.elsewhere(thread.machine(), cx)))
            }
            MenuTarget::FilesMore(thread) => rows = files_rows(self.tools.files.read(cx).more_rows(thread)),
            MenuTarget::ChangesScope(diff) => {
                use ferrite_tools::changes::Row;
                rows = (self.tools.changes.read(cx).menu_rows(diff, cx).into_iter())
                    .map(|row| {
                        row.map(|(item, row)| match row {
                            Row::Verb(verb) => (item, MenuVerb::Changes(verb)),
                            Row::Sub(sub) => (item, MenuVerb::Submenu(Submenu::Changes(sub))),
                        })
                    })
                    .collect()
            }
            MenuTarget::ChangesBase(diff) => {
                rows = (self.tools.changes.read(cx).sub_rows(diff, ferrite_tools::changes::Sub::Branches).into_iter())
                    .map(|(item, verb)| Some((item, MenuVerb::Changes(verb))))
                    .collect()
            }
            MenuTarget::BrowserPage(thread) => rows = self.browser_page_rows(thread, cx),
            MenuTarget::Details(_) => rows = self.details_menu_rows(),
            MenuTarget::Lightbox => rows = self.lightbox_rows(cx),
            MenuTarget::Terminal(_) => {
                use ferrite_tools::terminal::Row;
                rows = self
                    .tools.terminals
                    .read(cx)
                    .context_rows()
                    .into_iter()
                    .map(|row| {
                        row.map(|(item, row)| match row {
                            Row::Verb(verb) => (item, MenuVerb::Terminal(verb)),
                            Row::Sub(sub) => (item, MenuVerb::Submenu(Submenu::Terminal(sub))),
                        })
                    })
                    .collect()
            }
            MenuTarget::SurfaceMenu(thread) => rows = self.surface_menu_rows(thread, cx),
            MenuTarget::SurfaceTab { thread, at } => rows = self.surface_tab_rows(thread, at),
            MenuTarget::PrMerge(pr) | MenuTarget::PrMore(pr) => {
                let reader = self.pull_request.read(cx);
                let actions = match target {
                    MenuTarget::PrMerge(_) => reader.merge_rows(pr),
                    _ => reader.menu_rows(pr, self.branch_pr(pr)),
                };
                rows = actions
                    .into_iter()
                    .map(|row| row.map(|(item, action)| (item, MenuVerb::Pr(action))))
                    .collect()
            }
            MenuTarget::PrLink(key) => rows = self.pr_link_rows(key, cx),
            MenuTarget::Factory => {
                rows = self
                    .factory_pick_rows(cx)
                    .into_iter()
                    .enumerate()
                    .map(|(index, item)| Some((item, MenuVerb::Factory(index))))
                    .collect()
            }
            MenuTarget::Page(owner) => {
                let address = self
                    .page_source(owner, cx)
                    .is_some_and(|page| matches!(page, PageSource::Address(_)));
                if !address {
                    rows.push(Some((menu::Item::new("Reload"), MenuVerb::Reload)));
                }
                rows.push(Some((
                    menu::Item::new("Open in browser"),
                    MenuVerb::OpenInBrowser,
                )));
                rows.push(Some((
                    menu::Item::new(if address { "Copy address" } else { "Copy path" }),
                    MenuVerb::CopyPath,
                )));
            }
        }
        rows
    }

    /// The PR badge's menu: the PR's native detail and the two browsers,
    /// then its forge address. A PR the forge gave no address says so on
    /// the rows that need one.
    fn pr_link_rows(&self, thread: ThreadKey, cx: &gpui::App) -> Vec<Option<(menu::Item, MenuVerb)>> {
        let Some(target) = self.pr_target(thread) else {
            return Vec::new();
        };
        let address = |label: &'static str, verb| {
            let item = menu::Item::new(label);
            let item = match target.address() {
                Ok(_) => item,
                Err(why) => item.disabled_because(why),
            };
            Some((item, verb))
        };
        // T3's row menu: an open PR is watched for changes from here, and
        // stopped (`ThreadPullRequestsPanel`).
        let watch = self.pr_watch_target(thread, cx).map(|(_, watched)| {
            let label = if watched { "Stop watching" } else { "Watch for changes" };
            Some((menu::Item::new(label), MenuVerb::PrWatch(!watched)))
        });
        [
            Some((menu::Item::new("Open pull request"), MenuVerb::PrOpen(Open::Primary))),
            address("Open in integrated browser", MenuVerb::PrOpen(Open::Integrated)),
            address("Open in system browser", MenuVerb::PrOpen(Open::System)),
            None,
            address("Copy link address", MenuVerb::PrCopy),
        ]
        .into_iter()
        .chain(watch)
        .collect()
    }

    /// The Thread's own menu, the nav row's and the title's ▾ alike, in
    /// Claude's order (claude/row-menu.png): where it opens, then the row's
    /// own verbs, its paths, its PR, its place, and its end. Every row is
    /// a one-letter key, pressed while the menu is up (`menu_mnemonic`); a
    /// parent row (`›`) has none.
    fn thread_rows(
        &self,
        target: ThreadKey,
        rows: &mut Vec<Option<(menu::Item, MenuVerb)>>,
        cx: &gpui::App,
    ) {
        let thread = target;
        let key =
            |label: &'static str, letter: &'static str| menu::Item::new(label).shortcut(letter);
        let rule = |rows: &mut Vec<Option<(menu::Item, MenuVerb)>>| {
            if rows.last().is_some_and(Option::is_some) {
                rows.push(None);
            }
        };
        let open = self.cockpit.read(cx).thread(thread);
        // A machine's path is not in this computer's file manager or Terminal.
        if !self.elsewhere(thread.machine(), cx) {
            rows.push(Some((
                menu::Item::new("Open in"),
                MenuVerb::Submenu(Submenu::OpenIn),
            )));
            rule(rows);
        }
        if self.pins(cx).contains(&target) {
            rows.push(Some((key("Unpin", "P"), MenuVerb::Unpin)));
        } else {
            rows.push(Some((key("Pin", "P"), MenuVerb::Pin)));
        }
        // On screen, the Thread is seen again the next frame.
        let visible = self
            .cockpit
            .read(cx)
            .visible()
            .contains(&PaneIdentity::Thread(thread));
        if !visible
            && self
                .cockpit
                .read(cx)
                .notifications(thread.machine())
                .can_mark_unread(thread.thread())
        {
            rows.push(Some((key("Mark as unread", "U"), MenuVerb::MarkUnread)));
        }
        rows.push(Some((key("Rename", "R"), MenuVerb::Rename)));
        if self.cockpit.read(cx).roster().focused_thread() != Some(thread) {
            rows.push(Some((
                key(if open.is_some() { "Open" } else { "Resume" }, "O"),
                MenuVerb::Focus,
            )));
        }
        rule(rows);
        rows.push(Some((
            key("New thread in this project", "N"),
            MenuVerb::NewThread,
        )));
        rows.push(Some((key("Copy path", "C"), MenuVerb::CopyPath)));
        rows.push(Some((key("Copy thread link", "K"), MenuVerb::CopyLink)));
        rule(rows);
        rows.push(Some((key("Refresh PR status", "S"), MenuVerb::RefreshPr)));
        if self.facts.pr(thread).is_some_and(|pr| pr.url.is_some()) {
            rows.push(Some((key("Open PR in browser", "B"), MenuVerb::OpenPr)));
        }
        rule(rows);
        // Park is Ferrite's archive: Claude's `A`.
        if let Some(open) = open {
            rows.push(Some((
                menu::Item::new("Snooze"),
                MenuVerb::Submenu(Submenu::Snooze),
            )));
            if open.snooze().is_some() {
                rows.push(Some((menu::Item::new("Wake thread"), MenuVerb::Wake)));
            }

            let park = match self.nav_view.read(cx).menu_threads(target).len() {
                1 => key("Park thread", "A"),
                count => menu::Item::new(format!("Park ({count})")).shortcut("A"),
            };
            rows.push(Some((park, MenuVerb::Park)));
        }
        rows.push(Some((
            key("Delete thread", "D").destructive(),
            MenuVerb::Delete,
        )));
    }

    /// A submenu's rows (`Submenu`).
    fn submenu_rows(
        &self,
        target: MenuTarget,
        kind: Submenu,
        cx: &gpui::App,
    ) -> Vec<(menu::Item, MenuVerb)> {
        match (kind, target) {
            (Submenu::OpenIn, _) => vec![
                (menu::Item::new(menu::FILE_MANAGER), MenuVerb::Reveal),
                (menu::Item::new("Terminal"), MenuVerb::OpenTerminal),
            ],
            (Submenu::Snooze, MenuTarget::Thread(_) | MenuTarget::Pane(_) | MenuTarget::Title(_)) => {
                self.snooze_rows()
            }
            (Submenu::Snooze, _) => Vec::new(),
            (Submenu::Files(sub), MenuTarget::File(thread) | MenuTarget::FilesMore(thread)) => self
                .tools.files
                .read(cx)
                .sub_rows(thread, sub)
                .into_iter()
                .map(|(item, verb)| (item, MenuVerb::Files(verb)))
                .collect(),
            (Submenu::Files(_), _) => Vec::new(),
            (Submenu::Changes(sub), MenuTarget::ChangesScope(diff)) => (self.tools.changes.read(cx).sub_rows(diff, sub).into_iter())
                .map(|(item, verb)| (item, MenuVerb::Changes(verb)))
                .collect(),
            (Submenu::Changes(_), _) => Vec::new(),
            (Submenu::Terminal(sub), _) => self
                .tools.terminals
                .read(cx)
                .sub_rows(sub)
                .into_iter()
                .map(|(item, verb)| (item, MenuVerb::Terminal(verb)))
                .collect(),
        }
    }

    #[cfg(test)]
    pub(super) fn context_submenu_rows_for_test(
        &self,
        target: MenuTarget,
        kind: Submenu,
        cx: &gpui::App,
    ) -> Vec<(menu::Item, MenuVerb)> {
        self.submenu_rows(target, kind, cx)
    }

    /// What `target`'s menu lists has changed: its rows are read again if it
    /// is up, and those of its open submenu.
    pub(super) fn refresh_context_menu(&mut self, target: MenuTarget, cx: &mut Context<Self>) {
        let Some(open) = self.context_menu().filter(|open| open.target == target) else {
            return;
        };
        let parent = open.sub.as_ref().map(|(at, _)| *at);
        let rows = self.context_rows(target, cx);
        let sub = parent.and_then(|at| match rows.get(at)? {
            Some((item, MenuVerb::Submenu(kind))) if !item.disabled => Some((at, self.submenu_rows(target, *kind, cx))),
            _ => None,
        });
        if let Some(open) = self.context_menu_mut() {
            open.rows = rows;
            open.sub = sub;
            cx.notify();
        }
    }

    /// Open row `parent`'s submenu beside it (a second press on the parent
    /// keeps it open). A disabled row opens none.
    pub(super) fn open_submenu(&mut self, parent: usize, kind: Submenu, cx: &mut Context<Self>) {
        let Some(target) = self.context_menu().map(|open| open.target) else {
            return;
        };
        let rows = self.submenu_rows(target, kind, cx);
        if let Some(open) = self.context_menu_mut() {
            if open.sub.as_ref().is_some_and(|(at, _)| *at == parent) {
                return;
            }
            let live = open.rows.get(parent).and_then(Option::as_ref).is_some_and(|(item, _)| !item.disabled);
            open.armed = None;
            open.sub = live.then_some((parent, rows));
            cx.notify();
        }
    }

    /// A press on the open submenu's row `index`: its verb runs on the
    /// menu's target, and the menu closes.
    pub(super) fn press_submenu_row(
        &mut self,
        parent: usize,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(open) = self.context_menu() else {
            return;
        };
        let Some(verb) = open
            .sub
            .as_ref()
            .filter(|(at, _)| *at == parent)
            .and_then(|(_, rows)| rows.get(index))
            .map(|(_, verb)| *verb)
        else {
            return;
        };
        let target = open.target;
        self.close_popup(cx);
        self.run_menu_verb(target, verb, window, cx);
        cx.notify();
    }

    /// The row of the open menu whose one-letter key `keystroke` is
    /// (Claude's row menu: `P` pins), unmodified and case-blind.
    pub(super) fn menu_mnemonic(&self, keystroke: &gpui::Keystroke) -> Option<usize> {
        let open = self.context_menu()?;
        if keystroke.modifiers.modified() || keystroke.key.chars().count() != 1 {
            return None;
        }
        open.rows.iter().position(|row| {
            row.as_ref().is_some_and(|(item, _)| {
                !item.disabled
                    && item
                        .shortcut
                        .as_deref()
                        .is_some_and(|key| key.eq_ignore_ascii_case(&keystroke.key))
            })
        })
    }

    /// ↑ ↓ ← → ⏎ on the open menu. Up and down walk the rows of the menu
    /// (or of its submenu while the cursor is in it) and wrap past the
    /// ends; → enters a submenu, ← leaves it; ⏎ presses the cursor row.
    /// True when the key was the menu's. (Escape is every popup's:
    /// `close_popup`.)
    pub(super) fn menu_navigate(
        &mut self,
        keystroke: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(open) = self.context_menu_mut() else {
            return false;
        };
        if keystroke.modifiers.modified() {
            return false;
        }
        let live = |rows: &[Option<(menu::Item, MenuVerb)>], at: usize| {
            rows.get(at)
                .and_then(Option::as_ref)
                .is_some_and(|(item, _)| !item.disabled)
        };
        let step = |len: usize, from: Option<usize>, forward: bool, live: &dyn Fn(usize) -> bool| {
            let first = if forward { 0 } else { len.saturating_sub(1) };
            let mut at = from.map_or(first, |at| {
                if forward { (at + 1) % len.max(1) } else { (at + len.max(1) - 1) % len.max(1) }
            });
            for _ in 0..len {
                if live(at) {
                    return Some(at);
                }
                at = if forward { (at + 1) % len } else { (at + len - 1) % len };
            }
            None
        };
        match (keystroke.key.as_str(), open.cursor) {
            ("up" | "down", MenuCursor::SubRow(at)) => {
                let Some((_, rows)) = open.sub.as_ref() else {
                    return false;
                };
                let rows: Vec<_> = rows.iter().map(|(item, _)| item.disabled).collect();
                let forward = keystroke.key == "down";
                if let Some(next) = step(rows.len(), Some(at), forward, &|i| !rows[i]) {
                    open.cursor = MenuCursor::SubRow(next);
                }
            }
            ("up" | "down", cursor) => {
                let from = match cursor {
                    MenuCursor::Row(at) => Some(at),
                    _ => None,
                };
                let forward = keystroke.key == "down";
                let len = open.rows.len();
                if let Some(next) = step(len, from, forward, &|i| live(&open.rows, i)) {
                    open.cursor = MenuCursor::Row(next);
                    open.armed = None;
                    open.sub = None;
                }
            }
            ("right", MenuCursor::Row(at)) => {
                let Some(Some((_, MenuVerb::Submenu(kind)))) = open.rows.get(at) else {
                    return true;
                };
                let kind = *kind;
                self.open_submenu(at, kind, cx);
                if let Some(open) = self.context_menu_mut() {
                    if open.sub.as_ref().is_some_and(|(_, rows)| !rows.is_empty()) {
                        open.cursor = MenuCursor::SubRow(0);
                    }
                }
            }
            ("left", MenuCursor::SubRow(_)) => {
                if let Some((parent, _)) = open.sub.take() {
                    open.cursor = MenuCursor::Row(parent);
                }
            }
            ("enter", MenuCursor::Row(at)) => {
                self.press_menu_row(at, window, cx);
                return true;
            }
            ("enter", MenuCursor::SubRow(at)) => {
                if let Some(parent) = open.sub.as_ref().map(|(parent, _)| *parent) {
                    self.press_submenu_row(parent, at, window, cx);
                }
                return true;
            }
            ("left" | "right" | "enter", _) => return true,
            _ => return false,
        }
        cx.notify();
        true
    }

    /// A row's press: a destructive row arms on the first press and runs
    /// on the second; anything else runs at once. The menu closes after
    /// a verb runs, and stays up while a row is armed.
    pub(super) fn press_menu_row(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let confirm_delete = self.prefs.settings.confirm_delete;
        let Some(open) = self.context_menu_mut() else {
            return;
        };
        let Some(Some((item, verb))) = open.rows.get(index) else {
            return;
        };
        if item.disabled {
            return;
        }
        let verb = *verb;
        if let MenuVerb::Submenu(kind) = verb {
            self.open_submenu(index, kind, cx);
            return;
        }
        // The single-Thread setting is honoured for a single Thread. The
        // bulk delete always asks: one press must never erase a dozen
        // transcripts, whatever the preference says about one.
        let confirm = confirm_delete || verb != MenuVerb::Delete;
        if item.destructive && confirm && open.armed != Some(index) {
            open.armed = Some(index);
            cx.notify();
            return;
        }
        let target = open.target;
        self.close_popup(cx);
        self.run_menu_verb(target, verb, window, cx);
        cx.notify();
    }

    pub(super) fn run_menu_verb(
        &mut self,
        target: MenuTarget,
        verb: MenuVerb,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match (target, verb) {
            (MenuTarget::Details(_), MenuVerb::DetailsItem(item)) => self.change_settings(|settings| {
                let visible = settings.context_card_preferences.visible(item);
                settings.context_card_preferences.set(item, !visible);
            }, cx),
            (MenuTarget::Details(_), MenuVerb::DetailsReset) => self.change_settings(|settings| {
                settings.context_card_preferences = Default::default();
            }, cx),
            (_, MenuVerb::Factory(index)) => self.factory_pick(index, cx),
            (
                MenuTarget::Thread(key)
                | MenuTarget::Pane(key)
                | MenuTarget::Title(key)
                | MenuTarget::Snooze(key),
                MenuVerb::Snooze(preset),
            ) => {
                if let Some(until) = preset.until(ferrite_core::clock::system_time()) {
                    self.snooze_thread(key, Some(until), cx);
                } else {
                    self.nav_notice
                        .hint("That snooze time has passed. Choose another time.");
                }
            }
            (
                MenuTarget::Thread(key)
                | MenuTarget::Pane(key)
                | MenuTarget::Title(key)
                | MenuTarget::Snooze(key),
                MenuVerb::SnoozeCustom,
            ) => {
                self.nav_view
                    .update(cx, |nav, cx| nav.edit_snooze(key, window, cx));
                cx.notify();
            }
            (MenuTarget::Thread(key) | MenuTarget::Pane(key), MenuVerb::Wake) => {
                self.snooze_thread(key, None, cx)
            }
            (MenuTarget::Thread(key), MenuVerb::Rename) => {
                self.start_rename(RenameTarget::Thread(key), cx)
            }
            (MenuTarget::Pane(key) | MenuTarget::Title(key), MenuVerb::Rename) => {
                self.start_rename(RenameTarget::ViewTitle(key), cx)
            }
            (MenuTarget::Title(key), MenuVerb::Fork) => self.fork_thread(key, cx),
            (MenuTarget::Thread(key) | MenuTarget::Pane(key), MenuVerb::Focus) => {
                if self.pane_for(key).is_some() {
                    self.focus_thread(key, cx);
                } else {
                    self.revive_thread(key, cx);
                }
            }
            (MenuTarget::Thread(key) | MenuTarget::Title(key), MenuVerb::Pin) => self.set_pinned(key, true, cx),
            (MenuTarget::Thread(key) | MenuTarget::Title(key), MenuVerb::Unpin) => {
                self.set_pinned(key, false, cx)
            }
            // One act (`Cockpit::park_thread`), straight into the parked
            // rows.
            (MenuTarget::Thread(key), MenuVerb::Park)
                if self.nav_view.read(cx).menu_threads(key).len() > 1 =>
            {
                let keys = self.nav_view.read(cx).menu_threads(key);
                self.park_listed(&keys, cx);
                self.parked_changed(cx);
            }
            (MenuTarget::Thread(key) | MenuTarget::Pane(key) | MenuTarget::Title(key), MenuVerb::Park) => {
                self.close_pane(PaneIdentity::Thread(key), cx);
                // A Thread parked from the nav may have had no Pane in
                // this view, so the grid did not change: refresh the rows.
                self.parked_changed(cx);
            }
            (MenuTarget::Pane(_), MenuVerb::CopySelection) => {
                if let Some(text) = self.native_copy.clone() {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            (MenuTarget::Page(owner), verb) => self.run_page_verb(owner, verb, cx),
            (MenuTarget::Lightbox, verb) => self.run_lightbox_verb(verb, window, cx),
            (MenuTarget::SurfaceMenu(thread), MenuVerb::OpenSurface(opener)) => {
                self.run_opener(thread, opener, cx)
            }
            (MenuTarget::SurfaceTab { thread, at }, verb) => {
                self.run_surface_tab_verb(thread, at, verb, window, cx)
            }
            (MenuTarget::PrMerge(target) | MenuTarget::PrMore(target), MenuVerb::Pr(action)) => {
                self.run_pr_action(target, action, cx)
            }
            (MenuTarget::PrLink(key), MenuVerb::PrOpen(how)) => {
                self.open_pr_as(key, how, window, cx)
            }
            (MenuTarget::PrLink(key), MenuVerb::PrWatch(watching)) => {
                if let Some((url, _)) = self.pr_watch_target(key, cx) {
                    self.watch_pr(key, url, watching, cx);
                }
            }
            (MenuTarget::PrLink(key), MenuVerb::PrCopy) => {
                if let Some(Ok(address)) = self.pr_target(key).map(|target| target.address()) {
                    cx.write_to_clipboard(ClipboardItem::new_string(address));
                }
            }
            (MenuTarget::File(thread) | MenuTarget::FilesMore(thread), MenuVerb::Files(verb)) => {
                self.tools.files.update(cx, |files, cx| files.run_verb(thread, verb, cx))
            }
            (
                MenuTarget::ChangesScope(diff)
                | MenuTarget::ChangesBase(diff),
                MenuVerb::Changes(verb),
            ) => self
                .tools.changes
                .update(cx, |changes, cx| changes.run_verb(diff, verb, cx)),
            (MenuTarget::BrowserPage(thread), MenuVerb::Browser(verb)) => {
                self.run_browser_verb(thread, verb, window, cx)
            }
            (
                MenuTarget::Terminal(thread),
                MenuVerb::Terminal(verb),
            ) => self.run_terminal_verb(thread, verb, cx),
            (MenuTarget::Prompt { thread, block }, MenuVerb::Rewind | MenuVerb::RewindCode) => {
                self.cut_at_prompt(thread, block, verb == MenuVerb::RewindCode, cx);
            }
            (MenuTarget::Review { thread, .. }, MenuVerb::Comment) => {
                if let Some(review) = self.review_of(thread) {
                    review.update(cx, |review, cx| review.open_editor(window, cx));
                }
            }
            (MenuTarget::Review { thread, line }, MenuVerb::OpenAtLine) => {
                let place = self.review_of(thread).and_then(|review| {
                    let (path, number) = review.read(cx).place(line, cx)?;
                    Some((self.thread_path(thread, cx)?.join(path), number))
                });
                if let (Some((path, number)), Some(index)) = (place, self.pane_for(thread)) {
                    self.focus_pane(index, cx);
                    self.open_preview(path, Some(number), window, cx);
                }
            }
            (MenuTarget::Review { thread, .. }, MenuVerb::CopySelection) => {
                if let Some(text) = self
                    .review_of(thread)
                    .and_then(|review| review.read(cx).picked_text(cx))
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                }
            }
            (MenuTarget::Pane(key), MenuVerb::CopyTranscript) => {
                self.copy_transcript(key, cx);
            }
            (MenuTarget::Parked, MenuVerb::ToggleParked) => {
                let open = self.shelf_open(nav::Shelf::Parked);
                self.set_shelf_open(nav::Shelf::Parked, !open, cx);
            }
            (MenuTarget::NavFilter, MenuVerb::FilterProject(project)) => {
                self.choose_nav_filter(project, cx)
            }
            (MenuTarget::NavFactory, MenuVerb::OpenFactory(project)) => {
                self.open_factory(project, cx)
            }
            (MenuTarget::Parked, MenuVerb::DeleteAllParked) => {
                self.delete_parked_threads(cx);
            }
            (_, MenuVerb::NewThread) => {
                let project = match target {
                    MenuTarget::Thread(key)
                    | MenuTarget::Pane(key)
                    | MenuTarget::Title(key)
                    | MenuTarget::Snooze(key) => {
                        self.cockpit.read(cx).project_of(key)
                    }
                    MenuTarget::Parked
                    | MenuTarget::NavFilter
                    | MenuTarget::NavFactory
                    | MenuTarget::Review { .. }
                    | MenuTarget::Prompt { .. }
                    | MenuTarget::File(_)
                    | MenuTarget::FilesMore(_)
                    | MenuTarget::ChangesScope(_)
                    | MenuTarget::ChangesBase(_)
                    | MenuTarget::Terminal(_)
                    | MenuTarget::SurfaceMenu(_)
                    | MenuTarget::SurfaceTab { .. }
                    | MenuTarget::PrMerge(_)
                    | MenuTarget::PrMore(_)
                    | MenuTarget::PrLink(_)
                    | MenuTarget::Factory
                    | MenuTarget::BrowserPage(_)
                    | MenuTarget::Details(_)
                    | MenuTarget::Lightbox
                    | MenuTarget::Page(_) => None,
                };
                self.open_draft(DraftTarget::Main, cx);
                if let Some(project) = project {
                    self.update_focused_draft(cx, |draft| draft.binding.choose_checkout(project));
                }
            }
            (_, MenuVerb::Reveal) => {
                if let Some(path) = self.target_path(target, cx) {
                    cx.reveal_path(&path);
                }
            }
            (MenuTarget::Thread(key), MenuVerb::MarkUnread) => self.cockpit.update(cx, |cockpit, _| cockpit.mark_unread(key)),
            (MenuTarget::Thread(key), MenuVerb::CopyLink) => {
                let machine = self.machine_label(key.machine(), cx);
                cx.write_to_clipboard(ClipboardItem::new_string(thread_link(
                    machine.as_deref(),
                    key.thread(),
                )));
            }
            (_, MenuVerb::OpenTerminal) => {
                if let Some(path) = self.target_path(target, cx) {
                    if let Err(error) = terminal_at(&path).spawn() {
                        ferrite_core::log!(
                            "a Terminal did not open at {}: {error}",
                            path.display()
                        );
                    }
                }
            }
            (MenuTarget::Thread(key), MenuVerb::RefreshPr) => self.check_pr(key, true, cx),
            (MenuTarget::Thread(key), MenuVerb::OpenPr) => self.open_pr(key, cx),
            (_, MenuVerb::CopyPath) => {
                if let Some(path) = self.target_path(target, cx) {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        path.to_string_lossy().to_string(),
                    ));
                }
            }
            (MenuTarget::Thread(key) | MenuTarget::Pane(key), MenuVerb::Delete) => {
                if self.composer_menu.read(cx).pane() == Some(PaneIdentity::Thread(key)) {
                    self.close_composer_menu(cx);
                }
                self.delete_threads(
                    vec![key],
                    |view, deleted, cx| {
                        match deleted.into_iter().find_map(|(_, deleted)| deleted.err()) {
                            Some(error) => view.nav_notice.problem(format!("delete refused: {error}")),
                            None => view.nav_notice.clear(),
                        }
                        view.sync_panes(cx);
                        view.parked_changed(cx);
                    },
                    cx,
                );
            }
            _ => {}
        }
    }

    /// The context menu, floated at the pointer and clamped inside the
    /// window.
    pub(super) fn context_menu_element(
        &self,
        open: &ContextMenu,
        face: popups::Face,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        // The face below casts the float's shadow round the shell and its
        // submenu together: the shell casts none of its own.
        let mut shell = menu::shell()
            .shadow(Vec::new())
            .when_some(open.target.rows_w(), |shell, rows| {
                shell.min_w(px(menu::rows_float_w(rows)))
            });
        // Where the open submenu's parent row stands: the submenu's top.
        let mut parent_top = px(ferrite_ui::theme::S2);
        let mut y = parent_top;
        if matches!(open.target, MenuTarget::Details(_)) {
            shell = shell.child(menu::section("Show in thread details", None, None));
            y += px(ferrite_ui::theme::CTL_SM + ferrite_ui::theme::S1);
        }
        for (index, row) in open.rows.iter().enumerate() {
            shell = match row {
                None => {
                    y += px(1. + 2. * ferrite_ui::theme::S2);
                    shell.child(menu::rule())
                }
                Some((item, verb)) => {
                    if open
                        .sub
                        .as_ref()
                        .is_some_and(|(parent, _)| *parent == index)
                    {
                        parent_top = y;
                    }
                    y += px(row_height(item));
                    let parent = matches!(verb, MenuVerb::Submenu(_));
                    let lit = open.sub.as_ref().is_some_and(|(at, _)| *at == index);
                    let cursor = open.cursor == MenuCursor::Row(index);
                    let face = menu::row(index, item, cursor, open.armed == Some(index))
                        .debug_selector(move || format!("context-menu-row-{index}"))
                        .when(lit, |row| row.bg(ferrite_ui::theme::HOVER))
                        .when(parent, |row| row.child(menu::chevron_cell(&SharedString::default(), lit)))
                        // Resting on a parent opens its submenu; on any
                        // other row, closes it. (The row's own hover is
                        // its fill's.)
                        .on_mouse_move(cx.listener(move |view, _: &gpui::MouseMoveEvent, _, cx| {
                            let Some(open) = view.context_menu_mut() else {
                                return;
                            };
                            match open.rows.get(index) {
                                Some(Some((_, MenuVerb::Submenu(kind)))) => {
                                    let kind = *kind;
                                    view.open_submenu(index, kind, cx);
                                }
                                _ if open.sub.take().is_some() => cx.notify(),
                                _ => {}
                            }
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, press: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                // A double click arms a row; it does not
                                // also confirm it.
                                let armed = view.context_menu().is_some_and(|open| open.armed == Some(index));
                                if armed && press.click_count > 1 {
                                    return;
                                }
                                view.press_menu_row(index, window, cx);
                            }),
                        );
                    shell.child(face)
                }
            };
        }
        // Hung under its trigger, a menu keeps below it and scrolls in the
        // room it has. Where that room cannot show two rows, it hangs over
        // the trigger instead (the same gap above), scrolling in the room
        // there.
        let pad = px(ferrite_ui::theme::WINDOW_PAD);
        let usable = px(2. * (ferrite_ui::theme::ROW + ferrite_ui::theme::S2));
        let hang = open.drop.map(|drop| {
            let below = window.viewport_size().height - open.at.y - drop - pad;
            let above = open.at.y - pad;
            if below < usable && above > below {
                (ferrite_ui::motion::Opens::Up, above)
            } else {
                (ferrite_ui::motion::Opens::Down, below)
            }
        });
        let shell = match hang {
            Some((_, room)) if y + px(ferrite_ui::theme::S2) > room => shell
                .max_h(room)
                .id("context-menu-scroll")
                .overflow_y_scroll()
                .into_any_element(),
            _ => shell.into_any_element(),
        };
        let side = open.sub.as_ref().map(|(parent, rows)| {
            let mut side = menu::shell().debug_selector(|| SUBMENU.into());
            for (index, (item, _)) in rows.iter().enumerate() {
                let parent = *parent;
                side = side.child(
                    menu::item_row(
                        ("context-submenu-row", index),
                        item,
                        open.cursor == MenuCursor::SubRow(index),
                        false,
                    )
                        .debug_selector(move || format!("context-submenu-row-{index}"))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |view, _: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                view.press_submenu_row(parent, index, window, cx);
                            }),
                        ),
                );
            }
            // Its first row level with its parent (the shell's pad above both).
            ferrite_ui::float::beside(
                ferrite_ui::theme::S1,
                f32::from(parent_top) - ferrite_ui::theme::S2,
                ferrite_ui::theme::WINDOW_PAD,
                ferrite_ui::components::on_bounds(side, self.record_trigger(SUBMENU.into()))
                    .into_any_element(),
            )
        });
        let shell = div()
            .relative()
            .rounded(px(ferrite_ui::theme::R_CARD))
            .debug_selector(|| "context-menu".into())
            .child(shell)
            .children(side);
        let opens = hang.map_or(ferrite_ui::motion::Opens::Down, |(opens, _)| opens);
        // Every menu moves in from the window's edge rather than switch
        // sides: switched, a hung menu would lose its drop and lie over its
        // trigger. Its height already fits the room it hangs in.
        let placed = match (open.drop, opens) {
            (Some(_), ferrite_ui::motion::Opens::Up) => anchored().anchor(bottom_of(open.corner)).position(open.at),
            (Some(drop), _) => anchored()
                .anchor(open.corner)
                .position(open.at)
                .offset(gpui::point(px(0.), drop)),
            (None, _) => anchored().anchor(open.corner).position(open.at),
        }
        .snap_to_window_with_margin(pad);
        Some(
            placed
                .child(self.popup_face(face, "context-menu-in", shell, opens, cx))
                .into_any_element(),
        )
    }
}

/// The row a picker's check marks, when exactly one is: the choice made.
/// Several checked rows are toggles, not one choice.
fn chosen_row(rows: &[Option<(menu::Item, MenuVerb)>]) -> Option<usize> {
    let mut checked = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| row.as_ref().is_some_and(|(item, _)| item.checked));
    match (checked.next(), checked.next()) {
        (Some((at, _)), None) => Some(at),
        _ => None,
    }
}

/// `corner`'s twin on the bottom edge: the menu hangs by it over its button.
fn bottom_of(corner: gpui::Anchor) -> gpui::Anchor {
    match corner {
        gpui::Anchor::TopLeft | gpui::Anchor::BottomLeft => gpui::Anchor::BottomLeft,
        _ => gpui::Anchor::BottomRight,
    }
}

/// A row's height in the menu: a note takes a second line.
fn row_height(item: &menu::Item) -> f32 {
    if item.note.is_some() {
        ferrite_ui::theme::FLOAT_ROW_NOTE_H
    } else {
        ferrite_ui::theme::ROW
    }
}

/// A Terminal window at `path`: macOS's Terminal, Windows' default
/// terminal (`start` gives the shell a console of its own, which the
/// window's process has none of), else the desktop's default emulator
/// started there.
fn terminal_at(path: &std::path::Path) -> std::process::Command {
    let mut command = if cfg!(target_os = "macos") {
        let mut open = std::process::Command::new("open");
        open.args(["-a", "Terminal"]).arg(path);
        open
    } else if cfg!(windows) {
        let mut start = std::process::Command::new("cmd");
        start
            .args(["/C", "start", "", "cmd"])
            .current_dir(path)
            .no_console_window();
        start
    } else {
        let mut emulator = std::process::Command::new("x-terminal-emulator");
        emulator.current_dir(path);
        emulator
    };
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_threads_link_is_the_cli_command_that_focuses_it_on_its_machine() {
        assert_eq!(thread_link(None, ThreadId::new(12)), "ferrite thread focus 12");
        assert_eq!(
            thread_link(Some("box"), ThreadId::new(12)),
            "ferrite --machine box thread focus 12"
        );
        assert_eq!(
            thread_link(Some("my box"), ThreadId::new(12)),
            "ferrite --machine 'my box' thread focus 12"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_terminal_opens_at_the_checkout() {
        let command = terminal_at(std::path::Path::new("/work/repo"));
        assert_eq!(command.get_program(), "open");
        let args: Vec<_> = command.get_args().filter_map(|arg| arg.to_str()).collect();
        assert_eq!(args, ["-a", "Terminal", "/work/repo"]);
    }

    #[cfg(windows)]
    #[test]
    fn the_terminal_opens_at_the_checkout() {
        let command = terminal_at(std::path::Path::new("C:/work/repo"));
        assert_eq!(command.get_program(), "cmd");
        let args: Vec<_> = command.get_args().filter_map(|arg| arg.to_str()).collect();
        assert_eq!(args, ["/C", "start", "", "cmd"]);
        assert_eq!(command.get_current_dir(), Some(std::path::Path::new("C:/work/repo")));
    }
}
