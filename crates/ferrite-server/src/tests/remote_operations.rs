use super::*;

pub(super) fn machine(harness: &Harness, sent: &Arc<Mutex<Vec<u8>>>) -> ferrite_client::cockpit::Cockpit {
    let mut cockpit = ferrite_client::cockpit::Cockpit::attach(ferrite_client::cockpit::Attach {
        store: harness.dir.join("desktop"),
        server: ferrite_client::cockpit::Endpoint::Machine(bridge(harness, sent)),
        saved_as: ferrite_core::MachineKey(Some("box".into())),
        client: peer(),
        renderer: None,
        browser: false,
        driven: false,
    });
    pump_until(&mut cockpit, |cockpit| {
        matches!(
            cockpit.server(cockpit.first_machine()),
            Some(ferrite_client::cockpit::ServerState::Attached { .. })
        )
    });
    cockpit
}

fn answer<T>(cockpit: &mut ferrite_client::cockpit::Cockpit, receiver: Receiver<io::Result<T>>) -> T {
    let deadline = Instant::now() + PATIENCE;
    loop {
        cockpit.pump();
        match receiver.try_recv() {
            Ok(result) => return result.unwrap(),
            Err(mpsc::TryRecvError::Empty) => {}
            Err(error) => panic!("{error}"),
        }
        assert!(Instant::now() < deadline, "operation timed out");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn repo(root: &Path) {
    std::fs::create_dir_all(root).unwrap();
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["config", "user.name", "Test"]);
    git(root, &["config", "user.email", "test@example.invalid"]);
    std::fs::write(root.join("same.txt"), "base\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "initial"]);
}

#[test]
fn remote_changes_reads_and_stages_only_the_servers_index() {
    let harness = start("remote-changes");
    let remote = harness.dir.join("remote-repo");
    let local = harness.dir.join("desktop-repo");
    repo(&remote);
    repo(&local);
    std::fs::write(remote.join("same.txt"), "server\n").unwrap();
    std::fs::write(local.join("same.txt"), "desktop\n").unwrap();
    let sent = Arc::default();
    let mut cockpit = machine(&harness, &sent);
    let read = cockpit
        .changes(cockpit.first_machine(), &remote, ferrite_core::changes::Scope::Uncommitted)
        .unwrap();
    let snapshot = answer(&mut cockpit, read);
    assert_eq!(snapshot.files[0].sides.as_ref().unwrap().1, "server\n");
    assert!(snapshot.branches.contains(&"main".into()));
    assert!(snapshot.staged.is_empty());
    let stage = cockpit
        .set_file_staged(cockpit.first_machine(), &remote, "same.txt".into(), true)
        .unwrap();
    answer(&mut cockpit, stage);
    assert_eq!(
        git(&remote, &["diff", "--cached", "--name-only"]).trim(),
        "same.txt"
    );
    assert!(git(&local, &["diff", "--cached", "--name-only"]).is_empty());
    let read = cockpit
        .changes(cockpit.first_machine(), &remote, ferrite_core::changes::Scope::Uncommitted)
        .unwrap();
    assert!(answer(&mut cockpit, read).staged.contains("same.txt"));
    let unstage = cockpit
        .set_file_staged(cockpit.first_machine(), &remote, "same.txt".into(), false)
        .unwrap();
    answer(&mut cockpit, unstage);
    assert!(git(&remote, &["diff", "--cached", "--name-only"]).is_empty());
    let wire = sent.lock().unwrap();
    assert!(String::from_utf8_lossy(&wire).contains("\"op\":\"changes\""));
}

#[test]
fn a_window_searches_a_machines_past_threads_and_within_one() {
    use ferrite_core::activity::Subject;
    use ferrite_core::search::{Needle, Reply, Request};
    let dir = scratch("remote-search");
    let thread = dir.join("threads").join("7");
    std::fs::create_dir_all(&thread).unwrap();
    std::fs::write(
        thread.join("log.jsonl"),
        concat!(
            r#"{"schema":20,"provider":"claude"}"#,
            "\n",
            r#"{"type":"prompt","text":"keep the port forward open"}"#,
            "\n",
        ),
    )
    .unwrap();
    let harness = serve_configured(dir, None, Tuning::default(), Box::new(|_| {}));
    let sent = Arc::default();
    let mut cockpit = machine(&harness, &sent);
    let machine = cockpit.first_machine();
    let asked = |cockpit: &mut ferrite_client::cockpit::Cockpit, request: Request| {
        let mut ask = cockpit.search(machine, request);
        let mut reply = None;
        pump_until(cockpit, |_| {
            reply = ask.answer();
            reply.is_some()
        });
        reply.unwrap().unwrap()
    };
    let Reply::Found(found) = asked(&mut cockpit, Request::Find { query: "PORT forward".into() }) else { panic!() };
    assert_eq!(found.total, 1);
    assert_eq!(found.hits[0].line, "keep the port forward open");
    let thread = found.hits[0].thread;
    let revived = cockpit.key(thread);
    let mut revived = cockpit.revive(revived);
    pump_until(&mut cockpit, |_| revived.answer().is_some());
    let needle = Needle { text: "PORT".into(), match_case: false };
    let Reply::Within(told) = asked(&mut cockpit, Request::Within { thread, subject: Subject::Main, needle }) else { panic!() };
    assert_eq!(told.rows.iter().map(|(_, count)| *count).collect::<Vec<_>>(), [1]);
}

#[test]
fn remote_attachment_bytes_and_previews_cross_the_bridge_without_polling_the_window() {
    let harness = start("remote-attachment");
    let sent = Arc::default();
    let mut cockpit = machine(&harness, &sent);
    let source = harness.dir.join("desktop-capture.png");
    let bytes = vec![97; ferrite_core::chunked::CHUNK_SIZE + 7];
    std::fs::write(&source, &bytes).unwrap();
    let upload = cockpit.upload_attachment(cockpit.first_machine(), source.clone()).unwrap();
    let retained = upload
        .result
        .recv_timeout(PATIENCE)
        .unwrap()
        .unwrap();
    assert_ne!(retained.path, source);
    assert!(retained
        .path
        .starts_with(harness.dir.join("threads/attachments")));
    std::fs::remove_file(source).unwrap();
    assert_eq!(std::fs::read(&retained.path).unwrap(), bytes);
    let preview = cockpit.read_attachment(cockpit.first_machine(), &retained.path).unwrap();
    assert_eq!(
        preview
            .recv_timeout(PATIENCE)
            .unwrap()
            .unwrap(),
        bytes
    );
    assert!(upload
        .progress
        .try_iter()
        .any(|progress| progress.sent == bytes.len() as u64));
    let wire = sent.lock().unwrap();
    let commands: Vec<serde_json::Value> = wire
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect();
    assert_eq!(
        commands
            .iter()
            .filter(|message| message["request"]["action"] == "chunk")
            .count(),
        2
    );
    assert!(commands
        .iter()
        .any(|message| message["request"]["action"] == "read"));
}

/// An image an agent wrote anywhere on its machine reaches the window,
/// though the Server never retained it as an attachment.
#[test]
fn a_remote_image_outside_the_attachment_store_crosses_the_bridge() {
    let harness = start("remote-inline-image");
    let sent = Arc::default();
    let mut cockpit = machine(&harness, &sent);
    let image = harness.dir.join("shots").join("proof.png");
    std::fs::create_dir_all(image.parent().unwrap()).unwrap();
    let bytes = vec![7; ferrite_core::chunked::CHUNK_SIZE * 2 + 3];
    std::fs::write(&image, &bytes).unwrap();
    assert!(!ferrite_core::attachment_transfer::is_retained_path(&image));
    let read = cockpit.read_attachment(cockpit.first_machine(), &image).unwrap();
    assert_eq!(read.recv_timeout(PATIENCE).unwrap().unwrap(), bytes);

    let absent = harness.dir.join("shots").join("absent.png");
    let read = cockpit.read_attachment(cockpit.first_machine(), &absent).unwrap();
    assert!(read.recv_timeout(PATIENCE).unwrap().is_err());
}
