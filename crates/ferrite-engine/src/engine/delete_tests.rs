//! `Engine::delete` of a Thread whose log does not read: its files go and
//! no window lists it again; files that cannot go keep it, and say so.

use std::fs;

use super::*;
use crate::store::Pinned;

/// Starts no Session: a parked Thread needs none.
struct NoSessions;

impl Spawner for NoSessions {
    fn spawn(&mut self, _: SpawnRequest) -> io::Result<Box<dyn Session>> {
        Err(io::Error::other("no Session starts here"))
    }
}

/// An Engine on a fresh store holding `count` parked Threads of one
/// Project, and that store's directory.
fn parked(name: &str, count: usize) -> (Engine, PathBuf, Vec<ThreadId>) {
    let root = std::env::temp_dir().join(format!("ferrite-engine-delete-{name}"));
    let _ = fs::remove_dir_all(&root);
    let checkout = root.join("checkout");
    fs::create_dir_all(&checkout).unwrap();
    let store = root.join("store");
    let mut engine = Engine::try_new(Store::open(&store).unwrap(), Box::new(NoSessions)).unwrap();
    engine.read_parked_in_place();
    let project = engine.register_project_directories(&[checkout.clone()]).unwrap();
    let threads = (0..count)
        .map(|_| {
            let binding = WorkspaceBinding::Main {
                checkout: checkout.clone(),
            };
            engine.store.create(Provider::Claude, Some(project), binding).unwrap().0
        })
        .collect();
    (engine, store, threads)
}

/// Delete `thread`, as whoever asks hears it went.
fn delete(engine: &mut Engine, thread: ThreadId) -> io::Result<()> {
    engine.saved(io::Error::other, |engine| engine.delete(thread).map_err(io::Error::other))
}

/// The parked Threads the Engine publishes now, or `None` when what it
/// last published still stands.
fn listed(engine: &mut Engine) -> Option<Vec<ThreadId>> {
    engine.take_messages().into_iter().rev().find_map(|message| match message {
        ServerMessage::Parked { threads, .. } => {
            Some(threads.into_iter().map(|row| row.thread).collect())
        }
        _ => None,
    })
}

/// A Thread whose log is damaged, or gone from its directory, is deleted:
/// its directory goes and its row with it, and its neighbour stays.
#[test]
fn a_thread_whose_log_does_not_read_is_deleted_with_its_directory() {
    let (mut engine, store, threads) = parked("unread", 3);
    let [kept, damaged, emptied] = threads[..] else {
        unreachable!()
    };
    assert_eq!(listed(&mut engine), Some(vec![kept, damaged, emptied]));
    let files = |thread: ThreadId| store.join(thread.to_string());
    fs::write(files(damaged).join("log.jsonl"), "not a log\n").unwrap();
    fs::remove_file(files(emptied).join("log.jsonl")).unwrap();

    delete(&mut engine, damaged).unwrap();
    delete(&mut engine, emptied).unwrap();

    assert!(!files(damaged).exists(), "the damaged log's directory is gone");
    assert!(!files(emptied).exists(), "and the emptied one's");
    assert_eq!(engine.store.thread_ids().unwrap(), vec![kept]);
    assert_eq!(listed(&mut engine), Some(vec![kept]), "no row is left behind");
}

/// A Thread whose files another program holds is not deleted: the delete
/// fails, its files and its row stay, and once they are let go it goes.
#[test]
fn a_thread_whose_files_cannot_go_is_not_deleted() {
    let (mut engine, store, threads) = parked("held", 1);
    let thread = threads[0];
    let log = store.join(thread.to_string()).join("log.jsonl");
    assert_eq!(listed(&mut engine), Some(vec![thread]));
    let held = Pinned::new(&store, thread).unwrap();

    assert!(delete(&mut engine, thread).is_err());
    assert!(log.exists(), "its log stays");
    assert_eq!(engine.store.thread_ids().unwrap(), vec![thread]);
    assert_eq!(listed(&mut engine), None, "its row stands");

    drop(held);
    delete(&mut engine, thread).unwrap();
    assert!(!log.exists());
    assert_eq!(listed(&mut engine), Some(vec![]));
}

/// An act of several saves is refused when any was, though the disk said so
/// before the act was done.
#[test]
fn an_act_whose_first_save_was_refused_is_refused() {
    let (mut engine, store, threads) = parked("one-refused", 2);
    let [stuck, goes] = threads[..] else {
        unreachable!()
    };
    let held = Pinned::new(&store, stuck).unwrap();
    let both = engine.saved(io::Error::other, |engine| {
        engine.delete(stuck).map_err(io::Error::other)?;
        while engine.store.thread_ids()? != [stuck, goes] {
            std::thread::sleep(Duration::from_millis(1));
        }
        engine.delete(goes).map_err(io::Error::other)
    });
    assert!(both.is_err(), "one of them is still there");
    drop(held);
}
