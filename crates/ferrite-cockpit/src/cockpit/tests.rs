mod archive;
mod attachments;
mod attention_alerts;
mod background_work;
mod boards;
mod changes;
mod checks;
mod column_motion;
mod completion_checks;
mod coordinator;
mod command_enter;
mod composer_chips;
mod browser_annotations;
mod browser_asks;
mod tells;
mod toast_home;
mod browser_chrome;
mod browser_focus;
mod browser_keys;
mod composer_controls;
mod composer_menus;
mod transcript_reading;
mod decision_cards;
mod decision_box;
mod diagnostics;
mod delegates;
mod delivery;
mod details;
mod direction;
mod drafts;
#[cfg(feature = "headless")]
mod driven_readbacks;
mod factory;
mod factory_fit;
mod files;
mod find;
mod palette_and_keys;
mod forks;
mod window_frame;
mod hands;
mod image_drawing;
mod image_viewer;
mod interaction_regressions;
mod key_ownership;
mod keys_under_a_cover;
mod key_shortcuts;
mod layout_polish;
mod leaving;
mod link_clicks;
mod link_targets;
mod loops_overlay;
mod machines;
mod menu_buttons;
mod nav_list;
mod nav_order;
mod nav_edge;
mod nav_outcomes;
mod nav_shelves;
mod navigation;
mod owned_threads;
mod panel;
mod panel_persistence;
mod panel_width;
pub(super) mod panel_focus;
mod panel_preview;
mod parking;
mod popups;
mod pr;
mod pr_actions;
mod pr_reads;
mod pr_watching;
mod project_picker;
mod provider_controls;
mod provider_forms;
mod provider_navigation;
mod provider_picker;
mod prs;
mod queued_prompts;
mod reader_motion;
mod render_performance;
mod reopen;
mod older_rows;
mod retention;
mod review;
mod row_menu;
mod session_import;
mod settings_projects;
mod settings_window;
mod sheets;
mod side_chat;
mod regressions;
mod stale_chrome;
mod starts;
mod startup;
mod subagents;
mod terminal;
mod thread_keys;
mod tools;
mod citing;
mod transcript_pointer;
mod scroll_continuity;
mod search_threads;
mod send_scroll;
mod resume_recovery;
mod sends;
mod transcript_rows;
mod tray_motion;
mod turn_outputs;
mod answer_text;
mod nav_rows;
mod solo_layout;
mod request_toasts;
mod answer_digits;
mod updating;
mod user_commands;
mod visuals;
mod wakes;
mod wall;
mod workflows;
mod workspace_binding;

use super::*;

use std::cell::RefCell;

use std::rc::Rc;

use std::sync::mpsc::{self, Receiver};

use ferrite_client::cockpit::Spawner;

use ferrite_core::doorbell::Sender;

use ferrite_engine::providers::Session;

use ferrite_engine::store::Store;

use ferrite_core::transcript::Body;

#[allow(unused_imports)]
use ferrite_core::project::ProjectId;

use ferrite_core::checkout::WorkspaceBinding;

use ferrite_core::{Decision, SessionEvent};

use gpui::{KeyBinding, TestAppContext};

struct Scripted {
    tx: Sender<SessionEvent>,
    rx: Receiver<SessionEvent>,
    interrupts: Rc<RefCell<usize>>,
    stopped: Rc<RefCell<Vec<ferrite_core::activity::AgentKey>>>,
    forks: Rc<RefCell<Vec<ferrite_engine::providers::ForkRequest>>>,
    fail_fork: Rc<RefCell<bool>>,
    fail_send: Rc<RefCell<bool>>,
    sent: Rc<RefCell<Vec<String>>>,
    answered: Rc<RefCell<Vec<(String, DecisionAnswer)>>>,
    controls: Rc<RefCell<Vec<ferrite_core::SessionControl>>>,
    /// While set, the provider refuses every Session control.
    fail_control: Rc<RefCell<bool>>,
    native_controls: Rc<RefCell<bool>>,
    withheld: Rc<RefCell<Vec<ferrite_core::ControlKind>>>,
    modes: Rc<RefCell<Option<Vec<ferrite_core::PermissionModeChoice>>>>,
    sandbox: Rc<RefCell<Option<String>>>,
    file_searches: Rc<RefCell<Vec<(String, ferrite_engine::providers::FileSearchReply)>>>,
    native_files: Rc<RefCell<bool>>,
    effort_answers: EffortAnswers,
    folds: Rc<RefCell<bool>>,
}

/// While `Some`, the provider answers each effort change when the test
/// sends on its answer, not at once.
type EffortAnswers = Rc<RefCell<Option<Vec<ferrite_core::doorbell::SyncSender<std::io::Result<()>>>>>>;

impl Session for Scripted {
    fn steers(&self) -> bool {
        *self.folds.borrow()
    }

    fn queue_folds(&self) -> bool {
        *self.folds.borrow()
    }

    fn search_files(
        &mut self,
        query: &str,
        reply: ferrite_engine::providers::FileSearchReply,
    ) -> std::io::Result<()> {
        if !*self.native_files.borrow() {
            return Err(std::io::ErrorKind::Unsupported.into());
        }
        self.file_searches.borrow_mut().push((query.into(), reply));
        Ok(())
    }

    fn permission_modes(&self) -> Vec<ferrite_core::PermissionModeChoice> {
        if let Some(modes) = self.modes.borrow().clone() {
            return modes;
        }
        if *self.native_controls.borrow() {
            vec![ferrite_core::PermissionModeChoice {
                value: "native-mode".into(),
                label: "Ask for changes".into(),
            }]
        } else {
            vec![]
        }
    }
    fn sandbox(&self) -> Option<String> {
        self.sandbox.borrow().clone()
    }
    fn supports_control(&self, kind: ferrite_core::ControlKind) -> bool {
        *self.native_controls.borrow() && !self.withheld.borrow().contains(&kind)
    }
    fn control(&mut self, action: ferrite_core::SessionControl) -> std::io::Result<()> {
        if *self.fail_control.borrow() {
            return Err(std::io::Error::other("stub refused the control"));
        }
        self.controls.borrow_mut().push(action);
        Ok(())
    }
    fn enqueue(&mut self, id: &str, text: &str) -> std::io::Result<()> {
        self.tx
            .send(SessionEvent::Queue(ferrite_core::QueueEvent::Accepted(
                ferrite_core::QueuedPrompt {
                    id: id.into(),
                    client_id: id.into(),
                    text: text.into(),
                },
            )))
            .unwrap();
        Ok(())
    }
    fn cancel_queued(&mut self, id: &str) -> std::io::Result<()> {
        self.tx
            .send(SessionEvent::Queue(ferrite_core::QueueEvent::Cancelled {
                id: id.into(),
                cancelled: true,
                error: None,
            }))
            .unwrap();
        Ok(())
    }

    fn set_effort(
        &mut self,
        _effort: Option<&str>,
    ) -> std::io::Result<ferrite_engine::providers::SettingAck> {
        match self.effort_answers.borrow_mut().as_mut() {
            Some(answers) => {
                let (answer, ack) = ferrite_core::doorbell::sync_channel(1);
                answers.push(answer);
                Ok(ack)
            }
            None => Ok(ferrite_engine::providers::applied()),
        }
    }
    fn events(&self) -> &Receiver<SessionEvent> {
        &self.rx
    }
    fn send(&mut self, text: &str) -> std::io::Result<()> {
        if *self.fail_send.borrow() {
            return Err(std::io::Error::other("stub refused first prompt"));
        }
        self.sent.borrow_mut().push(text.to_string());
        Ok(())
    }
    fn interrupt(&mut self) -> std::io::Result<()> {
        *self.interrupts.borrow_mut() += 1;
        Ok(())
    }
    fn stop_subagent(&mut self, key: &ferrite_core::activity::AgentKey) -> std::io::Result<()> {
        self.stopped.borrow_mut().push(key.clone());
        Ok(())
    }
    /// Cuts in place, at once.
    fn rewind(
        &mut self,
        _: ferrite_engine::providers::RewindRequest,
    ) -> std::io::Result<ferrite_engine::providers::RewindAck> {
        let (answer, ack) = ferrite_core::doorbell::sync_channel(1);
        let cut = ferrite_engine::providers::Cut::InPlace;
        answer.send(Ok(ferrite_engine::providers::Rewound { cut, files: None })).unwrap();
        Ok(ack)
    }
    /// Forks afresh, at once: the new Thread's agent starts its own.
    fn fork(
        &mut self,
        request: ferrite_engine::providers::ForkRequest,
    ) -> std::io::Result<ferrite_engine::providers::ForkAck> {
        self.forks.borrow_mut().push(request);
        if *self.fail_fork.borrow() {
            return Err(std::io::Error::other("Claude has not named its session yet"));
        }
        let (answer, ack) = ferrite_core::doorbell::sync_channel(1);
        answer
            .send(Ok(ferrite_engine::providers::Forked::Fresh))
            .unwrap();
        Ok(ack)
    }
    fn respond_to_decision(&mut self, id: &str, answer: DecisionAnswer) -> std::io::Result<()> {
        self.answered.borrow_mut().push((id.to_string(), answer));
        Ok(())
    }
}

#[derive(Clone, Default)]
struct Fake {
    interrupts: Rc<RefCell<usize>>,
    stopped: Rc<RefCell<Vec<ferrite_core::activity::AgentKey>>>,
    /// Every fork a Session was asked for.
    forks: Rc<RefCell<Vec<ferrite_engine::providers::ForkRequest>>>,
    /// Set, a Session's fork fails as Claude's does before it has named
    /// its session.
    fail_fork: Rc<RefCell<bool>>,
    model_discovery: Rc<RefCell<Option<Receiver<(Provider, Vec<ferrite_core::ModelInfo>)>>>>,
    session_discovery: Rc<RefCell<Option<Receiver<std::io::Result<ferrite_core::session_file::Found>>>>>,
    command_discovery: Rc<RefCell<Option<ferrite_core::Discovery>>>,
    command_requests: Rc<RefCell<Vec<(Provider, std::path::PathBuf)>>>,
    streams: Rc<RefCell<Vec<Sender<SessionEvent>>>>,
    /// Every spawn's choice, in call order — what the provider-picker
    /// tests read back (#25).
    spawned: Rc<RefCell<Vec<ProviderChoice>>>,
    /// Every spawn's requested permission mode, in call order.
    spawned_modes: Rc<RefCell<Vec<Option<String>>>>,
    /// Every spawn's account, in call order.
    spawned_accounts: Rc<RefCell<Vec<ferrite_core::account::Account>>>,
    /// While set, spawn refuses — how a test fails a bootstrap (#29).
    fail: Rc<RefCell<bool>>,
    fail_send: Rc<RefCell<bool>>,
    /// The next start waits on this, then fails with the words it hears:
    /// a Session that is still starting while prompts are held for it.
    start_gate: Rc<RefCell<Option<Receiver<String>>>>,
    /// A provider that refuses to resume this native id, in these words.
    refused_resume: Rc<RefCell<Option<(String, String)>>>,
    /// The native id each start asked to resume, in call order.
    resumed: Rc<RefCell<Vec<Option<String>>>>,
    sent: Rc<RefCell<Vec<String>>>,
    /// Every Decision answer that went out, with the Decision's id.
    answered: Rc<RefCell<Vec<(String, DecisionAnswer)>>>,
    controls: Rc<RefCell<Vec<ferrite_core::SessionControl>>>,
    /// While set, the provider refuses every Session control.
    fail_control: Rc<RefCell<bool>>,
    native_controls: Rc<RefCell<bool>>,
    /// Controls the native ones leave out, as a provider without them does.
    withheld: Rc<RefCell<Vec<ferrite_core::ControlKind>>>,
    /// When set, the permission modes every Session offers.
    modes: Rc<RefCell<Option<Vec<ferrite_core::PermissionModeChoice>>>>,
    /// When set, the sandbox every Session says it runs in.
    sandbox: Rc<RefCell<Option<String>>>,
    file_searches: Rc<RefCell<Vec<(String, ferrite_engine::providers::FileSearchReply)>>>,
    native_files: Rc<RefCell<bool>>,
    effort_answers: EffortAnswers,
    /// Whether what is queued joins the running turn at its next tool
    /// round, as Claude's does.
    folds: Rc<RefCell<bool>>,
}

impl Spawner for Fake {
    fn discover_sessions(
        &mut self,
        _: Vec<(Provider, std::path::PathBuf)>,
        _: usize,
    ) -> Option<Receiver<std::io::Result<ferrite_core::session_file::Found>>> {
        self.session_discovery.borrow_mut().take()
    }
    fn discover_commands(
        &mut self,
        provider: Provider,
        cwd: &std::path::Path,
    ) -> Option<ferrite_core::Discovery> {
        self.command_requests
            .borrow_mut()
            .push((provider, cwd.to_path_buf()));
        self.command_discovery.borrow_mut().take()
    }

    fn discover_models(&mut self) -> Option<Receiver<(Provider, Vec<ferrite_core::ModelInfo>)>> {
        self.model_discovery.borrow_mut().take()
    }

    fn start(
        &mut self,
        request: ferrite_client::cockpit::SpawnRequest,
    ) -> std::io::Result<ferrite_engine::session::SessionLifecycle> {
        self.resumed
            .borrow_mut()
            .push(request.resume.map(str::to_string));
        let refused = self.refused_resume.borrow().clone();
        if let Some((_, words)) = refused.filter(|(id, _)| request.resume == Some(id.as_str())) {
            return ferrite_engine::session::SessionLifecycle::background(move |_| {
                Err(ferrite_engine::providers::ResumeRefused::error(true, words))
            });
        }
        let Some(gate) = self.start_gate.borrow_mut().take() else {
            return self
                .spawn(request)
                .map(ferrite_engine::session::SessionLifecycle::ready);
        };
        ferrite_engine::session::SessionLifecycle::background(move |_| {
            let words = gate.recv().unwrap_or_else(|_| "the gate closed".into());
            Err(std::io::Error::other(words))
        })
    }

    fn spawn(
        &mut self,
        request: ferrite_client::cockpit::SpawnRequest,
    ) -> std::io::Result<Box<dyn Session>> {
        if *self.fail.borrow() {
            return Err(std::io::Error::other("stub refused to spawn"));
        }
        let (tx, rx) = ferrite_core::doorbell::channel();
        self.streams.borrow_mut().push(tx.clone());
        self.spawned.borrow_mut().push(ProviderChoice {
            provider: request.provider,
            model: request.model.map(|model| model.to_string()),
        });
        self.spawned_modes
            .borrow_mut()
            .push(request.permission_mode.map(str::to_string));
        self.spawned_accounts.borrow_mut().push(request.account.clone());
        Ok(Box::new(Scripted {
            tx,
            rx,
            interrupts: self.interrupts.clone(),
            stopped: self.stopped.clone(),
            forks: self.forks.clone(),
            fail_fork: self.fail_fork.clone(),
            fail_send: self.fail_send.clone(),
            sent: self.sent.clone(),
            answered: self.answered.clone(),
            controls: self.controls.clone(),
            fail_control: self.fail_control.clone(),
            native_controls: self.native_controls.clone(),
            withheld: self.withheld.clone(),
            modes: self.modes.clone(),
            sandbox: self.sandbox.clone(),
            file_searches: self.file_searches.clone(),
            native_files: self.native_files.clone(),
            effort_answers: self.effort_answers.clone(),
            folds: self.folds.clone(),
        }))
    }
}

/// A file on disk named `file` in a scratch directory of its own: an
/// attachment must exist to be sent.
fn real_file(dir: &str, file: &str) -> std::path::PathBuf {
    let dir = scratch(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(file);
    std::fs::write(&path, b"x").unwrap();
    path
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("ferrite-view-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// A Spawner's session listing of `sessions`, found under no root.
fn found(sessions: Vec<ferrite_core::session_file::Candidate>) -> ferrite_core::session_file::Found {
    ferrite_core::session_file::Found {
        sessions,
        roots: Vec::new(),
    }
}

/// Hold this test's wall clock still, for a test that counts renders. The
/// executor's clock is stepped, but a nav row's age and a notice's turn
/// on the wall clock, at the machine's pace: one
/// turning inside a counted window (a loaded machine stretches the window
/// into real seconds) redraws until the real clock catches the stepped
/// one. Install before the Cockpit, so every stamp reads this time.
fn hold_wall_clock() -> ferrite_core::clock::ThreadFixture {
    // Mid-minute, so nothing that reads it sits on a turn.
    let at = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_791_399_990);
    ferrite_core::clock::ThreadFixture::install(at.into())
}

/// A turn that ended just now, dated as the log dates them: what the bell
/// lists a Thread for (`Store::last_activity`); an unused Thread has none.
fn did_something_now(core: &mut Cockpit, thread: ThreadKey) {
    core.fixture_did_something(thread, &ferrite_core::clock::now_stamp());
}

/// Every Thread's checkout says no branch, whatever branch this checkout
/// (the fixtures' workspace) is on: its card hugs its two lines.
fn without_checkouts(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) {
    view.update(cx, |view, cx| {
        let threads = view.cockpit.read(cx).threads();
        view.facts
            .set_branches(threads.into_iter().map(|thread| (thread, None)).collect());
        view.notify_part(parts::Part::Nav, cx);
    });
    cx.run_until_parked();
}

/// A folder in no git repository, for a Thread's checkout: git has nothing
/// to say of it, so no read of it starts git, and no test reads whatever
/// branch the checkout running the tests is on. Named as the folder the
/// tests run in, `ferrite-cockpit`, which its Project is named for.
fn plain_folder(name: &str) -> std::path::PathBuf {
    let dir = scratch(&format!("{name}-checkout")).join("ferrite-cockpit");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn cockpit(name: &str, panes: usize) -> (Cockpit, Fake) {
    cockpit_in(name, panes, &plain_folder(name))
}

/// `cockpit`, its Threads in `checkout`.
fn cockpit_in(name: &str, panes: usize, checkout: &std::path::Path) -> (Cockpit, Fake) {
    let fake = Fake::default();
    let dir = scratch(name);
    let store = Store::open(&dir).unwrap();
    let mut cockpit = Cockpit::new(store, Box::new(fake.clone()));
    // One moment for them all: the nav lists Threads alike in creation
    // order, however long the opening took.
    let now = ferrite_core::clock::now_stamp();
    for _ in 0..panes {
        let thread = cockpit
            .open(cockpit.first_machine(), Provider::Claude, WorkspaceChoice::Main { checkout: checkout.to_path_buf() })
            .unwrap();
        cockpit.fixture_did_something(thread, &now);
    }
    (cockpit, fake)
}

// Match main: Root mounts the toolkit selection layer, menus and dialogs.
// The window opens focused, as a launched one does; what is on screen
// is seen from its first frame.
fn add_cockpit_window(
    cx: &mut TestAppContext,
    build: impl FnOnce(&mut Window, &mut Context<CockpitView>) -> CockpitView,
) -> (Entity<CockpitView>, &mut gpui::VisualTestContext) {
    let (view, cx) = add_unfocused_cockpit_window(cx, build);
    cx.update(|window, _| window.activate_window());
    (view, cx)
}

/// `core`'s window with the production keys, at a laptop's size.
fn operated(core: Cockpit, cx: &mut TestAppContext) -> (Entity<CockpitView>, &mut gpui::VisualTestContext) {
    bind_production_keys(cx);
    let (view, cx) = add_cockpit_window(cx, |_, cx| CockpitView::new(core, cx));
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    (view, cx)
}

/// A Cockpit window that opens without the operator's focus.
fn add_unfocused_cockpit_window(
    cx: &mut TestAppContext,
    build: impl FnOnce(&mut Window, &mut Context<CockpitView>) -> CockpitView,
) -> (Entity<CockpitView>, &mut gpui::VisualTestContext) {
    let (root, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| build(window, cx));
        gpui::component::Root::new(
            cx.new(|cx| crate::cockpit_window::CockpitWindow::new(view, window, cx)),
            window,
            cx,
        )
    });
    let view = root.read_with(cx, |root, cx| {
        crate::cockpit_window::testing::cockpit(root.view(), cx)
    });
    (view, cx)
}

fn debug_bounds(
    cx: &mut gpui::VisualTestContext,
    id: String,
) -> Option<gpui::Bounds<gpui::Pixels>> {
    cx.debug_bounds(Box::leak(id.into_boxed_str()))
}

/// Wheel the scrolling `area` until `target` lies inside it and the
/// window, as the operator scrolls to what is off screen.
fn reveal(cx: &mut gpui::VisualTestContext, area: &str, target: &str) {
    for _ in 0..6 {
        let size = cx.update(|window, _| window.viewport_size());
        let space = bounds(cx, area.to_string());
        let clamp = |at: gpui::Pixels, low: gpui::Pixels, high: gpui::Pixels| {
            if at < low {
                low
            } else if at > high {
                high
            } else {
                at
            }
        };
        let space = gpui::Bounds::from_corners(
            gpui::point(
                clamp(space.left(), px(0.), size.width),
                clamp(space.top(), px(0.), size.height),
            ),
            gpui::point(
                clamp(space.right(), px(0.), size.width),
                clamp(space.bottom(), px(0.), size.height),
            ),
        );
        let at = bounds(cx, target.to_string());
        let along =
            |near: gpui::Pixels, far: gpui::Pixels, from: gpui::Pixels, to: gpui::Pixels| {
                if to > far {
                    far - to - px(8.)
                } else if from < near {
                    near - from + px(8.)
                } else {
                    px(0.)
                }
            };
        let dx = along(space.left(), space.right(), at.left(), at.right());
        let dy = along(space.top(), space.bottom(), at.top(), at.bottom());
        if dx == px(0.) && dy == px(0.) {
            return;
        }
        cx.simulate_event(gpui::ScrollWheelEvent {
            position: space.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(dx, dy)),
            ..Default::default()
        });
        cx.run_until_parked();
    }
    panic!("{target} never came into view in {area}");
}

fn bounds(cx: &mut gpui::VisualTestContext, id: String) -> gpui::Bounds<gpui::Pixels> {
    debug_bounds(cx, id.clone()).unwrap_or_else(|| panic!("missing {id}"))
}

/// Let the pump's timer fire: the test clock does not move on its own.
/// The operator's cmd-B override of the narrow-window rail (rule
/// 2.7.7): the full column stays open however narrow the window gets,
/// so a test can stand a narrow board beside it.
fn hold_nav_open(view: &gpui::Entity<CockpitView>, cx: &mut gpui::VisualTestContext) {
    view.update(cx, |view, _| view.columns.hold_nav_open(true));
}

/// Turn the panel off, for a test whose geometry is the board without
/// it: the panel shows at any width (SPEC §5.6), so a narrow window's
/// board, nav and Levels are otherwise the panel's business. In
/// memory only: the suite's windows share one settings file.
fn hide_panel(view: &gpui::Entity<CockpitView>, cx: &mut gpui::VisualTestContext) {
    view.update(cx, |view, cx| {
        view.prefs.settings.panel_shown = false;
        cx.notify();
    });
}

/// One answered turn on `stream`, the Thread then idle: no longer empty, so
/// its Composer is the conversation's one-row box, not the hero's two-row
/// one (`pane::composer::composer_card`).
fn spoken(fake: &Fake, stream: usize) {
    let streams = fake.streams.borrow();
    streams[stream]
        .send(SessionEvent::TextDelta {
            text: "Done.".into(),
        })
        .unwrap();
    streams[stream]
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Completed,
            cost_usd: None,
        })
        .unwrap();
}

/// The agent on `stream` works, and the window's next sweep comes round: what
/// it changed on disk is for the panel to follow.
fn agent_worked(view: &gpui::Entity<CockpitView>, fake: &Fake, stream: usize, cx: &mut gpui::VisualTestContext) {
    fake.streams.borrow()[stream]
        .send(SessionEvent::TextDelta { text: "Edited.".into() })
        .unwrap();
    view.update(cx, |view, cx| {
        view.sweep.fall_due(cx.background_executor().now());
        view.pump(cx);
    });
    cx.run_until_parked();
    tick(cx);
}

/// Open every settled turn's fold on Pane 0 (`DisclosureId::Turn`), for a
/// test whose subject is the work rows the fold hides.
fn open_folds(view: &gpui::Entity<CockpitView>, cx: &mut gpui::VisualTestContext) {
    view.update(cx, |view, cx| {
        let Some(thread) = view.panes[0].thread() else {
            return;
        };
        let prompts: Vec<_> = view
            .cockpit
            .read(cx)
            .thread(thread)
            .unwrap()
            .transcript()
            .blocks()
            .iter()
            .filter(|block| matches!(block.body, Body::Prompt(_)))
            .map(|block| pane::DisclosureId::Turn(block.id))
            .collect();
        for fold in prompts {
            if !view.panes[0].read(cx).tool_expanded(fold.clone()) {
                view.panes[0].update(cx, |pane, _| pane.toggle_tool(&fold));
            }
        }
        cx.notify();
    });
    tick(cx);
}

/// Press the running turn's live row, opening the trailing work it stands
/// for, for a test whose subject is those rows.
fn open_live(cx: &mut gpui::VisualTestContext) {
    let live = cx
        .debug_bounds("live-call")
        .or_else(|| cx.debug_bounds("live-thinking"))
        .expect("the live row")
        .center();
    cx.simulate_click(live, gpui::Modifiers::none());
    tick(cx);
}

/// The quotes and comments of `replies`, without where they came from.
fn quotes(replies: &[ferrite_core::replies::Reply]) -> Vec<(&str, &str)> {
    replies
        .iter()
        .map(|reply| (reply.quote.as_str(), reply.text.as_str()))
        .collect()
}

/// The words of the rows a Pane draws of `open`'s Main.
fn drawn_text(open: &ferrite_client::cockpit::ThreadView) -> String {
    let drawn = open.drawn(&ferrite_core::activity::Subject::Main).unwrap_or_default();
    ferrite_core::transcript::plain_text(&drawn.rows().collect::<Vec<_>>())
}

fn tick(cx: &mut gpui::VisualTestContext) {
    cx.executor()
        .advance_clock(Duration::from_millis(PUMP_MS * 4));
    cx.run_until_parked();
}

/// A second of frames, each drawn as the window asks for it: what a strip
/// still scrolling a tab into view needs to come to rest.
fn settles(cx: &mut gpui::VisualTestContext) {
    for _ in 0..60 {
        cx.executor().advance_clock(Duration::from_millis(16));
        cx.run_until_parked();
        cx.update(|window, cx| window.simulate_next_frame(cx));
        cx.run_until_parked();
    }
}

/// Run `verb` off `thread`'s nav row menu, pressing twice when the first
/// press only arms it.
fn press_nav_verb(
    view: &Entity<CockpitView>,
    thread: ThreadKey,
    verb: MenuVerb,
    cx: &mut gpui::VisualTestContext,
) {
    view.update_in(cx, |view, window, cx| {
        let row = view
            .context_rows(MenuTarget::Thread(thread), cx)
            .iter()
            .position(|row| matches!(row, Some((_, listed)) if *listed == verb))
            .expect("the nav row's menu has the verb");
        view.open_context_menu(MenuTarget::Thread(thread), gpui::point(px(600.), px(300.)), cx);
        view.press_menu_row(row, window, cx);
        if view.context_menu().is_some() {
            view.press_menu_row(row, window, cx);
        }
    });
    leap(cx, std::time::Duration::from_secs(1));
}

/// Connections, with Settings put up for it if it is not.
fn connections_view(
    view: &Entity<CockpitView>,
    cx: &mut gpui::VisualTestContext,
) -> Entity<ferrite_settings::connections::ConnectionsView> {
    view.update(cx, |view, cx| {
        if !view.settings_open(cx) {
            view.show_settings(cx);
        }
        view.connections(cx).unwrap()
    })
}

/// The groups the Connections page draws now.
fn connection_groups(
    view: &Entity<CockpitView>,
    cx: &mut gpui::VisualTestContext,
) -> Vec<settings::Group> {
    connections_view(view, cx)
        .update_in(cx, |connections, window, cx| connections.groups(window, cx))
}

/// What the Connections row button `id` does.
fn connection_act(
    view: &Entity<CockpitView>,
    id: &str,
    cx: &mut gpui::VisualTestContext,
) -> settings::WindowAct {
    connection_groups(view, cx)
        .into_iter()
        .flat_map(|group| group.rows)
        .find_map(|row| match row.control {
            settings::Control::ConnectionRow(row) => row
                .actions
                .into_iter()
                .find(|action| action.id.as_ref() == id)
                .map(|action| action.act),
            _ => None,
        })
        .expect(id)
}

/// The confirm of the Remove waiting on the Connections page.
fn connection_removal(
    view: &Entity<CockpitView>,
    cx: &mut gpui::VisualTestContext,
) -> settings::WindowAct {
    connection_groups(view, cx)
        .into_iter()
        .flat_map(|group| group.rows)
        .find_map(|row| match row.control {
            settings::Control::ConnectionRow(row) => row.removal.map(|(confirm, _)| confirm),
            _ => None,
        })
        .expect("a Remove waits for its confirm")
}

/// `thread`'s Panel tabs, in order, and the one it shows (ADR 0039).
fn panel_tabs(
    view: &gpui::Entity<CockpitView>,
    thread: ThreadKey,
    cx: &mut gpui::VisualTestContext,
) -> (Vec<super::surfaces::SurfaceId>, Option<super::surfaces::SurfaceId>) {
    view.read_with(cx, |view, _| {
        let tabs = view
            .panel
            .surfaces
            .get(thread)
            .map_or_else(|| vec![super::surfaces::SurfaceId::Overview], |state| state.tabs.clone());
        (tabs, view.active_surface(thread))
    })
}

/// Close the Panel tab drawn as `selector` the way a pointer does: a
/// middle click on it (the prototype's tabs carry no ×).
fn close_tab(selector: &str, cx: &mut gpui::VisualTestContext) {
    let tab = bounds(cx, selector.to_owned());
    cx.simulate_mouse_down(tab.center(), gpui::MouseButton::Middle, gpui::Modifiers::none());
    cx.simulate_mouse_up(tab.center(), gpui::MouseButton::Middle, gpui::Modifiers::none());
    tick(cx);
}

/// Opening `id` twice through `open` leaves one tab for it, shown: the
/// Panel's one door (`upsert_surface`).
fn opens_once(
    view: &gpui::Entity<CockpitView>,
    thread: ThreadKey,
    id: super::surfaces::SurfaceId,
    cx: &mut gpui::VisualTestContext,
    mut open: impl FnMut(&gpui::Entity<CockpitView>, &mut gpui::VisualTestContext),
) {
    for time in ["first", "second"] {
        open(view, cx);
        tick(cx);
        let (tabs, active) = panel_tabs(view, thread, cx);
        assert_eq!(
            tabs.iter().filter(|tab| **tab == id).count(),
            1,
            "{time} open of {id:?}: one tab in {tabs:?}"
        );
        assert_eq!(active.as_ref(), Some(&id), "{time} open shows it");
    }
}

/// Move the executor's clock `by` in one step, as a machine waking from
/// sleep does, then pump: a timer due in between fires once, at the new
/// time. `advance_clock` would instead run the pump every `PUMP_MS` of
/// the way, seconds of real time for a 30 s wait that asserts nothing.
fn leap(cx: &mut gpui::VisualTestContext, by: Duration) {
    cx.executor()
        .dispatcher()
        .as_test()
        .expect("a test executor")
        .scheduler()
        .clock()
        .advance(by);
    tick(cx);
}

/// Pump until `done`, waiting between looks for off-thread work (a git
/// read, a command, a Server's message) to land (`ferrite_core::doorbell`),
/// not for wall-clock time. Each look leaps the clock by `ENDED_POLL`, the
/// longest the window waits before it looks for what landed.
#[track_caller]
fn until(
    cx: &mut gpui::VisualTestContext,
    mut done: impl FnMut(&mut gpui::VisualTestContext) -> bool,
) {
    ferrite_core::doorbell::until("never happened", || {
        leap(cx, super::user_commands::ENDED_POLL);
        done(cx)
    });
}

/// As `until`, for what only the sweep finds (a file watcher rings no
/// doorbell): each look leaps past a sweep.
fn until_swept(
    cx: &mut gpui::VisualTestContext,
    mut done: impl FnMut(&mut gpui::VisualTestContext) -> bool,
) {
    let started = std::time::Instant::now();
    while !done(cx) {
        assert!(started.elapsed() < Duration::from_secs(60), "no sweep found it");
        std::thread::sleep(Duration::from_millis(10));
        leap(cx, Duration::from_secs(2));
    }
}

/// Pump past the alerts' delay: whatever still stands has rung (ADR
/// 0017).
fn ring(cx: &mut gpui::VisualTestContext) {
    cx.executor()
        .advance_clock(ferrite_nav::notifications::ALERT_DELAY);
    tick(cx);
}

fn decision(id: &str) -> SessionEvent {
    SessionEvent::DecisionRequested {
        decision: Decision {
            delivery: Default::default(),
            kind: Default::default(),
            policy: Default::default(),
            id: id.into(),
            tool_use_id: "toolu_1".into(),
            tool_name: "Write".into(),
            description: "ferrite-perm.txt".into(),
            input: serde_json::Value::Null,
            suggestions: vec![],
        },
    }
}

/// A PR whose checks are mixed — one Actions job failing, one passing,
/// and a posted commit status beside them.
fn pr_with_checks() -> ferrite_core::pull_request::PullRequest {
    use ferrite_core::pull_request::{Check, CheckState, PrState, PullRequest};
    let run = |name: &str, workflow: Option<&str>, state, detail: &str, url: Option<&str>| Check {
        name: name.to_string(),
        workflow: workflow.map(str::to_string),
        state,
        detail: detail.to_string(),
        url: url.map(str::to_string),
    };
    PullRequest {
        number: 48,
        state: PrState::Open,
        draft: false,
        url: Some("https://github.com/o/r/pull/48".into()),
        title: None,
        checks: Some(CheckState::Failing),
        runs: vec![
            run(
                "test (windows-latest)",
                Some("CI"),
                CheckState::Failing,
                "failure",
                Some("https://github.com/o/r/actions/runs/1"),
            ),
            run("fmt", Some("CI"), CheckState::Passing, "success", None),
            run(
                "codecov/patch",
                None,
                CheckState::Pending,
                "pending",
                Some("https://codecov.io/x"),
            ),
        ],
        conflicting: false,
    }
}

fn question(id: &str) -> SessionEvent {
    SessionEvent::DecisionRequested {
        decision: Decision {
            delivery: Default::default(),
            kind: ferrite_core::DecisionKind::Questions(vec![ferrite_core::questions::Question {
                id: None,
                question: "Which approach?".into(),
                header: "Approach".into(),
                multi_select: false,
                secret: false,
                allow_other: true,
                options: vec![
                    ferrite_core::questions::Choice {
                        label: "Rewrite".into(),
                        description: "Start over".into(),
                        preview: None,
                    },
                    ferrite_core::questions::Choice {
                        label: "Patch".into(),
                        description: "Smallest change".into(),
                        preview: None,
                    },
                ],
            }]),
            policy: Default::default(),
            id: id.into(),
            tool_use_id: "toolu_q".into(),
            tool_name: "AskUserQuestion".into(),
            description: String::new(),
            input: serde_json::json!({
                "questions": [{
                    "question": "Which approach?",
                    "header": "Approach",
                    "multiSelect": false,
                    "options": [
                        {"label": "Rewrite", "description": "Start over"},
                        {"label": "Patch", "description": "Smallest change"}
                    ]
                }]
            }),
            suggestions: vec![],
        },
    }
}

/// The two Threads of a cockpit, in creation order. Pane order follows a
/// HashMap, so tests about park order must not read it off the grid.
fn created(
    view: &gpui::Entity<CockpitView>,
    cx: &mut gpui::VisualTestContext,
) -> (ThreadKey, ThreadKey) {
    view.read_with(cx, |view, _| {
        let mut ids: Vec<ThreadKey> = view.panes.iter().filter_map(|pane| pane.thread()).collect();
        ids.sort();
        (ids[0], ids[1])
    })
}

/// A repo with one commit — `git worktree add` needs a commit to branch
/// from, so a bare init is not enough.
/// A git repo with one root commit, inside an already-scratched base.
fn repo_in(base: &std::path::Path) -> std::path::PathBuf {
    let dir = base.join("repo");
    std::fs::create_dir_all(&dir).unwrap();
    for args in [
        vec!["init", "-q"],
        vec!["config", "user.email", "operator@example.invalid"],
        vec!["config", "user.name", "operator"],
        vec!["commit", "-q", "--allow-empty", "-m", "root"],
    ] {
        let out = std::process::Command::new("git")
            .args(&args)
            .current_dir(&dir)
            .output()
            .expect("git");
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }
    dir
}

/// The band's key path in the ComposerMenu grammar the tests must bind
/// themselves — production loads it from the keymap table.
fn bind_band_keys(cx: &mut TestAppContext) {
    cx.update(|cx| {
        cx.bind_keys([
            KeyBinding::new("enter", Submit, None),
            KeyBinding::new("tab", BandCycle, None),
            KeyBinding::new("up", MenuPrevious, Some("ComposerMenu")),
            KeyBinding::new("down", MenuNext, Some("ComposerMenu")),
            KeyBinding::new("enter", MenuPick, Some("ComposerMenu")),
            KeyBinding::new("escape", MenuDismiss, Some("ComposerMenu")),
        ]);
    });
}

/// A repo on `trunk` with `main` and `topic/spare` as plain branches
/// and one hand-made worktree, `wt-feature`, on `feature/wt` — every
/// shape the workspace chip must tell apart, normalised off whatever
/// this machine's `git init` called its first branch.
fn repo_with_worktree_and_branches(base: &std::path::Path) -> std::path::PathBuf {
    let repo = repo_in(base);
    let worktree = base.join("wt-feature");
    let worktree = worktree.to_str().unwrap();
    for args in [
        vec!["branch", "-M", "trunk"],
        vec!["branch", "main"],
        vec!["branch", "topic/spare"],
        vec!["worktree", "add", "-q", worktree, "-b", "feature/wt"],
    ] {
        let out = std::process::Command::new("git")
            .args(&args)
            .current_dir(&repo)
            .output()
            .expect("git");
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }
    repo
}

fn step(cx: &mut gpui::VisualTestContext, ms: u64) {
    cx.executor().advance_clock(Duration::from_millis(ms));
    cx.run_until_parked();
}

/// The on-screen position of a byte in one Block's first text run in
/// the first Pane — where a test aims the mouse (#27). TextLayout
/// records screen-space geometry, so no scroll math is needed.
fn caret(
    view: &gpui::Entity<CockpitView>,
    cx: &mut gpui::VisualTestContext,
    block: usize,
    byte: usize,
) -> gpui::Point<gpui::Pixels> {
    caret_in(0, view, cx, block, byte)
}

/// `caret` in Pane `pane`.
fn caret_in(
    pane: usize,
    view: &gpui::Entity<CockpitView>,
    cx: &mut gpui::VisualTestContext,
    block: usize,
    byte: usize,
) -> gpui::Point<gpui::Pixels> {
    cx.update(|window, cx| {
        let view = view.read(cx);
        let thread = view.panes[pane].thread().unwrap();
        let blocks = view
            .cockpit
            .read(cx)
            .thread(thread)
            .unwrap()
            .activity()
            .subject(&view.panes[pane].read(cx).selected)
            .unwrap()
            .transcript()
            .blocks();
        let current = &blocks[block];
        let (id, item, paragraphs, text) = if current.markdown.is_some() {
            let start = (0..=block)
                .rev()
                .take_while(|index| blocks[*index].markdown.is_some())
                .last()
                .unwrap();
            let text = match &current.body {
                ferrite_core::transcript::Body::Paragraph { spans } => spans
                    .iter()
                    .map(|span| span.text.as_str())
                    .collect::<String>(),
                _ => current.markdown.clone().unwrap(),
            };
            (
                format!(
                    "markdown-{}-{:?}",
                    view.panes[pane].read(cx).text_namespace(),
                    current.markdown_run.unwrap_or(blocks[start].id)
                ),
                block - start,
                blocks[start..]
                    .iter()
                    .take_while(|block| block.markdown.is_some())
                    .count(),
                text,
            )
        } else {
            let text = view
                .selection
                .registered(thread.thread())
                .into_iter()
                .find(|(id, ordinal, _, _)| *id == current.id && *ordinal == 0)
                .unwrap()
                .3;
            (
                format!(
                    "literal-{}-{:?}-0",
                    view.panes[pane].read(cx).text_namespace(),
                    current.id
                ),
                0,
                1,
                text,
            )
        };
        ferrite_pane::rich::testing::caret(&id, item, paragraphs, &text, byte, window, cx)
            .expect("a rendered native caret")
    })
}

fn clipboard(cx: &mut gpui::VisualTestContext) -> Option<String> {
    cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
}

/// A repeated press at the same spot, as the platform reports it: the
/// second or third press of a multi-click carries its count.
fn press(cx: &mut gpui::VisualTestContext, position: gpui::Point<Pixels>, count: usize) {
    cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position,
        modifiers: gpui::Modifiers::none(),
        click_count: count,
        first_mouse: false,
    });
}

/// The production key table, loaded whole in the mac spelling — so the
/// popovers' same-depth tie-breaks are tested against exactly the order
/// launch binds.
fn bind_production_keys(cx: &mut TestAppContext) {
    cx.update(|cx| {
        // Launch initializes the toolkit before binding Ferrite’s keys.
        ferrite_pane::pane::init_components(cx);
        let table = ferrite_ui::keymap::bindings(ferrite_ui::keymap::Platform::Mac);
        let bindings = ferrite_frame::keys::load(table, cx);
        cx.bind_keys(bindings);
    });
}

/// The comp's own slash-menu rows (PromptBox state 02), as a Session
/// would announce them.
fn menu_commands() -> Vec<ferrite_core::SessionCommand> {
    [
        ("code-review", "review branch vs main"),
        ("commit", "stage + commit this pane's diff"),
        ("compact", "summarize context"),
        ("to-tickets", "plan → GitHub issues"),
    ]
    .into_iter()
    .map(|(name, description)| ferrite_core::SessionCommand {
        name: name.into(),
        description: description.into(),
        path: None,
        source: None,
    })
    .collect()
}

/// A binding checkout holding a couple of plain files for the `@` menu.
fn checkout_with_files(base: &std::path::Path) -> std::path::PathBuf {
    let checkout = base.join("checkout");
    std::fs::create_dir_all(checkout.join("src")).unwrap();
    std::fs::write(checkout.join("README.md"), "r\n").unwrap();
    std::fs::write(checkout.join("src").join("lib.rs"), "l\n").unwrap();
    checkout
}

/// One Thread of `provider` bound to a checkout with files to mention.
fn bound_cockpit(name: &str, provider: Provider) -> (Cockpit, Fake, std::path::PathBuf) {
    bound_cockpit_as(name, provider, ferrite_core::MachineKey(None))
}

/// `bound_cockpit`, standing in for the machine saved as `saved_as`.
fn bound_cockpit_as(
    name: &str,
    provider: Provider,
    saved_as: ferrite_core::MachineKey,
) -> (Cockpit, Fake, std::path::PathBuf) {
    let base = scratch(name);
    let checkout = checkout_with_files(&base);
    let fake = Fake::default();
    let store = Store::open(base.join("threads")).unwrap();
    let mut cockpit = Cockpit::new_saved_as(store, Box::new(fake.clone()), saved_as);
    cockpit
        .open(
            cockpit.first_machine(),
            provider,
            WorkspaceChoice::Main {
                checkout: checkout.clone(),
            },
        )
        .unwrap();
    (cockpit, fake, checkout)
}

fn composer_text(view: &gpui::Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> String {
    view.read_with(cx, |view, cx| {
        view.panes[0].read(cx).composer.read(cx).text().to_string()
    })
}
