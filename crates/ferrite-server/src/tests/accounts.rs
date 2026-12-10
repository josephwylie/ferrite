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
    let dir = scratch(name);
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
        Done::HeldAccounts { accounts } => accounts.into_iter().map(|account| account.id).collect(),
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
fn holding(dir: &Path, token: &str) -> Vec<PathBuf> {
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

    let page = step(&mut window, AccountsStep::Start).unwrap();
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
    assert_eq!(listed(&mut window), vec![account.id.clone()]);
    pump_until(&mut window, |w| w.held_accounts(w.first_machine()).len() == 1);
    assert_eq!(taken(&mut window, &account.id).unwrap(), MADE);
    assert_eq!(
        holding(&dir, MADE),
        vec![dir.join("accounts").join(format!("{}.token", account.id.as_str()))],
        "only its own file holds the token"
    );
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
    };
    let now = ferrite_core::clock::now().timestamp_millis();
    for machine in [&mut window, &mut other] {
        assert_eq!(step(machine, put("not-a-real-token", now)).unwrap(), Done::Changed { changed: true });
    }
    assert_eq!(step(&mut window, put("not-a-real-token", now)).unwrap(), Done::Changed { changed: true }, "again, the same");
    assert_eq!(listed(&mut window), vec![work.clone()]);
    assert_eq!(taken(&mut window, &work).unwrap(), "not-a-real-token");

    step(&mut window, put("a-renewed-token", now + 1)).unwrap();
    assert_eq!(listed(&mut window), vec![work.clone()], "the same id replaces it");
    assert_eq!(taken(&mut window, &work).unwrap(), "a-renewed-token");

    assert_eq!(
        step(&mut window, AccountsStep::Remove { id: work.clone() }).unwrap(),
        Done::Changed { changed: true }
    );
    assert_eq!(
        step(&mut window, AccountsStep::Remove { id: work.clone() }).unwrap(),
        Done::Changed { changed: false }
    );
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
