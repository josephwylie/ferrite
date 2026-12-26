//! What covers the Thread takes its keys. Every key the window binds is
//! pressed under everything that can cover the Thread, and none may change
//! the Thread behind it.
//!
//! Neither side is a list kept here. The keys are the key table's rows that
//! act wherever the keyboard is (`window_rows`). The covers are what those
//! keys and the palette's rows put over the Thread (`covers`), and beside
//! them the sheets that only a press opens (`PRESSED`).
use super::*;
use crate::cockpit::destination::Shows;
use crate::cockpit::sheets::Sheet;
use crate::cockpit::surfaces::SurfaceId;
use crate::palette::PaletteScope;
use ferrite_core::factory_board::{Board, Status};
use ferrite_ui::keymap::{self, Platform, COCKPIT, NO_TEXT_FIELD};
use gpui::VisualTestContext;
use std::collections::{BTreeMap, BTreeSet};
use std::mem::{discriminant, Discriminant};

/// The keys that show another conversation, from under a cover too: the
/// operator says where to go, and the Thread they leave stays as it was.
const GO_ELSEWHERE: [&str; 17] = [
    "cockpit::FocusThread1",
    "cockpit::FocusThread2",
    "cockpit::FocusThread3",
    "cockpit::FocusThread4",
    "cockpit::FocusThread5",
    "cockpit::FocusThread6",
    "cockpit::FocusThread7",
    "cockpit::FocusThread8",
    "cockpit::FocusThread9",
    "cockpit::GoBack",
    "cockpit::GoForward",
    "cockpit::NewThread",
    "cockpit::NewWorktreeThread",
    "cockpit::NextDecision",
    "cockpit::NextThread",
    "cockpit::PreviousThread",
    "cockpit::ReopenThread",
];

/// A row of the key table that the window answers wherever the keyboard is,
/// or wherever no text field has it.
struct Row {
    key: String,
    action: &'static str,
    off_the_fields: bool,
}

fn window_rows() -> Vec<Row> {
    keymap::bindings(Platform::Mac)
        .into_iter()
        .filter(|(_, _, context)| matches!(*context, None | Some(COCKPIT | NO_TEXT_FIELD)))
        .map(|(key, action, context)| Row { key, action, off_the_fields: context == Some(NO_TEXT_FIELD) })
        .collect()
}

/// How the operator puts a cover up.
enum Cover {
    Key(String, &'static str),
    PaletteRow(String),
    Pressed(&'static str, fn(&mut World)),
}

impl std::fmt::Display for Cover {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Cover::Key(_, action) => write!(f, "{action}"),
            Cover::PaletteRow(name) => write!(f, "the palette's {name:?}"),
            Cover::Pressed(name, _) => write!(f, "{name}"),
        }
    }
}

/// The sheets no key and no row of the palette opens, but for the one that
/// copies a Project to another machine, which takes a second machine.
const PRESSED: [Cover; 5] = [
    Cover::Pressed("the New task sheet", |world| {
        world.open_task();
        world.update(|view, _, cx| view.open_new_task(cx));
    }),
    Cover::Pressed("the Rework sheet", |world| {
        world.open_task();
        world.update(|view, _, cx| view.open_direct_sheet(ferrite_factory::direct::DirectSheet::Rework, cx));
    }),
    Cover::Pressed("the sign-in sheet", |world| {
        world.update(|view, _, cx| view.account_sheet(None, cx));
    }),
    Cover::Pressed("the self-hosted server sheet", |world| {
        world.update(|view, _, cx| view.endpoint_sheet(ferrite_settings::endpoint::Purpose::Add, None, cx));
    }),
    Cover::Pressed("the drawing sheet", |world| {
        let image = scratch("key-sweep-drawing").with_extension("png");
        image::RgbaImage::new(12, 8).save(&image).unwrap();
        world.update(|view, _, cx| {
            let composer = view.panes[view.board_pane(cx)].composer(cx);
            composer.update(cx, |composer, cx| composer.add_local_files(&[image.clone()], cx));
            view.draw_on_image(composer, &ferrite_pane::composer::DrawOn(image), cx);
        });
    }),
];

/// What covers the Thread, by kind: two ways to open Settings are one cover.
type Kind = (Option<Discriminant<Shows>>, Option<Discriminant<Sheet>>, bool, bool);

/// The cover, what has the keyboard, and what the board shows.
type Stands = (Option<Kind>, Option<FocusHandle>, Option<PaneIdentity>);

/// A window on a Thread with something of each sort to lose: a running turn,
/// a draft, a selection, a page to scroll and a Panel of two tabs.
struct World<'a> {
    view: Entity<CockpitView>,
    fake: Fake,
    thread: ThreadKey,
    beside: ThreadKey,
    stood: Option<(String, Stands)>,
    cx: &'a mut VisualTestContext,
}

impl<'a> World<'a> {
    fn new(cx: &'a mut TestAppContext) -> Self {
        // Nine others for ⌘1 to ⌘9, one that asks for ⌘D, one parked for ⌘O.
        let (mut core, fake) = cockpit("key-sweep", 11);
        *fake.native_controls.borrow_mut() = true;
        let threads = core.threads();
        core.close(PaneIdentity::Thread(threads[10])).now().unwrap();
        let project = core.project_of(threads[0]).unwrap().project();
        let task = super::direction::task(project, Status::Approval, serde_json::json!({ "result": "Checks pass" }));
        core.fixture_factory(Board { tasks: vec![task], ..Default::default() });
        let (view, cx) = operated(core, cx);
        // A jump to the transcript's start lands at once.
        cx.simulate_system_reduce_motion(true);
        cx.write_to_clipboard(ClipboardItem::new_string("pasted".into()));
        fake.streams.borrow()[0].send(decision("elsewhere")).unwrap();
        let prose = SessionEvent::TextDelta { text: "A line to read.\n\n".repeat(50) };
        fake.streams.borrow()[9].send(prose).unwrap();
        tick(cx);
        let mut world = World { view, fake, thread: threads[9], beside: threads[1], stood: None, cx };
        world.update(|view, _, cx| {
            view.land_on_thread(threads[9], cx);
            view.upsert_surface(threads[9], SurfaceId::Files, cx);
            view.upsert_surface(threads[9], SurfaceId::Overview, cx);
            view.panes[view.board_pane(cx)]
                .composer(cx)
                .update(cx, |composer, cx| composer.set("an unsent draft".into(), cx));
        });
        world
    }

    fn update(&mut self, act: impl FnOnce(&mut CockpitView, &mut Window, &mut Context<CockpitView>)) {
        self.view.update_in(self.cx, act);
        tick(self.cx);
    }

    fn open_task(&mut self) {
        self.update(|view, _, cx| view.open_task(view.cockpit.read(cx).first_machine(), "t-1", cx));
    }

    /// The Thread on the board with nothing over it, a passage of it
    /// selected, its transcript read to the middle.
    fn uncover(&mut self) {
        let (thread, beside) = (self.thread, self.beside);
        if self.cx.did_prompt_for_paths() {
            self.cx.simulate_path_prompt_response(|_| None);
        }
        self.update(|view, window, cx| {
            view.close_popup(cx);
            view.close_palette(cx);
            view.floats.shortcuts = None;
            view.hide_sheet(cx);
            view.leave_destination();
            view.nav_view.update(cx, |nav, cx| nav.leave(window, cx));
            // Somewhere to go back to, and forward.
            for thread in [beside, thread, beside] {
                view.land_on_thread(thread, cx);
                view.tend_history(cx);
            }
            view.step_history(-1, window, cx);
        });
        self.update(|view, _, cx| {
            let transcript = view.panes[view.board_pane(cx)].read(cx).transcript().unwrap();
            let scroll = transcript.read(cx).scroll();
            scroll.set_offset(gpui::point(px(0.), -scroll.max_offset().y / 2.));
            ferrite_pane::rich::testing::select_all(cx);
        });
    }

    fn open(&mut self, cover: &Cover) {
        self.uncover();
        match cover {
            Cover::Key(key, _) => self.cx.simulate_keystrokes(key),
            Cover::PaletteRow(name) => self.update(|view, window, cx| {
                let rows = view.palette_inputs(PaletteScope::All, window, cx);
                // One run before this one may have ended its offer.
                if let Some(row) = rows.into_iter().find(|row| row.name == name.as_str()) {
                    view.run_palette_act(row.act, window, cx);
                }
            }),
            Cover::Pressed(_, press) => press(self),
        }
        tick(self.cx);
    }

    /// Under `cover`, which has the keyboard: put up again once the last key
    /// moved either.
    fn stand_under(&mut self, cover: &Cover) {
        let stands = (cover.to_string(), self.stands());
        if self.stood.as_ref() != Some(&stands) {
            self.open(cover);
            self.stood = Some((stands.0, self.stands()));
        }
        assert!(self.covered().is_some(), "{cover} covers the Thread");
        assert_eq!(self.shown(), Some(PaneIdentity::Thread(self.thread)), "the Thread under {cover}");
    }

    fn stands(&mut self) -> Stands {
        let focus = self.cx.update(|window, cx| window.focused(cx));
        (self.covered(), focus, self.shown())
    }

    fn shown(&mut self) -> Option<PaneIdentity> {
        self.view.read_with(self.cx, |view, cx| view.cockpit.read(cx).roster().focused())
    }

    /// What is up over the board, whether or not the view takes it to cover
    /// the Thread.
    fn up(&mut self) -> Kind {
        self.view.read_with(self.cx, |view, cx| {
            (
                view.destination.as_ref().map(|over| discriminant(&over.shows)),
                view.sheets.read(cx).up().map(discriminant),
                view.floats.palette.is_some(),
                view.floats.shortcuts.is_some(),
            )
        })
    }

    fn covered(&mut self) -> Option<Kind> {
        let up = self.up();
        self.view.read_with(self.cx, |view, cx| view.thread_covered(cx)).then_some(up)
    }

    /// The keyboard on a control that takes no text, where the cover has one.
    fn leave_the_fields(&mut self) {
        for _ in 0..12 {
            let typing = self.cx.update(|window, _| {
                let within = window.context_stack();
                within.iter().any(|context| context.contains("Composer") || context.contains("Input"))
            });
            if !typing {
                return;
            }
            self.cx.simulate_keystrokes("tab");
        }
    }

    /// All of the Thread that a key could change.
    fn thread(&mut self) -> Vec<(&'static str, String)> {
        let (thread, fake) = (self.thread, self.fake.clone());
        let picking = self.cx.did_prompt_for_paths();
        self.view.read_with(self.cx, |view, cx| {
            let Some(index) = view.pane_for(thread) else {
                return vec![("open", "false".into())];
            };
            let pane = view.panes[index].read(cx);
            let transcript = pane.transcript().unwrap().read(cx);
            let scroll = transcript.scroll();
            let tabs = view.panel.surfaces.get(thread).map(|state| &state.tabs);
            let files = view.tools.files.read(cx).working_sets().find(|(key, _)| *key == thread);
            vec![
                ("open", "true".into()),
                ("the draft", format!("{:?}", pane.composer.read(cx).content())),
                ("the prompts sent", format!("{:?}", fake.sent.borrow())),
                ("the answers given", format!("{:?}", fake.answered.borrow())),
                ("the controls used", format!("{:?}", fake.controls.borrow())),
                ("the interrupts", format!("{:?}", fake.interrupts.borrow())),
                ("the file picker is up", picking.to_string()),
                ("the Panel", format!("{:?}", (view.panel_open(thread), tabs, view.active_surface(thread)))),
                ("its files", format!("{files:?}")),
                ("the details are open", pane.details.is_open().to_string()),
                ("the find bar is open", transcript.find_open().to_string()),
                // In quarters: a new text size moves it by less, a page by more.
                ("how far it is read, of 4", (-scroll.offset().y / scroll.max_offset().y * 4.).round().to_string()),
            ]
        })
    }
}

/// Everything the window's keys and the palette's rows put over the Thread,
/// and what only a press does.
fn covers(cx: &mut TestAppContext) -> Vec<Cover> {
    let mut world = World::new(cx);
    let keys = window_rows().into_iter().map(|row| Cover::Key(row.key, row.action));
    let rows = world.view.update_in(world.cx, |view, window, cx| view.palette_inputs(PaletteScope::All, window, cx));
    let rows = rows.into_iter().map(|row| Cover::PaletteRow(row.name.to_string()));
    let mut found: Vec<(Kind, Cover)> = Vec::new();
    for cover in keys.chain(rows).chain(PRESSED) {
        world.open(&cover);
        match world.covered() {
            Some(kind) if found.iter().all(|(known, _)| *known != kind) => found.push((kind, cover)),
            Some(_) => {}
            None => {
                assert!(!matches!(cover, Cover::Pressed(..)), "{cover} covers the Thread");
                assert_eq!(world.up(), (None, None, false, false), "what {cover} puts up covers the Thread");
            }
        }
    }
    found.into_iter().map(|(_, cover)| cover).collect()
}

/// The sweep in four, which run beside each other: whole, it is too long for
/// one test. Each finds every cover and takes its share.
fn no_window_key_reaches_the_thread_under(share: usize, cx: &mut TestAppContext) {
    let covers: Vec<Cover> = covers(cx).into_iter().skip(share).step_by(4).collect();
    let rows = window_rows();
    let mut presses = covers.iter().flat_map(|cover| rows.iter().map(move |row| (cover, row))).peekable();
    let mut reached = BTreeMap::new();
    let mut went = BTreeSet::new();
    while presses.peek().is_some() {
        // A key that reaches the Thread leaves it changed: the rest are
        // pressed in a new window, and that key is not pressed again.
        let mut world = World::new(cx);
        for (cover, Row { key, action, off_the_fields }) in presses.by_ref() {
            if reached.contains_key(key) {
                continue;
            }
            world.stand_under(cover);
            if *off_the_fields {
                world.leave_the_fields();
            }
            let (before, shown) = (world.thread(), world.shown());
            world.cx.simulate_keystrokes(key);
            tick(world.cx);
            if world.shown() != shown {
                went.insert(*action);
            }
            let after = world.thread();
            if let Some(((what, was), (_, is))) = before.iter().zip(&after).find(|(before, after)| before != after) {
                reached.insert(key, format!("{key} ({action}) under {cover}: {what}: {was} became {is}"));
                break;
            }
        }
    }
    assert!(
        reached.is_empty(),
        "{} window keys reach the Thread under {} covers:\n{}",
        reached.len(),
        covers.len(),
        reached.into_values().collect::<Vec<_>>().join("\n")
    );
    assert_eq!(went, BTreeSet::from(GO_ELSEWHERE), "the keys that show another conversation");
}

#[gpui::test]
fn no_window_key_reaches_the_thread_under_the_first_covers(cx: &mut TestAppContext) {
    no_window_key_reaches_the_thread_under(0, cx);
}

#[gpui::test]
fn no_window_key_reaches_the_thread_under_the_second_covers(cx: &mut TestAppContext) {
    no_window_key_reaches_the_thread_under(1, cx);
}

#[gpui::test]
fn no_window_key_reaches_the_thread_under_the_third_covers(cx: &mut TestAppContext) {
    no_window_key_reaches_the_thread_under(2, cx);
}

#[gpui::test]
fn no_window_key_reaches_the_thread_under_the_fourth_covers(cx: &mut TestAppContext) {
    no_window_key_reaches_the_thread_under(3, cx);
}

/// The list is beside a page in the board's place, not under it: with the
/// keyboard in it, ⌘W parks the Thread its cursor is on.
#[gpui::test]
fn the_list_beside_a_page_keeps_its_keys(cx: &mut TestAppContext) {
    let (core, _fake) = cockpit("key-list-beside", 2);
    let (view, cx) = operated(core, cx);
    tick(cx);
    cx.simulate_keystrokes("cmd-shift-u");
    tick(cx);
    cx.simulate_keystrokes("cmd-shift-e");
    tick(cx);
    let on = view.read_with(cx, |view, cx| view.nav_view.read(cx).cursor.clone().map(|cursor| cursor.item));
    let Some(ferrite_nav::NavItem::Thread(thread)) = on else {
        panic!("the cursor is on a Thread: {on:?}");
    };
    cx.simulate_keystrokes("cmd-w");
    tick(cx);
    view.read_with(cx, |view, cx| {
        assert!(view.cockpit.read(cx).thread(thread).is_none(), "the cursor's Thread parked");
    });
}
