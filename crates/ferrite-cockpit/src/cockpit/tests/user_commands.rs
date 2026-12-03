//! The operator's own palette commands and keys (ADR 0024).
use super::operator::Operator;
use super::*;
use ferrite_core::settings::Settings;
use ferrite_core::user_commands::{Output, Run, UserCommand};

/// A launch on `core` that reads `settings` from its settings.json.
/// The panel stands shown, as in every suite's window.
fn configured(name: &str, core: Cockpit, fake: &Fake, mut settings: Settings, cx: &mut TestAppContext) -> Operator {
    settings.panel_shown = true;
    let saved = scratch(&format!("{name}-saved"));
    settings.save(&saved).unwrap();
    Operator::open_saved(cx, core, fake, &saved)
}

/// The palette's rows, by their words, with `typed` in its field; the
/// palette is left open.
fn palette(op: &mut Operator, typed: &str) -> Vec<String> {
    op.press("cmd-k");
    op.type_text(typed);
    let rows = op.all("palette-row-");
    rows.iter().map(|row| op.text(row).join(" ")).collect()
}

/// `palette`, then shut again.
fn listed(op: &mut Operator, typed: &str) -> Vec<String> {
    let rows = palette(op, typed);
    op.press("escape");
    rows
}

/// A command is a palette row named by the operator, its line after it;
/// it runs in the focused Thread's directory, told the Thread's id, and a
/// `reader` command's output opens beside the Pane.
#[cfg(unix)]
#[gpui::test]
fn a_user_command_runs_for_the_focused_thread_into_the_reader(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("user-command", 1);
    let thread = core.threads()[0];
    let open = core.thread(thread).unwrap();
    let cwd = ferrite_core::checkout::effective_cwd(open.session_project_root(), open.workspace())
        .unwrap()
        .to_path_buf();
    let settings = Settings {
        commands: vec![UserCommand {
            name: "where".into(),
            run: Run::Shell("pwd; echo \"$FERRITE_THREAD_ID\"".into()),
            output: Output::Reader,
        }],
        ..Settings::default()
    };
    let mut op = configured("user-command", core, &fake, settings, cx);
    let rows = palette(&mut op, "where");
    assert!(
        rows.iter().any(|row| row.starts_with("where")),
        "the operator's command is listed: {rows:?}"
    );
    op.press("enter");
    let tab = "panel-tab-File-where.log";
    op.until(|op| op.shows(tab));
    let label = op.text(tab).join(" ");
    assert!(label.contains("where"), "its tab is named for the command: {label}");
    let pwd = std::fs::canonicalize(&cwd).unwrap();
    let page = op.text("panel-preview");
    for line in [pwd.display().to_string(), thread.thread().to_string()] {
        assert!(page.contains(&line), "{line} in {page:?}");
    }
}

/// `reset keys` shows only while the operator has keys of their own, and
/// forgets them.
#[gpui::test]
fn reset_keys_forgets_the_operators_keys(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("reset-keys", 1);
    let mut settings = Settings::default();
    settings.keys.insert("palette::Toggle".into(), Some("cmd-p".into()));
    let mut op = configured("reset-keys", core, &fake, settings, cx);
    assert!(palette(&mut op, "Reset keys").iter().any(|row| row.starts_with("Reset keys")));
    op.press("enter");
    op.pause();

    assert!(Settings::load(op.saved()).unwrap().keys.is_empty(), "settings.json keeps no keys");
    assert!(!listed(&mut op, "Reset keys").iter().any(|row| row.starts_with("Reset keys")));
    assert_eq!(
        ferrite_ui::keymap::active(),
        ferrite_ui::keymap::bindings(ferrite_ui::keymap::PLATFORM)
    );
}

/// A running command's row stops it, and the row comes back when it ends.
#[cfg(unix)]
#[gpui::test]
fn a_running_commands_row_stops_it(cx: &mut TestAppContext) {
    let (core, fake) = cockpit("user-command-stop", 1);
    let settings = Settings {
        commands: vec![UserCommand {
            name: "watch".into(),
            run: Run::Shell("sleep 60".into()),
            output: Output::Toast,
        }],
        ..Settings::default()
    };
    let mut op = configured("user-command-stop", core, &fake, settings, cx);
    palette(&mut op, "watch");
    op.press("enter");
    let stop = palette(&mut op, "watch");
    assert!(stop.iter().any(|row| row.starts_with("stop watch")), "{stop:?}");
    assert!(!stop.iter().any(|row| row.starts_with("watch")), "{stop:?}");
    op.press("enter");
    op.until(|op| listed(op, "watch").iter().any(|row| row.starts_with("watch")));
    assert!(!listed(&mut op, "watch").iter().any(|row| row.starts_with("stop watch")));
}
