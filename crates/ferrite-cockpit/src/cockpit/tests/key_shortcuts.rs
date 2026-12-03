//! Shortcuts that open or jump to threads.
use super::operator::Operator;
use super::*;

fn row(thread: ThreadKey) -> String {
    format!("nav-thread-{}", thread.thread().get())
}

/// A window wide enough that the nav stands open beside the board.
fn opened(core: Cockpit, fake: &Fake, cx: &mut TestAppContext) -> Operator {
    let mut op = Operator::open(cx, core, fake);
    op.resize(1600., 900.);
    op
}

/// `core` and a second Project, `elsewhere` (the scratch folder), with
/// the titles of the first Thread's Project and of `elsewhere`.
fn two_projects(name: &str) -> (Cockpit, Fake, String, String) {
    let (mut core, fake) = cockpit(name, 1);
    let elsewhere = core
        .register_project(core.first_machine(), &std::env::temp_dir().canonicalize().unwrap())
        .now().unwrap();
    let here = core.project_of(core.threads()[0]).expect("a bound Thread");
    assert_ne!(here, elsewhere);
    let title = |project| core.project(project).unwrap().title.clone();
    let (here, elsewhere) = (title(here), title(elsewhere));
    (core, fake, here, elsewhere)
}

/// Run the palette's command that reads `words`.
fn command(op: &mut Operator, words: &str) {
    op.press("cmd-k");
    op.type_text(words);
    op.press("enter");
}

/// The shown draft's Project, as its hero names it.
fn draft_project(op: &mut Operator) -> String {
    assert!(op.shows("draft-empty"), "a draft is shown");
    op.text("start-hero-project").join(" ")
}

/// AC3, one Thread at a time: ⌘D puts the Thread that needs answering on
/// screen in place of the one the operator was reading.
#[gpui::test]
fn one_key_shows_the_thread_that_needs_answering(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("jump-solo", 3);
    let threads = core.threads();
    let mut op = opened(core, &fake, cx);
    op.click(&row(threads[0]));
    op.hear_on(2, decision("perm_03"));
    let shown = |op: &mut Operator| -> Vec<ThreadKey> {
        threads
            .iter()
            .copied()
            .filter(|thread| op.shows(&format!("pane-root-{}", thread.thread().get())))
            .collect()
    };
    assert_eq!(shown(&mut op), [threads[0]]);

    op.press("cmd-d");

    assert_eq!(shown(&mut op), [threads[2]], "the waiting Thread alone is on screen");
}

/// #20: cmd-t is the browser-tab spelling of a new Thread, and cmd-n —
/// the original — still works beside it. Both keys ride the same
/// cockpit::NewThread; the keymap table carries both rows.
#[gpui::test]
fn cmd_t_opens_a_new_thread_and_cmd_n_still_does(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("cmd-t", 1);
    let mut op = Operator::open(cx, core, &fake);
    assert!(!op.shows("draft-empty"), "the Thread is shown");

    op.press("cmd-t");
    assert!(op.shows("draft-empty"), "cmd-t opened a draft");
    op.type_text("begun");

    // cmd-n reaches the same action; with that draft still up it
    // re-focuses it rather than stacking a second.
    op.press("cmd-n");
    assert!(op.shows("draft-empty"));
    assert_eq!(op.draft(), "begun", "and cmd-n reuses the standing draft");
}

/// cmd-t on a Thread opens the new draft in that Thread's Project, not
/// wherever the last draft ran: the operator is in that Project now.
#[gpui::test]
fn cmd_t_from_a_thread_starts_in_its_project(cx: &mut TestAppContext) {
    let (core, fake, here, elsewhere) = two_projects("cmd-t-project");
    let mut op = Operator::open(cx, core, &fake);
    command(&mut op, &format!("New thread in {elsewhere}"));
    assert_eq!(draft_project(&mut op), elsewhere, "the last draft ran elsewhere");
    op.press("cmd-w");
    assert!(!op.shows("draft-empty"), "back on the Thread");

    op.press("cmd-t");
    assert_eq!(draft_project(&mut op), here);
}

/// The Thread cmd-t is pressed on outranks the nav filter: the operator
/// is in that Thread's Project, whatever the nav is narrowed to.
#[gpui::test]
fn cmd_t_from_a_thread_outranks_the_nav_filter(cx: &mut TestAppContext) {
    let (core, fake, here, elsewhere) = two_projects("cmd-t-over-filter");
    let mut op = Operator::open(cx, core, &fake);
    command(&mut op, &format!("Filter: {elsewhere}"));

    op.press("cmd-t");
    assert_eq!(draft_project(&mut op), here);
}

/// A draft left standing in another Project follows cmd-t to the
/// Thread the operator is in: the one it was pressed on, or, pressed on
/// the draft itself, the Thread focus last left.
#[gpui::test]
fn cmd_t_from_a_thread_brings_the_standing_draft_to_its_project(cx: &mut TestAppContext) {
    let (core, fake, here, elsewhere) = two_projects("cmd-t-standing-draft");
    let thread = core.threads()[0];
    let mut op = opened(core, &fake, cx);
    command(&mut op, &format!("New thread in {elsewhere}"));
    assert_eq!(draft_project(&mut op), elsewhere);

    op.press("cmd-t");
    assert_eq!(
        draft_project(&mut op),
        here,
        "pressed on the draft, it follows the Thread focus last left"
    );

    command(&mut op, &format!("New thread in {elsewhere}"));
    assert_eq!(draft_project(&mut op), elsewhere);
    op.click(&row(thread));
    assert!(!op.shows("draft-empty"), "the Thread is shown, the draft standing");
    op.press("cmd-t");
    assert_eq!(
        draft_project(&mut op),
        here,
        "pressed on the Thread, it follows"
    );
}

/// What the Composer holds after `hello`, ctrl-a and `x`, with
/// `platform`'s whole key table bound as launch binds it.
fn typed_over_ctrl_a(
    platform: ferrite_ui::keymap::Platform,
    name: &str,
    cx: &mut TestAppContext,
) -> String {
    let (core, fake) = cockpit(name, 1);
    let mut op = Operator::open_on(cx, core, &fake, platform);
    op.type_text("hello");
    op.press("ctrl-a");
    op.type_text("x");
    op.draft()
}

/// Windows and Linux: ctrl-a in a text field selects all of it, so what
/// is typed next replaces it.
#[gpui::test]
fn ctrl_a_selects_the_whole_line_off_macos(cx: &mut TestAppContext) {
    let text = typed_over_ctrl_a(ferrite_ui::keymap::Platform::Windows, "ctrl-a-windows", cx);
    assert_eq!(text, "x");
}

/// macOS: ctrl-a is the Emacs line start (⌘A selects all), so what is
/// typed next goes in front.
#[gpui::test]
fn ctrl_a_goes_to_the_line_start_on_macos(cx: &mut TestAppContext) {
    let text = typed_over_ctrl_a(ferrite_ui::keymap::Platform::Mac, "ctrl-a-mac", cx);
    assert_eq!(text, "xhello");
}
