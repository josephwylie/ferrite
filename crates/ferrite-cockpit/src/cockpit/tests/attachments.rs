//! A draft's files are only as sendable as they look. Each is dropped, pasted
//! or picked into the rendered Composer and sent with the production Enter;
//! what stops a send is drawn in the file's own place, and what is sent is
//! the bytes the draft kept.
use super::sends::WORDS;
use super::*;
use ferrite_core::attachment::Destination;
use std::path::PathBuf;

const PNG: [u8; 70] = [
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

fn files_dir(name: &str) -> PathBuf {
    let dir = scratch(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn prefs_in(dir: &std::path::Path) -> Preferences {
    Preferences {
        dir: dir.to_path_buf(),
        ..Preferences::ephemeral()
    }
}

/// Drop `paths` on the Pane's Composer, as the platform delivers them.
fn drop_files(paths: &[PathBuf], cx: &mut gpui::VisualTestContext) {
    let at = cx
        .debug_bounds("focused-prompt-editor")
        .expect("the Composer")
        .center();
    cx.simulate_event(gpui::FileDropEvent::Entered {
        position: at,
        paths: gpui::ExternalPaths(paths.to_vec().into()),
    });
    tick(cx);
    cx.simulate_event(gpui::FileDropEvent::Pending { position: at });
    cx.simulate_event(gpui::FileDropEvent::Submit { position: at });
    tick(cx);
}

fn window_on<'a>(
    name: &str,
    cx: &'a mut TestAppContext,
) -> (
    Entity<CockpitView>,
    Fake,
    PathBuf,
    &'a mut gpui::VisualTestContext,
) {
    let (core, fake) = cockpit(name, 1);
    let dir = files_dir(&format!("{name}-prefs"));
    bind_production_keys(cx);
    let prefs = prefs_in(&dir);
    let (view, cx) = add_cockpit_window(cx, |_, cx| {
        CockpitView::new_with_settings(core, Provider::Claude, prefs, cx)
    });
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);
    (view, fake, dir, cx)
}

fn held_files(view: &Entity<CockpitView>, cx: &mut gpui::VisualTestContext) -> Vec<PathBuf> {
    view.read_with(cx, |view, cx| {
        view.panes[0].read(cx).composer.read(cx).files().to_vec()
    })
}

fn sent_with(fake: &Fake, needle: &str) -> usize {
    fake.sent
        .borrow()
        .iter()
        .filter(|text| text.contains(needle))
        .count()
}

#[gpui::test]
fn a_dropped_image_that_is_gone_stops_the_send_until_it_is_repaired(cx: &mut TestAppContext) {
    let (view, fake, dir, cx) = window_on("attach-repair", cx);
    let shot = dir.join("shot.png");
    drop_files(std::slice::from_ref(&shot), cx);
    cx.simulate_input(WORDS);
    tick(cx);
    assert!(
        cx.debug_bounds("attachment-failed").is_some(),
        "the chip says it failed"
    );

    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(sent_with(&fake, WORDS), 0, "nothing was sent");
    assert_eq!(
        held_files(&view, cx),
        [shot.clone()],
        "the file stays in the draft"
    );
    assert!(
        cx.debug_bounds("attachment-failed").is_some(),
        "and still says why"
    );

    std::fs::write(&shot, PNG).unwrap();
    let tile = cx.debug_bounds("tray-image-0").unwrap();
    cx.simulate_click(tile.center(), gpui::Modifiers::none());
    tick(cx);
    assert!(
        cx.debug_bounds("attachment-failed").is_none(),
        "a press on the chip finds the repaired file"
    );

    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(sent_with(&fake, WORDS), 1, "the repaired file sends");
}

#[gpui::test]
fn a_file_repaired_at_the_same_path_sends_without_a_retry(cx: &mut TestAppContext) {
    let (view, fake, dir, cx) = window_on("attach-repair-enter", cx);
    let notes = dir.join("notes.txt");
    drop_files(std::slice::from_ref(&notes), cx);
    cx.simulate_input(WORDS);
    tick(cx);
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(sent_with(&fake, WORDS), 0);
    assert_eq!(
        cx.debug_bounds("attachment-failed")
            .map(|bounds| bounds.size.width > px(0.)),
        Some(true),
        "the chip says Missing"
    );

    std::fs::write(&notes, "now here").unwrap();
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(sent_with(&fake, WORDS), 1);
    assert!(view.read_with(cx, |view, cx| view.panes[0].read(cx).composer.read(cx).is_empty()));
}

#[gpui::test]
fn what_is_sent_is_the_bytes_the_draft_kept(cx: &mut TestAppContext) {
    let (_view, fake, dir, cx) = window_on("attach-retained", cx);
    let shot = dir.join("shot.png");
    std::fs::write(&shot, PNG).unwrap();
    drop_files(std::slice::from_ref(&shot), cx);
    cx.simulate_input(WORDS);
    tick(cx);
    cx.simulate_keystrokes("enter");
    tick(cx);

    std::fs::write(&shot, b"replaced afterwards").unwrap();
    let sent = fake.sent.borrow().last().cloned().expect("it was sent");
    let [kept] = ferrite_core::prompt_files::paths(&sent, None)
        .try_into()
        .unwrap();
    assert_ne!(
        kept, shot,
        "the prompt names the kept copy, not the live path"
    );
    assert!(kept.starts_with(dir.join("attachments")));
    assert_eq!(
        std::fs::read(&kept).unwrap(),
        PNG,
        "retry would send the original bytes"
    );
}

#[gpui::test]
fn a_file_attached_from_the_workspace_is_sent_as_its_own_path(cx: &mut TestAppContext) {
    let (view, fake, dir, cx) = window_on("attach-workspace", cx);
    let notes = files_dir("attach-workspace-repo").join("notes.txt");
    std::fs::write(&notes, "one").unwrap();
    view.update(cx, |view, cx| {
        view.panes[0].composer(cx).update(cx, |composer, cx| {
            composer.add_files(std::slice::from_ref(&notes), cx)
        })
    });
    cx.simulate_input(WORDS);
    tick(cx);
    cx.simulate_keystrokes("enter");
    tick(cx);

    let sent = fake.sent.borrow().last().cloned().expect("it was sent");
    assert_eq!(
        ferrite_core::prompt_files::paths(&sent, None),
        [notes],
        "the agent is given the workspace's file, not a copy of it"
    );
    assert!(!dir.join("attachments").exists(), "nothing was copied");
}

#[gpui::test]
fn a_dropped_file_inside_the_workspace_is_sent_as_its_own_path(cx: &mut TestAppContext) {
    let (view, fake, dir, cx) = window_on("attach-drop-inside", cx);
    let root = view.read_with(cx, |view, cx| view.pane_root(0, cx)).expect("the pane has a workspace");
    let notes = root.join("dropped-notes.txt");
    std::fs::write(&notes, "one").unwrap();
    view.update(cx, |view, cx| {
        view.panes[0].composer(cx).update(cx, |composer, cx| {
            composer.add_local_files(std::slice::from_ref(&notes), cx)
        })
    });
    cx.simulate_input(WORDS);
    tick(cx);
    cx.simulate_keystrokes("enter");
    tick(cx);

    let sent = fake.sent.borrow().last().cloned().expect("it was sent");
    assert_eq!(
        ferrite_core::prompt_files::paths(&sent, None),
        [notes],
        "a drop from inside the workspace is the workspace's file, not a copy"
    );
    assert!(!dir.join("attachments").exists(), "nothing was copied");
}

#[gpui::test]
fn a_workspace_file_that_goes_missing_stops_the_send(cx: &mut TestAppContext) {
    let (view, fake, _dir, cx) = window_on("attach-workspace-gone", cx);
    let notes = files_dir("attach-workspace-gone-repo").join("notes.txt");
    std::fs::write(&notes, "one").unwrap();
    view.update(cx, |view, cx| {
        view.panes[0].composer(cx).update(cx, |composer, cx| {
            composer.add_files(std::slice::from_ref(&notes), cx)
        })
    });
    std::fs::remove_file(&notes).unwrap();
    cx.simulate_input(WORDS);
    tick(cx);
    cx.simulate_keystrokes("enter");
    tick(cx);

    assert_eq!(sent_with(&fake, WORDS), 0);
    assert_eq!(held_files(&view, cx), [notes]);
    assert!(cx.debug_bounds("attachment-failed").is_some());
}

#[gpui::test]
fn a_pasted_screenshot_outlives_the_launch(cx: &mut TestAppContext) {
    let (view, _fake, dir, cx) = window_on("attach-paste", cx);
    let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, PNG.to_vec());
    cx.write_to_clipboard(gpui::ClipboardItem::new_image(&image));
    cx.simulate_keystrokes("cmd-v");
    tick(cx);
    let [pasted] = held_files(&view, cx).try_into().unwrap();
    assert!(
        pasted.starts_with(dir.join("attachments")),
        "kept in the app's store: {pasted:?}"
    );
    view.update(cx, |view, cx| view.save_drafts(cx));
    drop(view);

    let (core, _fake) = cockpit("attach-paste-again", 1);
    let (view, cx) = add_cockpit_window(cx, |_, cx| {
        CockpitView::new_with_settings(core, Provider::Claude, prefs_in(&dir), cx)
    });
    cx.simulate_resize(gpui::size(px(1000.), px(700.)));
    tick(cx);
    assert_eq!(held_files(&view, cx), [pasted.clone()]);
    assert!(
        cx.debug_bounds("attachment-failed").is_none(),
        "and still readable"
    );
    assert_eq!(std::fs::read(&pasted).unwrap(), PNG);
}

#[gpui::test]
fn a_local_file_nothing_uploads_is_not_sent_and_a_workspace_file_is(
    cx: &mut TestAppContext,
) {
    let (view, fake, dir, cx) = window_on("attach-remote", cx);
    view.update(cx, |view, cx| {
        let store = dir.clone();
        view.panes[0].composer(cx).update(cx, |composer, cx| {
            composer.aim_files(Destination::Remote, store, cx)
        });
    });
    let local = dir.join("mine.png");
    std::fs::write(&local, PNG).unwrap();
    drop_files(std::slice::from_ref(&local), cx);
    cx.simulate_input(WORDS);
    tick(cx);
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(
        sent_with(&fake, WORDS),
        0,
        "it is not sent as a path the machine lacks"
    );
    assert!(cx.debug_bounds("attachment-upload-progress").is_some());
    assert_eq!(held_files(&view, cx), [local.clone()]);
    view.update(cx, |view, cx| view.save_drafts(cx));
    assert!(
        ferrite_core::drafts::Drafts::load(&dir)
            .thread(&super::drafts::saved_here(view.read_with(cx, |view, _| view.panes[0].thread().unwrap())))
            .is_some_and(|draft| draft.local == [local.clone()]),
        "that it is local is saved with the draft"
    );

    let cx_remove = cx.debug_bounds("tray-image-0").unwrap();
    cx.simulate_mouse_move(cx_remove.center(), None, gpui::Modifiers::none());
    tick(cx);
    let remove = cx.debug_bounds("tray-image-0-remove").unwrap();
    cx.simulate_click(remove.center(), gpui::Modifiers::none());
    tick(cx);
    view.update(cx, |view, cx| {
        view.panes[0].composer(cx).update(cx, |composer, cx| {
            composer.add_files(&[dir.join("on-machine.txt")], cx)
        });
    });
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(
        sent_with(&fake, WORDS),
        1,
        "a path of the machine goes as it is"
    );
}

#[gpui::test]
fn an_image_over_the_inline_limit_goes_as_a_path_and_says_so(cx: &mut TestAppContext) {
    let (_view, fake, dir, cx) = window_on("attach-large", cx);
    let big = dir.join("big.png");
    std::fs::File::create(&big)
        .unwrap()
        .set_len(ferrite_core::attachment::NATIVE_LIMIT + 1)
        .unwrap();
    drop_files(std::slice::from_ref(&big), cx);
    cx.simulate_input(WORDS);
    tick(cx);
    assert!(
        cx.debug_bounds("attachment-failed").is_none(),
        "it is not an error"
    );
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(sent_with(&fake, WORDS), 1);
}

#[gpui::test]
fn an_image_the_header_reader_does_not_know_is_still_drawn(cx: &mut TestAppContext) {
    let (_view, _fake, dir, cx) = window_on("attach-svg", cx);
    let svg = dir.join("mark.svg");
    std::fs::write(
        &svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8"/></svg>"#,
    )
    .unwrap();
    drop_files(std::slice::from_ref(&svg), cx);
    assert!(cx.debug_bounds("tray-image-0").is_some());
    assert!(cx.debug_bounds("attachment-failed").is_none());
}

/// A file of this computer on its way to a machine, in the focused
/// Composer with `WORDS`: its path here, its upload's attempt, and the
/// Composer.
fn uploading(
    view: &Entity<CockpitView>,
    dir: &std::path::Path,
    cx: &mut gpui::VisualTestContext,
) -> (PathBuf, u64, Entity<ferrite_pane::composer::Composer>) {
    let local = dir.join("desktop-only.txt");
    std::fs::write(&local, "on this computer").unwrap();
    let composer = view.read_with(cx, |view, cx| view.panes[view.focused(cx)].read(cx).composer.clone());
    let attempt = composer.update(cx, |composer, cx| {
        composer.aim_files(Destination::Remote, dir.to_path_buf(), cx);
        composer.set(WORDS.into(), cx);
        composer.add_local_files(std::slice::from_ref(&local), cx);
        let [(_, attempt)] = composer.pending_uploads(cx).try_into().unwrap();
        attempt
    });
    tick(cx);
    (local, attempt, composer)
}

fn retry_upload(
    composer: &Entity<ferrite_pane::composer::Composer>,
    cx: &mut gpui::VisualTestContext,
) -> u64 {
    let retry = cx.debug_bounds("tray-file-0-retry").expect("a failed upload can retry");
    cx.simulate_click(retry.center(), gpui::Modifiers::none());
    tick(cx);
    let [(_, attempt)] = composer.update(cx, |composer, cx| composer.pending_uploads(cx)).try_into().unwrap();
    let editor = cx.debug_bounds("focused-prompt-editor").unwrap();
    cx.simulate_click(editor.center(), gpui::Modifiers::none());
    attempt
}

/// ⏎ does not wait for an upload: the message is in the chat, its turn
/// starts once the file is in, and what is sent after it stays behind it. A
/// failed upload hands it back with the file to retry.
#[gpui::test]
fn a_message_goes_to_the_chat_while_its_file_uploads(cx: &mut TestAppContext) {
    let (view, fake, dir, cx) = window_on("upload-sent", cx);
    let receipt = PathBuf::from("/server-only/attachments/receipt/desktop-only.txt");
    let (local, attempt, composer) = uploading(&view, &dir, cx);
    let ended = |attempt, result, cx: &mut gpui::VisualTestContext| {
        view.update(cx, |view, cx| view.sent_upload_ended(&local, attempt, result, cx));
        tick(cx);
    };
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert!(composer.read_with(cx, |composer, _| composer.is_empty()), "it left the Composer");
    assert!(cx.debug_bounds("transcript-unread").is_some(), "for the chat");
    cx.simulate_input("then this");
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert!(fake.sent.borrow().is_empty(), "nothing goes ahead of the file");

    ended(attempt, Err("Disconnected".into()), cx);
    assert_eq!(*fake.sent.borrow(), ["then this"], "the next one no longer waits");
    composer.read_with(cx, |composer, _| {
        assert_eq!(composer.text(), WORDS);
        assert_eq!(composer.files(), [local.clone()]);
    });
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert_eq!(sent_with(&fake, WORDS), 0, "a failed file stops it");

    fake.streams.borrow()[0].send(SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Completed, cost_usd: None }).unwrap();
    tick(cx);
    let attempt = retry_upload(&composer, cx);
    cx.simulate_keystrokes("enter");
    tick(cx);
    ended(attempt, Ok(receipt.clone()), cx);
    ended(attempt, Ok(receipt.clone()), cx);
    assert_eq!(sent_with(&fake, WORDS), 1, "sent once");
    let sent = fake.sent.borrow().iter().find(|text| text.contains(WORDS)).unwrap().clone();
    assert_eq!(ferrite_core::prompt_files::paths(&sent, None), [receipt], "with the machine's copy");
    assert!(cx.debug_bounds("transcript-unread").is_none());
}

/// Messages whose uploads fail come back as they were written, whichever
/// fails first, ahead of what is typed since.
#[gpui::test]
fn messages_that_come_back_stand_in_the_order_they_were_written(cx: &mut TestAppContext) {
    let (view, _fake, dir, cx) = window_on("upload-order", cx);
    let composer = view.read_with(cx, |view, cx| view.panes[view.focused(cx)].read(cx).composer.clone());
    composer.update(cx, |composer, cx| composer.aim_files(Destination::Remote, dir.clone(), cx));
    for failing in [["one", "two", "three"], ["three", "one", "two"]] {
        let uploads = ["one", "two", "three"].map(|words| {
            let file = dir.join(format!("{words}.txt"));
            std::fs::write(&file, words).unwrap();
            let attempt = composer.update(cx, |composer, cx| {
                composer.set(words.into(), cx);
                composer.add_local_files(std::slice::from_ref(&file), cx);
                let [(_, attempt)] = composer.pending_uploads(cx).try_into().unwrap();
                attempt
            });
            cx.simulate_keystrokes("enter");
            tick(cx);
            (words, file, attempt)
        });
        cx.simulate_input("newer words");
        for words in failing {
            let (_, file, attempt) = uploads.iter().find(|upload| upload.0 == words).unwrap();
            view.update(cx, |view, cx| view.sent_upload_ended(file, *attempt, Err("Disconnected".into()), cx));
            tick(cx);
        }
        composer.update(cx, |composer, cx| {
            assert_eq!(composer.text(), "one\n\ntwo\n\nthree\n\nnewer words", "{failing:?}");
            assert_eq!(composer.files(), uploads.map(|(_, file, _)| file));
            composer.take(cx);
        });
    }
}

/// What the drafts file holds for the first Pane's Thread: what a window
/// that died now would come back with.
fn on_disk(
    view: &Entity<CockpitView>,
    dir: &std::path::Path,
    cx: &mut gpui::VisualTestContext,
) -> Option<ferrite_core::draft_content::DraftContent> {
    let thread = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    ferrite_core::drafts::Drafts::load(dir).thread(&super::drafts::saved_here(thread)).cloned()
}

/// A message still waiting on its file can be taken back, and one there
/// when the window ends, however it ends, is its Thread's draft at the next
/// launch. Once the Server has it, it is no draft any more.
#[gpui::test]
fn a_message_waiting_on_its_file_is_never_lost(cx: &mut TestAppContext) {
    let (view, fake, dir, cx) = window_on("upload-kept", cx);
    let (local, attempt, composer) = uploading(&view, &dir, cx);
    cx.simulate_keystrokes("enter");
    tick(cx);
    view.update(cx, |view, cx| {
        let thread = view.panes[0].thread().unwrap();
        let [waiting] = view.sends.landing(thread).try_into().unwrap();
        assert!(waiting.uploading && waiting.takes_back);
        view.act_on_queued(0, thread, &waiting.id, ferrite_pane::cell::QueuedAct::Edit, cx);
    });
    tick(cx);
    composer.read_with(cx, |composer, _| assert_eq!(composer.text(), WORDS));
    view.update(cx, |view, cx| view.sent_upload_ended(&local, attempt, Ok("/server/late".into()), cx));
    tick(cx);
    assert!(fake.sent.borrow().is_empty(), "an upload it no longer waits on sends nothing");

    let [(_, attempt)] = composer.update(cx, |composer, cx| composer.pending_uploads(cx)).try_into().unwrap();
    cx.simulate_keystrokes("enter");
    tick(cx);
    cx.simulate_input("newer words");
    tick(cx);
    assert_eq!(on_disk(&view, &dir, cx).unwrap().text, WORDS, "from the moment it is sent");
    view.update(cx, |view, cx| view.save_drafts(cx));
    let kept = on_disk(&view, &dir, cx).unwrap();
    assert_eq!(kept.text, format!("{WORDS}\n\nnewer words"));
    assert_eq!(kept.local, [local.clone()]);

    view.update(cx, |view, cx| view.sent_upload_ended(&local, attempt, Ok("/server/in".into()), cx));
    tick(cx);
    assert_eq!(sent_with(&fake, WORDS), 1);
    assert_eq!(on_disk(&view, &dir, cx).unwrap().text, "newer words", "the Server has it");
}

/// A message keeps what it does to a running turn while its file uploads:
/// one queued waits in the strip, and a steer sent after it joins the turn.
/// With the turn over before the file is in, the first opens the next.
#[gpui::test]
fn a_message_waiting_on_its_file_still_queues_or_steers(cx: &mut TestAppContext) {
    for turn_ends_first in [false, true] {
        let (view, fake, thread, cx) =
            super::queued_prompts::steerable(&format!("upload-queue-{turn_ends_first}"), cx);
        let dir = files_dir(&format!("upload-queue-{turn_ends_first}-files"));
        let (local, attempt, _composer) = uploading(&view, &dir, cx);
        let end_turn = |cx: &mut gpui::VisualTestContext| {
            let ended = SessionEvent::TurnEnded { outcome: ferrite_core::TurnOutcome::Completed, cost_usd: None };
            fake.streams.borrow()[0].send(ended).unwrap();
            tick(cx);
        };
        cx.simulate_keystrokes("cmd-enter");
        tick(cx);
        cx.simulate_input("use the other file");
        cx.simulate_keystrokes("enter");
        tick(cx);
        view.read_with(cx, |view, cx| {
            assert_eq!(view.sends.landing(thread).len(), 2, "both in the chat");
            assert!(view.cockpit.read(cx).thread(thread).unwrap().queue().is_empty());
        });
        if turn_ends_first {
            end_turn(cx);
            assert_eq!(*fake.sent.borrow(), ["start"], "its end sends nothing");
        }

        view.update(cx, |view, cx| view.sent_upload_ended(&local, attempt, Ok("/server/in.txt".into()), cx));
        tick(cx);
        let waits = |view: &CockpitView, cx: &gpui::App| {
            let cockpit = view.cockpit.read(cx);
            let open = cockpit.thread(thread).unwrap();
            let steers: Vec<_> = open.unread().map(|item| item.text.clone()).collect();
            let queued: Vec<_> = open.waiting_turns().map(|item| item.text.contains(WORDS)).collect();
            (steers, queued)
        };
        let steer = vec!["use the other file".to_string()];
        let (steers, queued) = view.read_with(cx, |view, cx| waits(view, cx));
        assert_eq!(steers, steer, "into the turn that runs");
        assert!(view.read_with(cx, |view, _| view.sends.landing(thread).is_empty()));
        if turn_ends_first {
            assert_eq!((queued, sent_with(&fake, WORDS)), (vec![], 1), "the next turn is its own");
        } else {
            assert_eq!((queued, sent_with(&fake, WORDS)), (vec![true], 0), "for the turn's end");
            let id = view.read_with(cx, |view, cx| {
                let cockpit = view.cockpit.read(cx);
                let id = cockpit.thread(thread).unwrap().unread().next().unwrap().id.clone();
                id
            });
            let read = ferrite_core::QueueEvent::Started { historical: false, client_id: id, text: None };
            fake.streams.borrow()[0].send(SessionEvent::Queue(read)).unwrap();
            tick(cx);
            end_turn(cx);
            assert_eq!(view.read_with(cx, |view, cx| waits(view, cx)), (vec![], vec![]));
            assert_eq!(sent_with(&fake, WORDS), 1, "once");
        }
    }
}

/// A Thread archived under a message that waits on its file takes no
/// message: once the file is in, the message is the Thread's draft.
#[gpui::test]
fn a_message_whose_thread_is_archived_is_its_draft_again(cx: &mut TestAppContext) {
    let (view, fake, dir, cx) = window_on("upload-archived", cx);
    let (local, attempt, _composer) = uploading(&view, &dir, cx);
    cx.simulate_keystrokes("enter");
    tick(cx);
    let saved = view.read_with(cx, |view, _| view.panes[0].thread().unwrap());
    let on_disk = || {
        let drafts = ferrite_core::drafts::Drafts::load(&dir);
        drafts.thread(&super::drafts::saved_here(saved)).cloned()
    };
    view.update(cx, |view, cx| view.park_listed(&[saved], cx));
    tick(cx);
    assert!(view.read_with(cx, |view, _| view.pane_for(saved).is_none()));
    assert_eq!(on_disk().unwrap().text, WORDS);
    view.update(cx, |view, cx| view.sent_upload_ended(&local, attempt, Ok("/server/in".into()), cx));
    tick(cx);
    view.update(cx, |view, cx| view.save_drafts(cx));
    assert_eq!(sent_with(&fake, WORDS), 0);
    assert_eq!(on_disk().unwrap().text, WORDS);

    view.update(cx, |view, cx| view.revive_thread(saved, cx));
    tick(cx);
    let index = view.read_with(cx, |view, _| view.pane_for(saved)).expect("it opened again");
    let composer = view.read_with(cx, |view, cx| view.panes[index].read(cx).composer.clone());
    composer.read_with(cx, |composer, _| assert_eq!(composer.text(), WORDS, "once"));
}

/// A new Thread's first message waits for its file in the Pane, and starts
/// the Thread by itself.
#[gpui::test]
fn a_first_message_starts_its_thread_once_its_file_is_in(cx: &mut TestAppContext) {
    let (view, fake, dir, cx) = window_on("upload-first", cx);
    view.update(cx, |view, cx| view.open_draft(DraftTarget::Main, cx));
    tick(cx);
    let (local, attempt, composer) = uploading(&view, &dir, cx);
    let ended = |attempt, result, cx: &mut gpui::VisualTestContext| {
        composer.update(cx, |composer, cx| composer.finish_upload(&local, attempt, result, cx));
        view.update(cx, |view, cx| view.send_landed_draft(&composer.downgrade(), cx));
        tick(cx);
    };
    cx.simulate_keystrokes("enter");
    tick(cx);
    assert!(cx.debug_bounds("transcript-starting").is_some(), "it is on its way");
    ended(attempt, Err("Disconnected".into()), cx);
    assert_eq!(sent_with(&fake, WORDS), 0);
    assert!(cx.debug_bounds("transcript-starting").is_none());
    composer.read_with(cx, |composer, _| assert_eq!(composer.text(), WORDS));

    let attempt = retry_upload(&composer, cx);
    cx.simulate_keystrokes("enter");
    tick(cx);
    ended(attempt, Ok("/server-only/desktop-only.txt".into()), cx);
    assert_eq!(sent_with(&fake, WORDS), 1);
}
