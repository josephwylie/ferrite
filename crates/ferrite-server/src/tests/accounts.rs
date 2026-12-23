//! A window adds, takes, puts and removes the accounts the Server's
//! machine holds (`Op::Accounts`, ADR 0055), against a script standing in
//! for `claude setup-token` on a terminal: it shows its page, refuses a
//! code without its `#` on sight, and shows a made-up token for the right
//! code, then waits on a key as Claude's does.

use std::fs;
use std::path::Path;

use super::environment::answered;
use super::*;
use ferrite_core::account::{AccountId, AccountLabel};
use ferrite_core::cli_update::Status;
use ferrite_core::protocol::{AccountsStep, CliBinary, Done, WireHeldStatus, Withheld};
use ferrite_engine::providers::clis::Clis;

/// The made-up token the script shows.
const MADE: &str = "sk-ant-oat01-stand-in-made-for-a-test-0123456789";

const CLI_SH: &str = r##"#!/bin/sh
[ "$1" = "setup-token" ] || exit 2
printf "Browser didn't open? Use the url below to sign in\n\nhttps://claude.ai/oauth/authorize?state=test\n\nPaste code here if prompted > "
while read -r code; do
  case "$code" in *"#"*) break ;; esac
  echo "That doesn't look like the full code."
done
if [ "$code" = "right-code#state" ]; then
  printf "\nYour OAuth token (valid for 1 year):\n\nsk-ant-oat01-stand-in-made-for-a-test-0123456789\n\nStore this token securely.\n"
  sleep 60
  exit 0
fi
echo "OAuth error: Invalid code"
exit 1
"##;

const CLI_CMD: &str = r#"@echo off
if not "%1"=="setup-token" exit /b 2
echo Browser didn't open? Use the url below to sign in
echo https://claude.ai/oauth/authorize?state=test
<nul set /p "=Paste code here if prompted > "
:read
set "code="
set /p code=
if not defined code goto read
if "%code:#=%"=="%code%" (echo That doesn't look like the full code.& goto read)
if "%code%"=="right-code#state" goto right
echo OAuth error: Invalid code
exit /b 1
:right
echo Your OAuth token, valid for 1 year:
echo sk-ant-oat01-stand-in-made-for-a-test-0123456789
echo Store this token securely.
ping -n 60 127.0.0.1 >nul
exit /b 0
"#;

fn fake_cli(dir: &Path) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    if cfg!(windows) {
        let cli = dir.join("claude.cmd");
        fs::write(&cli, CLI_CMD.replace('\n', "\r\n")).unwrap();
        return cli;
    }
    let cli = dir.join("claude");
    fs::write(&cli, CLI_SH).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&cli, fs::Permissions::from_mode(0o755)).unwrap();
    }
    cli
}

/// A machine whose `claude` is the script.
struct Machine(PathBuf);

impl Clis for Machine {
    fn binary(&self, _: Provider) -> Option<CliBinary> {
        Some(CliBinary {
            version: "2.1.341".into(),
            path: self.0.clone(),
        })
    }

    fn check(&self, _: Provider) -> io::Result<Status> {
        Err(io::Error::other("no registry here"))
    }

    fn update(&self, _: Provider) -> Result<CliBinary, String> {
        Err("no installer here".into())
    }
}

/// A Server on a machine with the script, and the folder its settings,
/// so its held accounts, are kept in.
fn accounts_world(name: &str) -> (Harness, PathBuf) {
    accounts_world_after(name, |_| {})
}

/// `accounts_world`, its folder first given what `before` leaves there.
fn accounts_world_after(name: &str, before: impl FnOnce(&Path)) -> (Harness, PathBuf) {
    let dir = scratch(name);
    before(&dir);
    let cli = fake_cli(&dir.join("machine"));
    let harness = serve_configured(
        dir.clone(),
        None,
        Tuning::default(),
        Box::new(move |server: &mut Server| server.clis = Arc::new(Machine(cli))),
    );
    (harness, dir)
}

fn step(window: &mut ferrite_client::cockpit::Cockpit, step: AccountsStep) -> io::Result<Done> {
    answered(window, |w| w.account_step(w.first_machine(), step))
}

fn listed(window: &mut ferrite_client::cockpit::Cockpit) -> Vec<AccountId> {
    match step(window, AccountsStep::List).unwrap() {
        Done::HeldAccounts { accounts, .. } => accounts.into_iter().map(|account| account.id).collect(),
        other => panic!("a list answers with the accounts: {other:?}"),
    }
}

fn taken(window: &mut ferrite_client::cockpit::Cockpit, id: &AccountId) -> io::Result<String> {
    match step(window, AccountsStep::Take { id: id.clone() })? {
        Done::AccountToken { token, .. } => Ok(token.reveal().to_string()),
        other => panic!("a take answers with the token: {other:?}"),
    }
}

/// Each file under `dir` that holds `token`, but the script's own: only
/// the one that keeps it should.
pub(super) fn holding(dir: &Path, token: &str) -> Vec<PathBuf> {
    let script = dir.join("machine");
    let mut found = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path == script {
                continue;
            }
            if path.is_dir() {
                dirs.push(path);
            } else if fs::read(&path).is_ok_and(|bytes| String::from_utf8_lossy(&bytes).contains(token)) {
                found.push(path);
            }
        }
    }
    found
}

#[test]
fn an_account_is_added_with_the_token_setup_token_makes() {
    let (harness, dir) = accounts_world("accounts-add");
    let mut window = cockpit(&harness);
    assert_eq!(listed(&mut window), Vec::<AccountId>::new());

    let page = step(
        &mut window,
        AccountsStep::Start {
            name: Some(" Work Max ".into()),
        },
    )
    .unwrap();
    assert_eq!(
        page,
        Done::SignInPage {
            provider: Provider::Claude,
            url: "https://claude.ai/oauth/authorize?state=test".into(),
            user_code: None,
            paste: true,
        }
    );
    let cut_short = step(
        &mut window,
        AccountsStep::Finish {
            code: Withheld::new("cut-short"),
        },
    )
    .unwrap();
    assert_eq!(
        cut_short,
        Done::CodeRefused {
            provider: Provider::Claude,
            said: "That doesn't look like the full code.".into(),
        }
    );
    let added = step(
        &mut window,
        AccountsStep::Finish {
            code: Withheld::new("right-code#state"),
        },
    )
    .unwrap();
    let Done::AccountAdded { account } = added else {
        panic!("a finish answers with the account: {added:?}");
    };
    assert_eq!(account.provider, Provider::Claude);
    assert_eq!(account.status, WireHeldStatus::Active);
    assert_eq!(account.expires_ms - account.made_ms, 365 * 24 * 60 * 60 * 1000, "a year");
    assert_eq!(account.label.name.as_deref(), Some("Work Max"), "called what the operator typed");
    assert_eq!(listed(&mut window), vec![account.id.clone()]);
    pump_until(&mut window, |w| w.held_accounts(w.first_machine()).len() == 1);
    assert_eq!(taken(&mut window, &account.id).unwrap(), MADE);
    assert_eq!(
        holding(&dir, MADE),
        vec![dir.join("accounts").join(format!("{}.token", account.id.as_str()))],
        "only its own file holds the token"
    );
}

/// A start with no name, as a window before names sends it, adds the
/// account unnamed; a renewal keeps the name it had.
#[test]
fn an_unnamed_account_is_added_and_a_renewal_keeps_its_name() {
    let (harness, _) = accounts_world("accounts-unnamed");
    let mut window = cockpit(&harness);
    let add = |window: &mut ferrite_client::cockpit::Cockpit, first: AccountsStep| {
        step(window, first).unwrap();
        match step(
            window,
            AccountsStep::Finish {
                code: Withheld::new("right-code#state"),
            },
        )
        .unwrap()
        {
            Done::AccountAdded { account } => account,
            other => panic!("a finish answers with the account: {other:?}"),
        }
    };
    let unnamed = add(&mut window, AccountsStep::Start { name: None });
    assert_eq!(unnamed.label, AccountLabel::default());
    assert!(unnamed.id.as_str().starts_with("claude-"), "{:?}", unnamed.id);

    let named = add(
        &mut window,
        AccountsStep::Start {
            name: Some("Home Pro".into()),
        },
    );
    let renewed = add(&mut window, AccountsStep::Renew { id: named.id.clone() });
    assert_eq!(renewed.id, named.id);
    assert_eq!(renewed.label.name.as_deref(), Some("Home Pro"));
}

#[test]
fn a_put_account_is_taken_replaced_and_removed_here_alone() {
    let (harness, _) = accounts_world("accounts-put");
    let (elsewhere, _) = accounts_world("accounts-put-elsewhere");
    let mut window = cockpit(&harness);
    let mut other = cockpit(&elsewhere);
    let work = AccountId::new("work");
    let put = |token: &str, made_ms| AccountsStep::Put {
        id: AccountId::new("work"),
        provider: Provider::Claude,
        label: AccountLabel {
            name: Some("work@example.com".into()),
            plan: None,
        },
        made_ms,
        token: Withheld::new(token),
        changed_ms: None,
        endpoint: None,
    };
    let now = ferrite_core::clock::now().timestamp_millis();
    for machine in [&mut window, &mut other] {
        assert_eq!(step(machine, put("not-a-real-token", now)).unwrap(), Done::Changed { changed: true });
    }
    step(&mut window, put("not-a-real-token", now)).unwrap();
    assert_eq!(listed(&mut window), vec![work.clone()]);
    assert_eq!(taken(&mut window, &work).unwrap(), "not-a-real-token");

    step(&mut window, put("a-renewed-token", now + 1)).unwrap();
    assert_eq!(listed(&mut window), vec![work.clone()], "the same id replaces it");
    assert_eq!(taken(&mut window, &work).unwrap(), "a-renewed-token");

    let remove = || AccountsStep::Remove {
        id: AccountId::new("work"),
        changed_ms: None,
    };
    assert_eq!(step(&mut window, remove()).unwrap(), Done::Changed { changed: true });
    assert_eq!(step(&mut window, remove()).unwrap(), Done::Changed { changed: false });
    assert_eq!(listed(&mut window), Vec::<AccountId>::new());
    assert!(taken(&mut window, &work).is_err());
    assert_eq!(taken(&mut other, &work).unwrap(), "not-a-real-token", "another machine keeps it");
}

/// A step this Server does not know, as a Server from before accounts
/// takes the whole op, is answered `unsupported`.
#[test]
fn a_step_the_server_does_not_know_is_unsupported() {
    let (harness, _) = accounts_world("accounts-unknown");
    let mut window = cockpit(&harness);
    let error = step(&mut window, AccountsStep::Unknown).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Unsupported);
}

/// Hold `machine`'s Server beside the rest, saved as `name`, and wait
/// until it is connected and has said its accounts.
pub(super) fn hold(window: &mut ferrite_client::cockpit::Cockpit, machine: &Harness, name: &str) -> ferrite_core::MachineId {
    let id = window.hold(ferrite_client::cockpit::Attach {
        store: machine.dir.join(format!("desktop-{name}")),
        server: ferrite_client::cockpit::Endpoint::Machine(bridge(machine, &Arc::default())),
        saved_as: ferrite_core::MachineKey(Some(name.into())),
        client: peer(),
        renderer: None,
        browser: false,
        driven: false,
    });
    pump_until(window, |window| {
        matches!(window.server(id), Some(ferrite_client::cockpit::ServerState::Attached { .. }))
    });
    answered(window, |window| window.account_step(id, AccountsStep::List)).unwrap();
    id
}

pub(super) fn on(window: &mut ferrite_client::cockpit::Cockpit, machine: ferrite_core::MachineId, step: AccountsStep) -> io::Result<Done> {
    answered(window, |window| window.account_step(machine, step))
}

fn put_work(token: &str) -> AccountsStep {
    AccountsStep::Put {
        id: AccountId::new("work"),
        provider: Provider::Claude,
        label: AccountLabel {
            name: Some("work@example.com".into()),
            plan: None,
        },
        made_ms: ferrite_core::clock::now().timestamp_millis(),
        token: Withheld::new(token),
        changed_ms: None,
        endpoint: None,
    }
}

fn activate(account: ferrite_core::account::Account) -> AccountsStep {
    AccountsStep::Activate {
        provider: Provider::Claude,
        account: (&account).into(),
        set_ms: None,
    }
}

fn work() -> ferrite_core::account::Account {
    ferrite_core::account::Account::Held(AccountId::new("work"))
}

fn token_on(window: &mut ferrite_client::cockpit::Cockpit, machine: ferrite_core::MachineId) -> io::Result<String> {
    match on(window, machine, AccountsStep::Take { id: AccountId::new("work") })? {
        Done::AccountToken { token, .. } => Ok(token.reveal().to_string()),
        other => panic!("a take answers with the token: {other:?}"),
    }
}

fn holds_work(window: &ferrite_client::cockpit::Cockpit, machine: ferrite_core::MachineId) -> bool {
    window.held_accounts(machine).iter().any(|held| held.id == AccountId::new("work"))
}

/// Pump `windows` in turn until `done` holds and none carries a step.
pub(super) fn settle(
    windows: &mut [&mut ferrite_client::cockpit::Cockpit],
    done: impl Fn(&[&mut ferrite_client::cockpit::Cockpit]) -> bool,
) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        for window in windows.iter_mut() {
            window.pump();
        }
        if windows.iter().all(|window| !window.syncing_accounts()) && done(windows) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Settled, pumping again asks no machine anything.
pub(super) fn sends_nothing_more(windows: &mut [&mut ferrite_client::cockpit::Cockpit]) {
    for _ in 0..40 {
        for window in windows.iter_mut() {
            window.pump();
            assert!(!window.syncing_accounts(), "a settled window sent a step");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// An account added on this computer reaches every machine the window
/// holds, token and all; settled, a second run sends nothing.
#[test]
fn an_account_added_on_one_computer_reaches_the_others() {
    let (here, _) = accounts_world("shared-add");
    let (elsewhere, _) = accounts_world("shared-add-box");
    let mut window = cockpit(&here);
    let this = window.first_machine();
    let other = hold(&mut window, &elsewhere, "box");

    let page = answered(&mut window, |window| window.add_account("Work Max".into())).unwrap();
    assert!(matches!(page, Done::SignInPage { .. }), "{page:?}");
    let code = Withheld::new("right-code#state");
    let added = answered(&mut window, |window| window.finish_account(code)).unwrap();
    let Done::AccountAdded { account } = added else {
        panic!("a finish answers with the account: {added:?}");
    };
    settle(&mut [&mut window], |windows| {
        windows[0].held_accounts(other).iter().any(|held| held.id == account.id)
    });
    let there = window.held_accounts(other).iter().find(|held| held.id == account.id).unwrap();
    assert_eq!(there.label.name.as_deref(), Some("Work Max"), "its name travels with it");
    let taken = on(&mut window, other, AccountsStep::Take { id: account.id.clone() }).unwrap();
    assert!(matches!(taken, Done::AccountToken { token, .. } if token.reveal() == MADE));
    assert_eq!(window.held_accounts(this).len(), 1);
    sends_nothing_more(&mut [&mut window]);
}

/// A removal made on any machine removes the account on all of them, its
/// token with it, and it does not come back: not even from a machine that
/// held it and was not connected when it was removed.
#[test]
fn a_removal_anywhere_reaches_every_machine_and_stays() {
    let (here, _) = accounts_world("shared-remove");
    let (elsewhere, _) = accounts_world("shared-remove-box");
    let (offline, offline_dir) = accounts_world("shared-remove-late");
    // The late machine held the account before the removal, from a window
    // of its own.
    let mut its_own = cockpit(&offline);
    let late_here = its_own.first_machine();
    on(&mut its_own, late_here, put_work("not-a-real-token")).unwrap();
    drop(its_own);

    let mut window = cockpit(&here);
    let this = window.first_machine();
    let other = hold(&mut window, &elsewhere, "box");
    on(&mut window, this, put_work("not-a-real-token")).unwrap();
    settle(&mut [&mut window], |windows| holds_work(&windows[0], other));

    // Removed on the other machine, as its own window would.
    let removed = AccountsStep::Remove {
        id: AccountId::new("work"),
        changed_ms: None,
    };
    assert_eq!(on(&mut window, other, removed).unwrap(), Done::Changed { changed: true });
    settle(&mut [&mut window], |windows| !holds_work(&windows[0], this));

    let late = hold(&mut window, &offline, "late");
    settle(&mut [&mut window], |windows| !holds_work(&windows[0], late));
    sends_nothing_more(&mut [&mut window]);
    for machine in [this, other, late] {
        assert!(!holds_work(&window, machine));
        assert!(token_on(&mut window, machine).is_err(), "no token is left to take");
        assert_eq!(window.active_account(machine, Provider::Claude), ferrite_core::account::Account::Cli);
    }
    assert_eq!(holding(&offline_dir, "not-a-real-token"), Vec::<PathBuf>::new(), "its token is deleted");
    assert!(window.account_set().held(&AccountId::new("work")).is_none());
}

/// Two computers that are each other's machine, each window carrying
/// changes the other way, settle on one set and stop; of two conflicting
/// changes, the later wins on both.
#[test]
fn two_computers_that_hold_each_other_settle_on_one_set() {
    let (left, _) = accounts_world("shared-mutual-a");
    let (right, _) = accounts_world("shared-mutual-b");
    let mut on_left = cockpit(&left);
    let mut on_right = cockpit(&right);
    let (a, b) = (on_left.first_machine(), on_right.first_machine());
    let b_from_left = hold(&mut on_left, &right, "b");
    let a_from_right = hold(&mut on_right, &left, "a");

    on(&mut on_left, a, put_work("not-a-real-token")).unwrap();
    on(&mut on_left, a, activate(work())).unwrap();
    std::thread::sleep(Duration::from_millis(20));
    let home = AccountsStep::Put {
        id: AccountId::new("home"),
        provider: Provider::Claude,
        label: AccountLabel::default(),
        made_ms: ferrite_core::clock::now().timestamp_millis(),
        token: Withheld::new("another-not-a-real-token"),
        changed_ms: None,
        endpoint: None,
    };
    on(&mut on_right, b, home).unwrap();
    let home = ferrite_core::account::Account::Held(AccountId::new("home"));
    on(&mut on_right, b, activate(home.clone())).unwrap();

    let both = |windows: &[&mut ferrite_client::cockpit::Cockpit]| {
        let (left, right) = (&windows[0], &windows[1]);
        [(left, a), (left, b_from_left), (right, b), (right, a_from_right)]
            .iter()
            .all(|(window, machine)| {
                window.held_accounts(*machine).len() == 2
                    && window.active_account(*machine, Provider::Claude) == ferrite_core::account::Account::Held(AccountId::new("home"))
            })
    };
    settle(&mut [&mut on_left, &mut on_right], both);
    assert_eq!(on_left.account_set(), on_right.account_set(), "one set");
    sends_nothing_more(&mut [&mut on_left, &mut on_right]);
    assert_eq!(on_left.active_account(a, Provider::Claude), home, "the later activation wins");
}

/// Making an account active makes it active on every machine, put first
/// on one that lacks it; a token renewed on another machine reaches this
/// one, as no machine is the master.
#[test]
fn activating_an_account_reaches_every_machine_and_a_renewal_returns() {
    let (here, _) = accounts_world("shared-active");
    let (elsewhere, _) = accounts_world("shared-active-box");
    let mut window = cockpit(&here);
    let this = window.first_machine();
    let other = hold(&mut window, &elsewhere, "box");
    on(&mut window, this, put_work("not-a-real-token")).unwrap();
    pump_until(&mut window, |window| window.held_accounts(this).len() == 1);

    answered(&mut window, |window| window.activate_account(Provider::Claude, work())).unwrap();
    settle(&mut [&mut window], |windows| {
        [this, other].iter().all(|machine| windows[0].active_account(*machine, Provider::Claude) == work())
    });
    assert_eq!(token_on(&mut window, other).unwrap(), "not-a-real-token", "put there from here");
    assert_eq!(window.account_sync_failure(other), None);

    std::thread::sleep(Duration::from_millis(5));
    on(&mut window, other, put_work("renewed-there")).unwrap();
    settle(&mut [&mut window], |_| true);
    assert_eq!(token_on(&mut window, this).unwrap(), "renewed-there", "the later token reaches this computer");
    assert_eq!(window.active_account(other, Provider::Codex), ferrite_core::account::Account::Cli);
}

/// A machine that connects later is given the set, and an active account
/// set on it later is the one every machine follows: `Cli` included.
#[test]
fn a_machine_that_connects_later_is_given_the_set_and_its_later_change_wins() {
    let (here, _) = accounts_world("shared-later");
    let (elsewhere, _) = accounts_world("shared-later-box");
    let mut window = cockpit(&here);
    let this = window.first_machine();
    on(&mut window, this, put_work("not-a-real-token")).unwrap();
    on(&mut window, this, activate(work())).unwrap();

    let other = hold(&mut window, &elsewhere, "box");
    settle(&mut [&mut window], |windows| windows[0].active_account(other, Provider::Claude) == work());
    assert_eq!(token_on(&mut window, other).unwrap(), "not-a-real-token");

    std::thread::sleep(Duration::from_millis(5));
    on(&mut window, other, activate(ferrite_core::account::Account::Cli)).unwrap();
    settle(&mut [&mut window], |windows| {
        windows[0].active_account(this, Provider::Claude) == ferrite_core::account::Account::Cli
    });
    assert!(holds_work(&window, this), "on its own CLI, it still holds the account");
}

/// The operator cannot make active an account this machine does not hold,
/// which is refused by name; one that is removed leaves its provider on
/// the CLI's sign-in.
#[test]
fn a_machine_refuses_an_account_it_lacks_and_forgets_one_it_removes() {
    let (harness, _) = accounts_world("active-lacks");
    let mut window = cockpit(&harness);
    let this = window.first_machine();
    let refused = on(&mut window, this, activate(work())).unwrap_err().to_string();
    assert!(refused.contains("work") && refused.contains("does not hold"), "{refused}");

    on(&mut window, this, put_work("not-a-real-token")).unwrap();
    assert_eq!(on(&mut window, this, activate(work())).unwrap(), Done::Changed { changed: true });
    pump_until(&mut window, |window| window.active_account(this, Provider::Claude) == work());
    answered(&mut window, |window| window.remove_account(AccountId::new("work"))).unwrap();
    pump_until(&mut window, |window| {
        window.active_account(this, Provider::Claude) == ferrite_core::account::Account::Cli
    });
}

/// Add an account called `name` through the script.
fn add(window: &mut ferrite_client::cockpit::Cockpit, name: &str) -> ferrite_core::protocol::WireHeldAccount {
    step(window, AccountsStep::Start { name: Some(name.into()) }).unwrap();
    match step(
        window,
        AccountsStep::Finish {
            code: Withheld::new("right-code#state"),
        },
    )
    .unwrap()
    {
        Done::AccountAdded { account } => account,
        other => panic!("a finish answers with the account: {other:?}"),
    }
}

/// What the window shows of `account` on the Server's machine: its weekly
/// use, and whether it is being read. `None`: nothing at all.
fn shown(
    window: &ferrite_client::cockpit::Cockpit,
    provider: Provider,
    account: &ferrite_core::account::Account,
) -> Option<(Option<f32>, bool)> {
    let account = ferrite_core::protocol::WireAccount::from(account);
    window
        .accounts(window.first_machine())
        .find(|(each, state)| *each == provider && state.account == account)
        .map(|(_, state)| (state.limits.get(&ferrite_core::LimitWindow::weekly()).map(|weekly| weekly.used_fraction), state.reading))
}

fn usage(weekly: Option<f32>) -> SessionEvent {
    let weekly = weekly.map(|used| ferrite_core::RateLimitWindow::new(ferrite_core::LimitWindow::weekly(), used, None));
    SessionEvent::RateLimits(weekly.into_iter().collect())
}

/// An account just added has its usage read where it was added, with no
/// Thread: a Session on it alone is asked for its usage, which is the
/// account's reading, and no turn runs.
#[test]
fn an_added_account_has_its_usage_read_with_no_thread() {
    let (harness, _) = accounts_world("accounts-read-added");
    let mut window = cockpit(&harness);
    let account = add(&mut window, "Work Max");
    let held = ferrite_core::account::Account::Held(account.id.clone());
    let reader = harness.sessions.recv_timeout(PATIENCE).expect("a Session reads it");
    assert_eq!(harness.told.lock().unwrap().accounts, [held.clone()]);
    pump_until(&mut window, |w| shown(w, Provider::Claude, &held) == Some((None, true)));
    pump_until(&mut window, |_| harness.told.lock().unwrap().usage_reads == 1);

    reader.send(usage(Some(0.4))).unwrap();
    pump_until(&mut window, |w| shown(w, Provider::Claude, &held) == Some((Some(0.4), false)));
    assert!(window.threads().is_empty(), "no Thread was made");
    assert!(harness.told.lock().unwrap().prompts.is_empty(), "a read is no turn");
}

/// A read that finds nothing tries one turn; a turn that reports nothing
/// leaves the account added and unreported, and opening Settings ›
/// Accounts just after does not read it again.
#[test]
fn a_read_that_finds_nothing_leaves_the_account_unreported() {
    let (harness, _) = accounts_world("accounts-read-nothing");
    let mut window = cockpit(&harness);
    let account = add(&mut window, "Work Max");
    let held = ferrite_core::account::Account::Held(account.id.clone());
    let reader = harness.sessions.recv_timeout(PATIENCE).expect("a Session reads it");
    pump_until(&mut window, |_| harness.told.lock().unwrap().usage_reads == 1);

    reader.send(usage(None)).unwrap();
    pump_until(&mut window, |_| harness.told.lock().unwrap().prompts == ["Hi"]);
    reader
        .send(SessionEvent::TurnEnded {
            outcome: ferrite_core::TurnOutcome::Error("no usage".into()),
            cost_usd: None,
        })
        .unwrap();
    pump_until(&mut window, |w| shown(w, Provider::Claude, &held).is_none());
    assert_eq!(listed(&mut window), vec![account.id.clone()], "the account stays added");

    step(&mut window, AccountsStep::ReadUsage).unwrap();
    let told = harness.told.lock().unwrap();
    assert_eq!(told.accounts.iter().filter(|each| **each == held).count(), 1, "read once");
}

/// Opening a page of usage reads each account that can run there, not
/// Grok's, whose CLI reads none, and none again while its read is fresh.
/// The account with a reading is read for no turn's price: where that finds
/// nothing, its reading stands.
#[test]
fn opening_the_page_reads_each_account_once() {
    let (harness, _) = accounts_world_after("accounts-read-page", |dir| {
        let saved_at = ferrite_core::clock::now().timestamp();
        let cache = serde_json::json!({
            "schema": 3,
            "accounts": [{
                "account": ferrite_core::account::Account::Cli,
                "five_hour": null,
                "weekly": {"used_fraction": 0.2, "resets_at": null, "saved_at": saved_at},
            }],
        });
        let path = dir.join("threads").join("rate-limits").join("claude.json");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, cache.to_string()).unwrap();
    });
    let mut window = cockpit(&harness);
    step(&mut window, put_work("not-a-real-token")).unwrap();
    assert!(harness.launches.lock().unwrap().is_empty(), "a put is not read");

    assert_eq!(step(&mut window, AccountsStep::ReadUsage).unwrap(), Done::Changed { changed: true });
    let read = || {
        let told = harness.told.lock().unwrap();
        let launches = harness.launches.lock().unwrap();
        launches.iter().map(|(provider, ..)| *provider).zip(told.accounts.iter().cloned()).collect::<Vec<_>>()
    };
    use ferrite_core::account::Account;
    assert_eq!(
        read(),
        [
            (Provider::Claude, work()),
            (Provider::Claude, Account::Cli),
            (Provider::Codex, Account::Cli),
            (Provider::Gemini, Account::Cli),
        ]
    );
    assert_eq!(step(&mut window, AccountsStep::ReadUsage).unwrap(), Done::Changed { changed: false });
    assert_eq!(read().len(), 4, "none twice");

    let _held = harness.sessions.recv_timeout(PATIENCE).expect("the held account's");
    let cli = harness.sessions.recv_timeout(PATIENCE).expect("the CLI's");
    cli.send(usage(None)).unwrap();
    pump_until(&mut window, |w| shown(w, Provider::Claude, &Account::Cli) == Some((Some(0.2), false)));
    assert!(harness.told.lock().unwrap().prompts.is_empty(), "no turn ran");
}
