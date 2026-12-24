//! The Solo Composer's controls (SPEC §5.5): the queue strip's acts, send
//! and stop, the `+` and its menu, and a Thread's permission mode chip or a
//! draft's mode word. They get no view (ADR 0041, What does not get a
//! view): what they keep is the Pane's own (its Composer) and the popup
//! slot's (the `+` menu's focus, `Popup::Attach`; the mode menu,
//! `Popup::Mode`), and what they show is the Thread's, which the root reads
//! (`ControlsInputs`). Here they are drawn from what was read;
//! each press asks the root by a `PaneEvent` (`PaneAsk`).
//!
//! With them, the words and reads they draw with: whether a turn runs, why
//! its model cannot change now, the plugins its `+` menu lists, and the
//! effort a chip says.

use ferrite_client::cockpit::{Cockpit, ThreadView};
use ferrite_core::prompt_queue::FollowUp;
use ferrite_core::provider::Provider;
use ferrite_core::roster::PaneIdentity;
use ferrite_core::ThreadKey;
use gpui::prelude::*;
use gpui::{div, px, AnyElement, App, Div, Entity, FocusHandle, Focusable, MouseButton, SharedString, Window};

use crate::pane::{self, PaneView};
use ferrite_core::draft::DraftTarget;
use ferrite_core::prompt_queue::Delivery;
use ferrite_core::{ControlKind, McpStatus, SessionControl};
use ferrite_ui::components::{MenuDoor, Tip as _};
use ferrite_ui::provider::effort_title;

use super::{ControlsInputs, Doors, DraftInputs, PaneAsk, PaneAsks, QueuedAct, ThreadInputs};

pub const TUNING_BUSY_HINT: &str = "Available when this turn finishes";
pub const TUNING_PENDING_HINT: &str = "Available once the last change is accepted";

/// Whether a turn runs on this Thread for the stop affordances: from the
/// moment a prompt is sent, while the disk still saves it and before the
/// provider's first event, which `busy` waits for, through a starting
/// Session to the turn's end. The Composer reads it (`pane::Primary`), so a
/// way to stop is in view from the first frame.
pub fn turn_running(open: &ThreadView) -> bool {
    open.busy() || open.operator_turn() || open.queue().iter().any(|item| item.delivery == Delivery::Holding)
}

/// Why a Thread's model and effort cannot change now, in the words the
/// pickers show; `None` while they can.
pub fn tuning_hold(open: &ThreadView) -> Option<&'static str> {
    if open.busy() {
        Some(TUNING_BUSY_HINT)
    } else if open.tuning() {
        Some(TUNING_PENDING_HINT)
    } else {
        None
    }
}

/// The plugins a Session's commands come from, each with its commands,
/// in their first command's order: what the provider says is a plugin's
/// (`CommandSource::Plugin`).
pub fn plugins(
    commands: &[ferrite_core::SessionCommand],
) -> Vec<(String, Vec<&ferrite_core::SessionCommand>)> {
    let mut plugins: Vec<(String, Vec<&ferrite_core::SessionCommand>)> = Vec::new();
    for command in commands {
        let Some(plugin) = command.source.as_ref().and_then(|source| source.plugin()) else {
            continue;
        };
        match plugins.iter_mut().find(|(name, _)| name == plugin) {
            Some((_, listed)) => listed.push(command),
            None => plugins.push((plugin.to_string(), vec![command])),
        }
    }
    plugins
}

/// An effort level as its Composer chip reads it: the title, lowercase
/// (`high`, `extra high`) — the chip is a quiet control, the menu rows keep
/// their titles.
pub fn effort_chip_label(effort: &str) -> SharedString {
    SharedString::from(effort_title(effort).to_lowercase())
}

/// The effort a chip shows (rule 2.6.5): the Thread's or draft's own
/// choice, else the operator's saved default, else the model row's own
/// default (`medium` for Codex). `None` when nothing resolves: a Thread's
/// chip then hides rather than reading the bare word `effort` (`/effort`
/// still reaches the picker), and a draft's band chip reads `default`.
fn effort_value(
    chosen: Option<&str>,
    saved: Option<&str>,
    provider: Provider,
    model: Option<&str>,
    announced: &[ferrite_core::ModelInfo],
) -> Option<SharedString> {
    if let Some(effort) = chosen.or(saved) {
        return Some(effort_chip_label(effort));
    }
    let rows = ferrite_core::models::catalog(provider, announced);
    let row = match model {
        Some(model) => rows.iter().find(|row| row.is(model)),
        None => rows.first(),
    };
    row.and_then(|row| row.default_effort.as_deref())
        .map(effort_chip_label)
}

/// The effort in force (FL-13): the chip's word (`effort_value`), else the
/// level the CLI itself runs at (`models::cli_default_effort`).
pub fn effort_in_force(
    chosen: Option<&str>,
    saved: Option<&str>,
    provider: Provider,
    model: Option<&str>,
    announced: &[ferrite_core::ModelInfo],
) -> Option<SharedString> {
    effort_value(chosen, saved, provider, model, announced).or_else(|| {
        ferrite_core::models::cli_default_effort(provider, model).map(effort_chip_label)
    })
}

/// The effort in force on an open Thread (`medium`): its own choice, else
/// the operator's default (`saved`), else its model's (`effort_in_force`);
/// `None` for a model that takes none.
fn thread_effort(open: &ThreadView, saved: Option<&str>) -> Option<SharedString> {
    let provider = open.provider();
    let ladder = ferrite_core::models::efforts_for(provider, open.model(), open.models());
    (!ladder.is_empty())
        .then(|| effort_in_force(open.effort(), saved, provider, open.model(), open.models()))
        .flatten()
}

/// Whose box the controls are: a draft's, with its band, or a Thread's.
pub(super) enum Kind<'a> {
    Draft(&'a DraftInputs),
    Thread(ThreadKey, &'a ThreadInputs),
}

/// The Composer's controls (SPEC §5.5), where the card lays them
/// (`pane::ComposerControls`): in its foot the `+`, the permission mode (a
/// Thread's picker, a draft's word), the plan-usage ring, the model and
/// effort, stop and send; in its head where the work runs (a draft's
/// Project, Workspace and environment pickers, an empty Thread's Project
/// and branch). A Subagent's tab has none. Either carries the queue's acts.
#[allow(clippy::too_many_arguments)]
pub(super) fn toolbar(
    index: usize,
    identity: PaneIdentity,
    controls: &ControlsInputs,
    doors: &mut Doors,
    kind: Kind<'_>,
    pane: &Entity<PaneView>,
    model: &Entity<Cockpit>,
    asks: &PaneAsks,
    cx: &mut App,
) -> pane::ComposerControls {
    let (running, line_empty) = match &kind {
        // A starting draft's line holds the prompt it sent, which nothing
        // steers: its button stops the start, as Escape does.
        Kind::Draft(draft) if draft.starting.is_some() => (true, true),
        _ => running_and_empty(identity.thread(), pane, model, cx),
    };
    let follow_up = identity
        .thread()
        .and_then(|thread| model.read(cx).thread(thread))
        .map_or(controls.follow_up, |open| open.follow_up(controls.follow_up));
    let queue = identity
        .thread()
        .map_or_else(Vec::new, |thread| queue_acts(thread, model, running, asks, cx));
    let attach = {
        let open_thread = identity
            .thread()
            .and_then(|thread| Some((thread, model.read(cx).thread(thread)?)));
        AttachMenu::of(
            index,
            controls.attach_focus.clone(),
            pane.read(cx).composer.focus_handle(cx),
            controls.attach_place,
            open_thread.as_ref().map(|(_, open)| open),
        )
    };
    let attach = attach.render(asks, cx);
    let (head, model_chip, mode, ring, waits) = match kind {
        Kind::Draft(draft) => {
            // A draft has no Session to ask: its mode is the one a new
            // Thread starts in (Settings), and its ring what the window
            // reads for it (`ControlsInputs::usage`).
            let ring = usage_ring(("draft-usage-ring", index), controls, doors, asks, cx);
            let provider = pane
                .read(cx)
                .draft()
                .map(|binding| binding.binding.provider().provider);
            let mode = doors.mode.take().map(|door| {
                draft_mode_chip(index, &draft.mode, provider, door, asks, cx)
            });
            (
                band_chips(draft, doors, pane, asks, cx),
                doors
                    .model
                    .take()
                    .and_then(|door| draft_model_chip(controls, door, pane, model, asks, cx)),
                mode,
                ring,
                draft.copy_live.is_some(),
            )
        }
        Kind::Thread(thread, inputs) => {
            let open = model.read(cx).thread(thread);
            let open = open.as_ref();
            // An empty Thread says where its work runs, as a draft does;
            // its Project and checkout are settled, so as words.
            let empty = open.is_some_and(|open| pane::offers_import(Some(open.transcript())));
            let head = inputs
                .facts
                .as_ref()
                .filter(|_| empty)
                .map(|(project, branch)| {
                    [(None, project.clone()), (Some(ferrite_ui::icons::BRANCH), branch.clone())]
                        .into_iter()
                        .filter_map(|(mark, word)| {
                            word.map(|word| pane::head_word(mark, word).into_any_element())
                        })
                        .collect()
                })
                .unwrap_or_default();
            let ring = open
                .and_then(|_| usage_ring(("plan-usage-ring", thread.thread().get() as usize), controls, doors, asks, cx));
            let chip = open.and_then(|open| ModeChip::of(thread, open));
            (
                head,
                doors
                    .model
                    .take()
                    .and_then(|door| model_chip(thread, controls, door, model, asks, cx)),
                chip.zip(doors.mode.take()).map(|(chip, door)| chip.render(door, asks, cx)),
                ring,
                false,
            )
        }
    };
    let blocked = pane.read(cx).composer.read(cx).has_blocked_attachment();
    pane::ComposerControls {
        attach: Some(attach),
        follow_up,
        mode,
        ring,
        model: model_chip,
        // A draft waiting on a copy is sent there once it is in.
        primary: (!waits).then(|| primary_button(running, line_empty, blocked, follow_up, asks, cx)),
        head,
        queue,
    }
}

/// The plan-usage ring, through its door: a press asks for its card, or
/// its shutting (`PaneAsk::UsageCard`).
fn usage_ring(
    id: impl Into<gpui::ElementId>,
    controls: &ControlsInputs,
    doors: &mut Doors,
    asks: &PaneAsks,
    cx: &App,
) -> Option<AnyElement> {
    let door = doors.usage.take()?;
    let ring = pane::plan_usage_ring(id, &controls.usage, door, asks.press(PaneAsk::UsageCard), cx)?;
    Some(ring.into_any_element())
}

/// Whether this Pane's turn runs, and whether its line is empty: what
/// decides its primary button (`pane::Primary`).
fn running_and_empty(
    thread: Option<ThreadKey>,
    pane: &Entity<PaneView>,
    model: &Entity<Cockpit>,
    cx: &gpui::App,
) -> (bool, bool) {
    let running = thread
        .and_then(|thread| model.read(cx).thread(thread))
        .is_some_and(|open| turn_running(&open));
    (running, pane.read(cx).composer.read(cx).is_empty())
}

/// The draft's setup chips (#29) for the card's head (`composer_head`), the
/// prototype's order: Project, Workspace, then where it runs — a chip while
/// there is more than one environment to choose or a copy to wait on, else
/// the machine's word. Each is wired to its menu, which drops under it
/// (`band_menu_element`). A chip click shares `open_band_menu` with ↵ on a
/// tab-focused chip.
fn band_chips(
    inputs: &DraftInputs,
    doors: &mut Doors,
    pane: &Entity<PaneView>,
    asks: &PaneAsks,
    cx: &App,
) -> Vec<AnyElement> {
    let Some(draft) = pane.read(cx).draft() else {
        return Vec::new();
    };
    let (workspace_mark, workspace_label) = match draft.binding.target() {
        DraftTarget::Main => (ferrite_ui::icons::FOLDER, SharedString::from("Current checkout")),
        DraftTarget::Branch { name } => (ferrite_ui::icons::BRANCH, SharedString::from(name.clone())),
        DraftTarget::NewBranch => (ferrite_ui::icons::BRANCH, SharedString::from("New branch")),
        DraftTarget::Existing { branch, .. } => (
            ferrite_ui::icons::FOLDER_GIT_EXISTING,
            SharedString::from(format!("Previous worktree ({branch})")),
        ),
        DraftTarget::New => (ferrite_ui::icons::BRANCH, SharedString::from("New worktree")),
    };
    let chips = [
        Some((pane::BandChip::Project, 0, None, inputs.project.clone())),
        Some((
            pane::BandChip::Workspace,
            1,
            Some(pane::ChipMark::Icon(workspace_mark)),
            workspace_label,
        )),
        inputs
            .environment
            .clone()
            .map(|(mark, label)| (pane::BandChip::Environment, 2, Some(mark), label)),
    ];
    let chips = chips.into_iter().flatten().map(|(chip, slot, mark, label)| {
        let focused = draft.band_focus == Some(chip);
        let door = doors.band(chip);
        let open = door.as_ref().is_some_and(ferrite_ui::components::MenuDoor::up);
        // The chip is this Pane's: the root lands on it first, then
        // toggles. The press stops here, so the root's dismissal cannot
        // close what it opens.
        let chip_element = pane::band_chip(slot, mark, label, focused, open, cx)
            .on_mouse_down(MouseButton::Left, asks.press(PaneAsk::BandMenu { chip }));
        match door {
            Some(door) => door
                .hung(div().flex().min_w_0().child(chip_element))
                .into_any_element(),
            None => chip_element.into_any_element(),
        }
    });
    let word = inputs
        .machine
        .clone()
        .map(|(mark, name)| pane::head_machine(mark, name).into_any_element());
    // Why Send is not there, beside the copy's chip, while it waits on a
    // copy.
    let waits = inputs.copy_live.map(|live| copy_waits_note(live).into_any_element());
    chips.chain(word).chain(waits).collect()
}

/// The draft's model chip (#29), where a live Thread's stands and as it
/// reads (Claude's new-session `Opus 5.5 Medium`): the provider's mark,
/// the model, then the effort in force when the model takes one. It opens
/// the model picker on the draft's band choice.
fn draft_model_chip(
    controls: &ControlsInputs,
    door: MenuDoor,
    pane: &Entity<PaneView>,
    model: &Entity<Cockpit>,
    asks: &PaneAsks,
    cx: &App,
) -> Option<AnyElement> {
    let draft = pane.read(cx).draft()?;
    let provider = draft.binding.provider().provider;
    let chosen = draft.binding.provider().model.as_deref();
    let announced = model
        .read(cx)
        .announced_models(draft.binding.project().machine(), provider);
    // The model's name, the provider's default until one is chosen.
    let model_label = SharedString::from(ferrite_core::models::footer_name(
        provider, chosen, &announced,
    ));
    let effort = (!ferrite_core::models::efforts_for(provider, chosen, &announced).is_empty())
        .then(|| {
            effort_in_force(
                draft.binding.effort(),
                controls.effort_default.as_deref(),
                provider,
                chosen,
                &announced,
            )
        })
        .flatten();
    let picker_up = door.up();
    let face = pane::model_effort_chip(pane::ModelChip {
        origin: ferrite_ui::provider::Origin::of(provider, chosen),
        model: model_label,
        effort: effort.map(|effort| pane::sentence_case(&effort).into()),
        loading: false,
    });
    let control = pane::draft_picker(
        "draft-model-picker",
        draft.band_focus == Some(pane::BandChip::Provider),
        face,
        picker_up,
        cx,
    )
    .tip_unless_open(picker_up, "Model and effort");
    Some(chip_control(control, door, asks))
}

/// The Thread's model chip: the model it runs and the effort in force,
/// when the model takes one — one control opening the model picker, its
/// effort a submenu there. It opens even while working: the current choice
/// stays visible and availability follows the Thread's busy state, said in
/// the tooltip. It reads the cached answers, so it works with no Session.
fn model_chip(
    thread: ThreadKey,
    controls: &ControlsInputs,
    door: MenuDoor,
    model: &Entity<Cockpit>,
    asks: &PaneAsks,
    cx: &App,
) -> Option<AnyElement> {
    let open = model.read(cx).thread(thread)?;
    let provider = open.provider();
    let hold = tuning_hold(&open);
    // The model it runs; until one is known, the provider's default model
    // — never the provider, and never the id on the wire.
    let label = SharedString::from(ferrite_core::models::footer_name(
        provider,
        open.running_model(),
        open.models(),
    ));
    let effort = thread_effort(&open, controls.effort_default.as_deref());
    let key = thread.thread().get() as usize;
    let picker_up = door.up();
    let face = pane::model_effort_chip(pane::ModelChip {
        origin: ferrite_ui::provider::Origin::of(provider, open.model()),
        model: label,
        effort: effort.map(|effort| pane::sentence_case(&effort).into()),
        loading: open.starting(),
    });
    let control = pane::toolbar_chip(("model-picker", key), face, picker_up, cx)
        .debug_selector(move || format!("model-picker-{key}"))
        .tip_unless_open(picker_up, hold.unwrap_or("Model and effort"));
    Some(chip_control(control, door, asks))
}

/// The queue strip's acts on `thread`'s Pane, each row's own, aimed at its
/// message by its id: send now sends it next (`send_queued_now`), edit is
/// ↑'s act and remove ⌫'s.
fn queue_acts(
    thread: ThreadKey,
    model: &Entity<Cockpit>,
    running: bool,
    asks: &PaneAsks,
    cx: &App,
) -> Vec<Vec<AnyElement>> {
    // What each queued item offers, read before the buttons are made.
    let queue: Vec<_> = model
        .read(cx)
        .thread(thread)
        .map(|open| {
            open.waiting_turns()
                .map(|item| {
                    (item.id.clone(), pane::queued_takes_back(item), pane::queued_sends_now(item, running))
                })
                .collect()
        })
        .unwrap_or_default();
    queue
        .into_iter()
        .enumerate()
        .map(|(at, (id, takes_back, sends_now))| {
            let acts = [
                (sends_now.then(|| pane::queued_send_now(at, cx)), QueuedAct::SendNow),
                (takes_back.then(|| pane::queued_edit(at, cx)), QueuedAct::Edit),
                (takes_back.then(|| pane::queued_close(at, cx)), QueuedAct::Remove),
            ];
            acts.into_iter()
                .filter_map(|(button, act)| {
                    let id = id.clone();
                    let button = button?.on_click(asks.press(PaneAsk::Queued { id, act }));
                    Some(button.into_any_element())
                })
                .collect()
        })
        .collect()
}

/// The primary button, pressed: Stop is Esc's act, the others Enter's.
fn primary_button(
    running: bool,
    empty: bool,
    blocked: bool,
    follow_up: FollowUp,
    asks: &PaneAsks,
    cx: &App,
) -> AnyElement {
    let primary = pane::Primary::of(running, empty, follow_up);
    let ask = if primary == pane::Primary::Stop {
        PaneAsk::Stop
    } else {
        PaneAsk::Send
    };
    let disabled = primary == pane::Primary::Send && blocked;
    pane::primary_button(primary, disabled, cx)
        .when(!disabled, |button| button.on_click(asks.press(ask)))
        .into_any_element()
}

/// The box's `+` and its menu (Claude's), as it reads for Pane `index`:
/// add files or photos, add a folder, or start a slash command — the `/`
/// menu on the line; then, for a Thread whose Session reports them,
/// `Connectors ›` and `Plugins ›`.
pub(super) struct AttachMenu {
    index: usize,
    /// The menu's focus while it is up.
    open: Option<FocusHandle>,
    /// The Composer's, which the keyboard goes back to.
    return_focus: FocusHandle,
    place: ferrite_ui::components::FloatPlace,
    connectors: Option<Connectors>,
    plugins: Vec<Plugin>,
}

/// The Session's MCP servers, a troubled one's state as its tag, and what
/// a pick on each does: sign in to one that waits on it, reconnect a failed
/// one, else open the Panel, where Connectors live — as `Manage connectors`
/// does.
struct Connectors {
    generation: u64,
    choices: Vec<ferrite_ui::components::Choice>,
    acts: Vec<Option<SessionControl>>,
}

/// A plugin the Session's commands come from, as the provider says
/// (`CommandSource::Plugin`), and its commands, each with its description.
struct Plugin {
    name: String,
    commands: Vec<(String, String)>,
}

impl AttachMenu {
    /// The menu on Pane `index`, with `thread` the Pane's Thread as it
    /// stands, if it has one.
    pub(super) fn of(
        index: usize,
        open: Option<FocusHandle>,
        return_focus: FocusHandle,
        place: ferrite_ui::components::FloatPlace,
        thread: Option<&ThreadView>,
    ) -> Self {
        let connectors = thread.and_then(|open| {
            let servers = open.transcript().mcp_servers();
            (!servers.is_empty()).then(|| Connectors {
                generation: open.generation(),
                acts: servers
                    .iter()
                    .map(|server| match server.status {
                        McpStatus::NeedsAuth if open.supports_control(ControlKind::LoginMcp) => {
                            Some(SessionControl::LoginMcp {
                                server: server.name.clone(),
                            })
                        }
                        McpStatus::Failed if open.supports_control(ControlKind::ReconnectMcp) => {
                            Some(SessionControl::ReconnectMcp {
                                server: server.name.clone(),
                            })
                        }
                        _ => None,
                    })
                    .collect(),
                choices: servers
                    .iter()
                    .map(|server| ferrite_ui::components::Choice {
                        label: server.name.clone().into(),
                        badge: match server.status {
                            McpStatus::Connected => None,
                            McpStatus::Connecting => Some("connecting".into()),
                            McpStatus::NeedsAuth => Some("needs sign-in".into()),
                            McpStatus::Failed => Some("failed".into()),
                            McpStatus::Disabled => Some("disabled".into()),
                            McpStatus::Unknown => None,
                        },
                        why: server.error.clone().map(SharedString::from),
                        ..Default::default()
                    })
                    .chain(std::iter::once(ferrite_ui::components::Choice {
                        label: "Manage connectors".into(),
                        ..Default::default()
                    }))
                    .collect(),
            })
        });
        let plugins = thread
            .map(|open| plugins(open.commands()))
            .unwrap_or_default()
            .into_iter()
            .map(|(name, commands)| Plugin {
                name,
                commands: commands
                    .iter()
                    .map(|command| (command.name.clone(), command.description.clone()))
                    .collect(),
            })
            .collect();
        Self {
            index,
            open,
            return_focus,
            place,
            connectors,
            plugins,
        }
    }

    pub(super) fn render(self, asks: &PaneAsks, cx: &mut App) -> AnyElement {
        let Self {
            index,
            open,
            return_focus,
            place,
            connectors,
            plugins,
        } = self;
        // The prototype's marks, in the row's own `TEXT_2`.
        let choices = [
            ("Add files or photos", ferrite_ui::icons::FILE),
            ("Add folder", ferrite_ui::icons::FOLDER),
            ("Slash commands", ferrite_ui::icons::TERMINAL),
        ]
        .into_iter()
        .map(|(label, mark)| ferrite_ui::components::Choice {
            label: label.into(),
            icon: Some((mark, ferrite_ui::theme::TEXT_2)),
            ..Default::default()
        })
        .collect();
        let (opens, picks) = (asks.clone(), asks.clone());
        ferrite_ui::menu::ChoiceMenu {
            submenus: submenus(connectors, plugins, asks),
            width: Some(ferrite_ui::theme::CHIP_MENU_W),
            id: SharedString::from(format!("attach-menu-{index}")),
            trigger: pane::attach_button(open.is_some(), cx),
            choices,
            open,
            return_focus,
            on_open: std::rc::Rc::new(move |open, _, cx| opens.ask(PaneAsk::AttachMenu(open), cx)),
            // The kit closes the menu after every pick.
            on_pick: std::rc::Rc::new(move |at, _, cx| picks.ask(PaneAsk::AttachPick(at), cx)),
            // Up from the `+`, hanging from its left edge, never out over
            // the nav.
            place: Some(place),
        }
        .into_any_element()
    }
}

/// The `+` menu's submenus, each only when the Pane's Thread has
/// something to put in it (Claude's rows, as far as Ferrite can back
/// them): `Connectors ›`, then `Plugins ›`, whose rows are each
/// plugin's own submenu; a pick there starts `/plugin:command ` on the
/// line as a chip.
///
/// Claude's `+` menu reaches nothing else Ferrite could back: a
/// plugin the CLI loads with no commands has nothing to pick.
fn submenus(
    connectors: Option<Connectors>,
    plugins: Vec<Plugin>,
    asks: &PaneAsks,
) -> Vec<ferrite_ui::menu::Submenu> {
    let mut submenus = Vec::new();
    if let Some(Connectors {
        generation,
        choices,
        acts,
    }) = connectors
    {
        let asks = asks.clone();
        submenus.push(ferrite_ui::menu::Submenu {
            icon: Some((ferrite_ui::icons::SERVER, ferrite_ui::theme::TEXT_2)),
            label: "Connectors".into(),
            value: SharedString::default(),
            choices,
            submenus: Vec::new(),
            width: ferrite_ui::theme::CHIP_MENU_W,
            on_pick: std::rc::Rc::new(move |at, _, cx| {
                let act = acts.get(at).cloned().flatten();
                asks.ask(PaneAsk::Connector { generation, act }, cx);
            }),
        });
    }
    if !plugins.is_empty() {
        let submenus_per_plugin = plugins
            .into_iter()
            .map(|plugin| {
                let names: Vec<String> =
                    plugin.commands.iter().map(|(name, _)| name.clone()).collect();
                let choices = plugin
                    .commands
                    .iter()
                    .map(|(name, description)| ferrite_ui::components::Choice {
                        // The command as the plugin names it: the
                        // submenu already says whose it is.
                        label: name
                            .strip_prefix(&format!("{}:", plugin.name))
                            .unwrap_or(name)
                            .to_string()
                            .into(),
                        why: (!description.is_empty()).then(|| description.clone().into()),
                        ..Default::default()
                    })
                    .collect();
                let asks = asks.clone();
                ferrite_ui::menu::Submenu {
                    icon: None,
                    label: plugin.name.into(),
                    value: SharedString::default(),
                    choices,
                    submenus: Vec::new(),
                    width: ferrite_ui::theme::CHIP_MENU_W,
                    // A pick starts the command on the line, a chip
                    // as the `/` menu's pick is.
                    on_pick: std::rc::Rc::new(move |at, _, cx| {
                        let Some(name) = names.get(at) else {
                            return;
                        };
                        asks.ask(PaneAsk::PluginCommand(format!("/{name}")), cx);
                    }),
                }
            })
            .collect();
        submenus.push(ferrite_ui::menu::Submenu {
            icon: Some((ferrite_ui::icons::PLUG, ferrite_ui::theme::TEXT_2)),
            label: "Plugins".into(),
            value: SharedString::default(),
            choices: Vec::new(),
            submenus: submenus_per_plugin,
            width: ferrite_ui::theme::CHIP_MENU_W,
            // Its rows are the plugins' submenus: nothing to pick here.
            on_pick: std::rc::Rc::new(|_: usize, _: &mut Window, _: &mut gpui::App| {}),
        });
    }
    submenus
}

/// A Thread's permission mode chip (SPEC §5.5, §D.7), as it reads: the
/// mode's label (`pane::permission_mode_label`). Always shown once the Thread
/// has a list or a mode, so the mode can be changed, from the cached
/// answers when no Session runs (ADR 0032). It opens the permission menu
/// (`mode_menu.rs`); ⇧⇥ still cycles (`cycle_mode`). A Session that cannot
/// switch modes shows the chip without a menu.
pub(super) struct ModeChip {
    thread: ThreadKey,
    generation: u64,
    label: SharedString,
    /// Whether the Session switches modes, so the chip opens the menu.
    switches: bool,
}

impl ModeChip {
    /// The chip for `open`, the Pane's Thread.
    pub(super) fn of(thread: ThreadKey, open: &ThreadView) -> Option<Self> {
        let modes = open.permission_modes();
        if modes.is_empty() && open.permission_mode().is_none() {
            return None;
        }
        let mode = open.permission_mode().unwrap_or("default");
        Some(Self {
            thread,
            generation: open.generation(),
            label: pane::permission_mode_label(mode, &modes),
            switches: !modes.is_empty() && open.supports_control(ControlKind::SetPermissionMode),
        })
    }

    /// The chip, through `door`: the permission menu's, up from it or not,
    /// which hangs from where the chip was laid out.
    pub(super) fn render(self, door: MenuDoor, asks: &PaneAsks, cx: &App) -> AnyElement {
        let Self {
            thread, generation, ..
        } = self;
        let key = thread.thread().get() as usize;
        let face = pane::mode_chip(self.label);
        let trigger = pane::toolbar_chip(("mode-picker", key), face, door.up(), cx)
            .debug_selector(move || format!("mode-picker-{key}"))
            .tip_unless_open(door.up(), "Permission mode");
        let wrap = |chip: AnyElement| {
            div()
                .debug_selector(move || format!("composer-mode-{key}"))
                .flex_shrink_0()
                .child(chip)
                .into_any_element()
        };
        if !self.switches {
            return wrap(trigger.into_any_element());
        }
        wrap(mode_chip_door(
            trigger,
            door,
            PaneAsk::ModeMenu {
                generation: Some(generation),
            },
            asks,
        ))
    }
}

/// A draft's permission mode chip on Pane `index`, where a Thread's mode chip
/// stands: `mode`, the mode the new Thread will start in (either the draft's
/// own pick or Settings' `permission_mode_for`), opening the permission menu
/// so it can be changed before the first send.
pub(super) fn draft_mode_chip(
    index: usize,
    mode: &str,
    provider: Option<ferrite_core::provider::Provider>,
    door: MenuDoor,
    asks: &PaneAsks,
    cx: &App,
) -> AnyElement {
    let choices = provider
        .map(ferrite_core::runtime_mode::permission_modes)
        .unwrap_or_default();
    let label = pane::permission_mode_label(mode, &choices);
    let face = pane::mode_chip(label);
    let trigger = pane::toolbar_chip(("draft-mode", index), face, door.up(), cx)
        .debug_selector(move || format!("draft-mode-{index}"))
        .tip_unless_open(door.up(), "Permission mode");
    div()
        .flex_shrink_0()
        .child(mode_chip_door(
            trigger,
            door,
            PaneAsk::ModeMenu { generation: None },
            asks,
        ))
        .into_any_element()
}

fn mode_chip_door(
    trigger: gpui::component::button::Button,
    door: MenuDoor,
    ask: PaneAsk,
    asks: &PaneAsks,
) -> AnyElement {
    let trigger = trigger.on_mouse_down(MouseButton::Left, asks.press(ask));
    door.hung(div().flex().child(trigger)).into_any_element()
}

/// A model chip as a control: a press asks for its Pane's picker, or its
/// shutting (`PaneAsk::ModelPicker`), and the chip records where it stands
/// for the picker to hang from. The press stops there, so the root's
/// dismissal never undoes it.
fn chip_control(
    chip: gpui::component::button::Button,
    door: ferrite_ui::components::MenuDoor,
    asks: &PaneAsks,
) -> AnyElement {
    let chip = chip.on_mouse_down(MouseButton::Left, asks.press(crate::cell::PaneAsk::ModelPicker));
    door.hung(div().flex().min_w_0().child(chip)).into_any_element()
}

/// Why a draft waiting on its copy has no Send, beside the copy's chip:
/// it sends once copied, or its copy stopped short, until the operator
/// resumes it or picks where the draft runs.
fn copy_waits_note(running: bool) -> Div {
    div()
        .flex()
        .items_center()
        .min_w_0()
        .flex_shrink(1.)
        .h(px(ferrite_ui::theme::CTL_SM))
        .px(px(ferrite_ui::theme::S3))
        .debug_selector(|| "band-copy-waits".into())
        .child(
            ferrite_ui::components::text_ui()
                .truncate()
                .text_color(gpui::rgb(ferrite_ui::theme::TEXT_2))
                .child(if running { "Send once copied" } else { "Copy stopped" }),
        )
}
