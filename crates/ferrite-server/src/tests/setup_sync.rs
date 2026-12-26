//! The operator's setup synced with a machine's Server through its bridge,
//! on the connection of its own a window's `Cockpit::tree` opens (ADR
//! 0048, ADR 0050): the Setup root is the Server's own home directory, by
//! this Ferrite's table.

use std::io;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use ferrite_core::chunked::Cancellation;
use ferrite_core::protocol::{Done, WireError};
use ferrite_core::setup_sync::{self, Home, Job, Outcome};
use ferrite_core::tree::{Asked, Exchange, Reply, Request, Root, Session};
use ferrite_engine::connection::Heard;
use sha2::Digest as _;

use crate::tree::{Ask, Lane};

use super::remote_operations::machine;
use super::*;

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn sync(job: &Job, exchange: &mut dyn Exchange) -> setup_sync::Synced {
    match setup_sync::run(job, exchange, &mut |_| {}, &Cancellation::default()).unwrap() {
        Outcome::Synced(synced) => synced,
        outcome => panic!("{outcome:?}"),
    }
}

#[test]
fn a_setup_sync_lands_in_the_machines_home_and_comes_back_from_it() {
    let harness = start("setup-sync");
    let far = harness.dir.join("machine-home");
    std::fs::create_dir_all(&far).unwrap();
    let far = dunce::canonicalize(far).unwrap();
    // The Server runs in this process: its home directory is the
    // machine's.
    std::env::set_var("HOME", &far);
    std::env::set_var("USERPROFILE", &far);
    std::env::remove_var("CODEX_HOME");
    std::env::remove_var("GROK_HOME");
    let sent = Arc::default();
    let mut cockpit = machine(&harness, &sent);

    let mine = dunce::canonicalize({
        let mine = harness.dir.join("desktop-home");
        std::fs::create_dir_all(&mine).unwrap();
        mine
    })
    .unwrap();
    write(&mine.join(".claude/skills/deploy/SKILL.md"), "# Deploy\n");
    write(&mine.join(".claude/CLAUDE.md"), "Be careful.\n");
    write(&mine.join(".claude/.credentials.json"), r#"{"claudeAiOauth": {}}"#);
    write(&mine.join(".claude/history.jsonl"), "not the setup\n");
    write(&mine.join(".claude/plugins/installed_plugins.json"), r#"{"plugins": {}}"#);
    write(&mine.join(".gemini/config/plugins/pstack/plugin.json"), "{\"name\": \"pstack\"}\n");
    write(&mine.join(".gemini/oauth_creds.json"), r#"{"access_token": "secret"}"#);
    let job = Job::for_machine(Home::at(mine.clone(), None), &harness.dir.join("settings"), "box");

    let mut exchange = cockpit.tree(cockpit.first_machine()).unwrap()().unwrap();
    let first = sync(&job, &mut *exchange);
    assert_eq!((first.pushed, first.pulled), (5, 0), "{first:?}");
    assert_eq!(std::fs::read_to_string(far.join(".claude/skills/deploy/SKILL.md")).unwrap(), "# Deploy\n");
    assert_eq!(
        std::fs::read_to_string(far.join(".gemini/config/plugins/pstack/plugin.json")).unwrap(),
        "{\"name\": \"pstack\"}\n"
    );
    assert!(!far.join(".claude/history.jsonl").exists());
    assert!(!far.join(".claude/plugins").exists(), "Claude's own record of its plugins is each side's");
    assert!(!far.join(".claude/.credentials.json").exists(), "a sign-in is each computer's own");
    assert!(!far.join(".gemini/oauth_creds.json").exists(), "Gemini's sign-in is each computer's own");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(far.join(".claude")).unwrap().permissions().mode() & 0o777, 0o700);
    }

    write(&far.join(".claude/commands/made-there.md"), "From the Machine.\n");
    let back = sync(&job, &mut *exchange);
    assert_eq!((back.pushed, back.pulled), (0, 1), "{back:?}");
    assert_eq!(std::fs::read_to_string(mine.join(".claude/commands/made-there.md")).unwrap(), "From the Machine.\n");
    assert!(job.dir.join(setup_sync::BASE).exists());

    let roots: Vec<serde_json::Value> = sent.lock().unwrap()
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
        .filter(|message| message["op"] == "tree" && message["request"]["action"] == "scan")
        .map(|message| message["request"]["root"].clone())
        .collect();
    let table = serde_json::json!({ "kind": "setup_table", "table": setup_sync::TABLE });
    assert!(!roots.is_empty() && roots.iter().all(|root| *root == table), "{roots:?}");
}

/// Whether anything holds the home whose lock is at `lock`.
fn held(lock: &Path) -> bool {
    std::fs::create_dir_all(lock.parent().unwrap()).unwrap();
    let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(lock).unwrap();
    file.try_lock().is_err()
}

/// A hub's connection, cut as its sync's first write goes out, once it
/// looked at whether the Machine's home was held then.
struct Vanishing {
    there: Box<dyn Exchange>,
    lock: PathBuf,
    held: Option<bool>,
}

impl Exchange for Vanishing {
    fn ask(&mut self, request: Request) -> io::Result<Asked> {
        if matches!(request, Request::Begin { .. }) {
            self.held = Some(held(&self.lock));
            return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "cut off"));
        }
        self.there.ask(request)
    }

    fn answer(&mut self, asked: Asked) -> io::Result<Reply> {
        self.there.answer(asked)
    }
}

/// A hub that vanishes mid-sync: while it synced, the Machine's home was
/// held, so the Machine's own syncs were busy, and once its connection
/// goes the Server lets the home go.
#[test]
fn a_hub_that_vanishes_mid_sync_leaves_the_machines_home_free() {
    let harness = start("setup-sync-vanishes");
    let far = harness.dir.join("machine-home");
    std::fs::create_dir_all(&far).unwrap();
    let far = dunce::canonicalize(far).unwrap();
    std::env::set_var("HOME", &far);
    std::env::set_var("USERPROFILE", &far);
    std::env::remove_var("CODEX_HOME");
    std::env::remove_var("GROK_HOME");
    let lock = ferrite_core::server::settings_dir().join("setup-sync.lock");
    assert!(lock.starts_with(&far), "{lock:?}");
    let sent = Arc::default();
    let mut cockpit = machine(&harness, &sent);
    let mine = harness.dir.join("desktop-home");
    write(&mine.join(".claude/CLAUDE.md"), "Be careful.\n");
    let job = Job::for_machine(Home::at(dunce::canonicalize(mine).unwrap(), None), &harness.dir.join("settings"), "box");

    let there = cockpit.tree(cockpit.first_machine()).unwrap()().unwrap();
    let mut vanishing = Vanishing { there, lock: lock.clone(), held: None };
    let cut = setup_sync::run(&job, &mut vanishing, &mut |_| {}, &Cancellation::default());
    assert!(cut.is_err(), "{cut:?}");
    assert_eq!(vanishing.held, Some(true), "the Machine's home was free while its hub synced");
    drop(vanishing);
    let deadline = Instant::now() + Duration::from_secs(10);
    while held(&lock) {
        assert!(Instant::now() < deadline, "the Machine's home stayed held once its hub vanished");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A Lane over its own home at `root`, its hold lapsing after `QUIET`, and
/// what it answers. It waits for each ask by `next`.
fn lane(
    root: &Path,
    next: impl FnMut(&mpsc::Receiver<Ask>, Duration) -> Result<Ask, mpsc::RecvTimeoutError> + Send + 'static,
) -> (Lane, mpsc::Receiver<Heard>) {
    let (heard, answers) = mpsc::channel();
    let home = Home::at(root.to_path_buf(), None);
    let session = move || Session::with_home(home).quiet_after(QUIET);
    (Lane::serving(1, heard, root.to_path_buf(), next, session), answers)
}

/// How long the hold of a `lane` outlasts a quiet hub.
const QUIET: Duration = Duration::from_millis(200);

/// The Lane's answer to the request numbered `id`.
fn answer(answers: &mpsc::Receiver<Heard>, id: u64) -> Result<Reply, WireError> {
    loop {
        match answers.recv_timeout(PATIENCE).expect("the Lane answers") {
            Heard::Answered(_, asked, answer) if asked == id => {
                return answer.map(|done| match done {
                    Some(Done::Tree { reply }) => reply,
                    done => panic!("{done:?}"),
                })
            }
            _ => continue,
        }
    }
}

/// A hub that goes quiet mid-sync, as a laptop that sleeps: the Lane lets
/// the Machine's home go once the hold's limit passes, not the 10 minutes
/// an unfinished write is kept, and what the hub asks next is refused in
/// plain words.
#[test]
fn a_hub_quiet_past_the_holds_limit_lets_the_machines_home_go() {
    let root = scratch("hold-lapses");
    let lock = root.join(".ferrite/setup-sync.lock");
    // The hub goes quiet once the test has seen the home held.
    let (go_quiet, quiet) = mpsc::channel::<()>();
    let mut asked = 0;
    let (lane, answers) = lane(&root, move |asks, limit| {
        asked += 1;
        if asked == 2 {
            quiet.recv().unwrap();
        }
        asks.recv_timeout(limit)
    });
    lane.ask(1, Request::Hold { root: Root::SETUP });
    assert_eq!(answer(&answers, 1), Ok(Reply::Done));
    assert!(held(&lock), "the hold holds the home");
    go_quiet.send(()).unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    while held(&lock) {
        assert!(Instant::now() < deadline, "the Machine's home stayed held past the hold's limit");
        std::thread::sleep(Duration::from_millis(20));
    }
    lane.ask(2, Request::Scan { root: Root::SETUP, skip: Vec::new(), after: None });
    let refused = answer(&answers, 2).expect_err("the lapsed sync's next ask");
    assert_eq!(refused.message, ferrite_core::tree::LAPSED);
}

/// A write longer than the hold's limit, its chunks each sooner: every
/// chunk is an ask, so the hold never lapses mid-write and the file lands.
/// A busy computer may take the whole limit over one chunk, so the Lane waits
/// here for as long as that takes, if it gives the hub all of the limit again.
#[test]
fn a_long_write_keeps_its_hold_while_its_chunks_keep_coming() {
    let root = scratch("hold-long-write");
    let lock = root.join(".ferrite/setup-sync.lock");
    let (lane, answers) = lane(&root, |asks, limit| {
        if limit < QUIET {
            return Err(mpsc::RecvTimeoutError::Timeout);
        }
        asks.recv().map_err(|_| mpsc::RecvTimeoutError::Disconnected)
    });
    lane.ask(1, Request::Hold { root: Root::SETUP });
    assert_eq!(answer(&answers, 1), Ok(Reply::Done));

    let text = b"Each chunk comes sooner than the hold lapses.\n";
    lane.ask(2, Request::Begin { write: 1, root: Root::SETUP, path: ".claude/CLAUDE.md".into(), size: text.len() as u64, mode: None });
    assert_eq!(answer(&answers, 2), Ok(Reply::Done));
    let began = Instant::now();
    let mut id = 2;
    for (index, chunk) in text.chunks(4).enumerate() {
        std::thread::sleep(QUIET / 4);
        id += 1;
        let data = base64::engine::general_purpose::STANDARD.encode(chunk);
        lane.ask(id, Request::Chunk { write: 1, offset: (index * 4) as u64, data });
        assert!(matches!(answer(&answers, id), Ok(Reply::Written { .. })), "chunk {index}");
    }
    assert!(began.elapsed() > 2 * QUIET, "the write outlasted the hold's limit");
    id += 1;
    lane.ask(id, Request::Finish { write: 1, sha256: format!("{:x}", sha2::Sha256::digest(text)) });
    assert_eq!(answer(&answers, id), Ok(Reply::Done));
    assert_eq!(std::fs::read(root.join(".claude/CLAUDE.md")).unwrap(), text);
    assert!(held(&lock), "still held once the write landed");
}

#[test]
fn syncing_ferrite_permission_defaults_reloads_live_server_defaults_and_refuses_table_5() {
    let dir = scratch("setup-sync-ferrite-perms");
    let far = dir.join("machine-home");
    std::fs::create_dir_all(far.join(".ferrite")).unwrap();
    let far = dunce::canonicalize(far).unwrap();
    let far_settings_dir = far.join(".ferrite");
    std::env::set_var("HOME", &far);
    std::env::set_var("USERPROFILE", &far);
    std::env::remove_var("CODEX_HOME");
    std::env::remove_var("CLAUDE_CONFIG_DIR");
    std::env::remove_var("GROK_HOME");
    std::env::remove_var("FERRITE_STORE");

    let initial_far = Settings {
        labs: ferrite_core::settings::Labs { linked_machines: true },
        ..Settings::default()
    };
    initial_far.save(&far_settings_dir).unwrap();

    let (defaults_tx, defaults_rx) = mpsc::channel();
    let far_settings_for_server = far_settings_dir.clone();
    let harness = serve_configured(
        dir.clone(),
        None,
        Tuning::default(),
        Box::new(move |server| {
            server.settings_dir = far_settings_for_server;
            let loaded = Settings::load(&server.settings_dir).unwrap();
            server.apply_settings(&loaded);
            defaults_tx.send(server.defaults.clone()).unwrap();
        }),
    );
    let live_defaults = defaults_rx.recv_timeout(PATIENCE).unwrap();
    let sent = Arc::default();
    let mut cockpit = machine(&harness, &sent);

    let mine = dunce::canonicalize({
        let mine = dir.join("desktop-home");
        std::fs::create_dir_all(&mine).unwrap();
        mine
    })
    .unwrap();
    let hub_settings_dir = dir.join("hub-settings");
    let mut hub_settings = Settings {
        claude_permission_mode: Some("bypassPermissions".into()),
        grok_permission_mode: Some("auto".into()),
        gemini_permission_mode: Some("dangerously-skip-permissions".into()),
        codex_approval_policy: "never".into(),
        codex_sandbox: Some("danger-full-access".into()),
        ..Settings::default()
    };
    hub_settings.save(&hub_settings_dir).unwrap();

    let job = Job::for_machine(Home::at(mine.clone(), None), &hub_settings_dir, "box");
    let mut exchange = cockpit.tree(cockpit.first_machine()).unwrap()().unwrap();
    let synced = sync(&job, &mut *exchange);
    assert_eq!(synced.problems, [], "{synced:?}");

    let after = live_defaults.lock().unwrap().clone();
    assert_eq!(after.claude_permission_mode.as_deref(), Some("bypassPermissions"));
    assert_eq!(after.grok_permission_mode.as_deref(), Some("auto"));
    assert_eq!(after.gemini_permission_mode.as_deref(), Some("dangerously-skip-permissions"));
    assert_eq!(after.codex_approval_policy.as_deref(), Some("never"));
    assert_eq!(after.codex_sandbox.as_deref(), Some("danger-full-access"));
    assert!(after.linked_machines, "machine-local labs.linked_machines preserved");

    hub_settings.gemini_permission_mode = None;
    hub_settings.save(&hub_settings_dir).unwrap();
    let second = sync(&job, &mut *exchange);
    assert_eq!(second.removed_there, 1, "{second:?}");
    assert_eq!(live_defaults.lock().unwrap().gemini_permission_mode, None);

    let refused = exchange
        .call(Request::Hold { root: Root::Setup { table: 5 } })
        .expect_err("table 5 peer must be refused");
    assert!(
        refused.to_string().starts_with("Update Ferrite on this computer to sync your setup"),
        "{refused}"
    );
}
