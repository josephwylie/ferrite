//! Edit, Rewind and Fork end to end: every
//! prompt goes out under an id, the agent is asked by it, and its answer
//! cuts the transcript, recall and the log, or opens a fork.

use super::*;
use ferrite_core::SessionEvent;

fn live(fake: &Fake) -> Sender<SessionEvent> {
    fake.streams.borrow().last().unwrap().clone()
}

/// The prompts `thread`'s Main transcript shows, with the ids they were
/// sent under.
fn prompts(cockpit: &Cockpit, thread: ThreadKey) -> Vec<(String, Option<String>)> {
    cockpit
        .thread(thread)
        .unwrap()
        .transcript()
        .blocks()
        .iter()
        .filter_map(|block| match &block.body {
            Body::Prompt(text) => Some((text.clone(), block.prompt_id.clone())),
            _ => None,
        })
        .collect()
}

/// The words of the prompts `thread`'s Main transcript shows.
fn texts(cockpit: &Cockpit, thread: ThreadKey) -> Vec<String> {
    prompts(cockpit, thread).into_iter().map(|(text, _)| text).collect()
}

/// The words of the prompts `thread`'s queue shows.
fn waiting(cockpit: &Cockpit, thread: ThreadKey) -> Vec<String> {
    let queue = cockpit.thread(thread).unwrap().queue();
    queue.iter().map(|item| item.text.clone()).collect()
}

/// Two finished turns, `one` and `two`, on Session `sess-1`.
fn two_turns(name: &str) -> (Cockpit, Fake, ThreadKey) {
    let (mut cockpit, fake) = cockpit(name);
    *fake.rewindable.borrow_mut() = true;
    let thread = cockpit.open(cockpit.first_machine(), Provider::Claude, main_choice()).unwrap();
    let _ = cockpit.send(thread, "one".into());
    live(&fake)
        .send(SessionEvent::Init {
            session_id: "sess-1".into(),
            model: "claude-opus-5".into(),
        })
        .unwrap();
    live(&fake).send(text("first")).unwrap();
    live(&fake).send(ended()).unwrap();
    cockpit.pump();
    let _ = cockpit.send(thread, "two".into());
    live(&fake).send(text("second")).unwrap();
    live(&fake).send(ended()).unwrap();
    cockpit.pump();
    (cockpit, fake, thread)
}

#[test]
fn an_edit_takes_its_turn_back_and_hands_its_words_to_the_composer() {
    let (mut cockpit, fake, thread) = two_turns("rewind-edit");
    let sent = prompts(&cockpit, thread);
    assert_eq!(sent.len(), 2);
    let (first, second) = (sent[0].1.clone().unwrap(), sent[1].1.clone().unwrap());
    assert_ne!(first, second, "every prompt goes out under its own id");

    cockpit.rewind(thread, &second, false, true).now().unwrap();
    cockpit.pump();

    let asked = fake.rewinds.borrow().last().unwrap().clone();
    assert_eq!(asked.prompt, second);
    assert_eq!(asked.latest.as_deref(), Some(second.as_str()));
    assert_eq!(asked.session.as_deref(), Some("sess-1"));
    assert!(!asked.files);
    assert_eq!(prompts(&cockpit, thread), vec![("one".into(), Some(first))]);
    assert_eq!(
        cockpit.take_retrieved_prompt(thread).and_then(|ask| ask.now().unwrap()),
        Some(("two".into(), false))
    );
}

#[test]
fn a_rewind_of_code_says_what_came_back() {
    let (mut cockpit, _fake, thread) = two_turns("rewind-code");
    let first = prompts(&cockpit, thread)[0].1.clone().unwrap();
    cockpit.rewind(thread, &first, true, false).now().unwrap();
    cockpit.pump();
    assert!(prompts(&cockpit, thread).is_empty());
    assert_eq!(cockpit.take_retrieved_prompt(thread).and_then(|ask| ask.now().unwrap()), None);
    let said = cockpit
        .thread(thread)
        .unwrap()
        .transcript()
        .blocks()
        .iter()
        .rev()
        .find_map(|block| match &block.body {
            Body::Notice(text) => Some(text.clone()),
            _ => None,
        })
        .unwrap();
    assert!(said.contains("1 file, +2 \u{2212}3 restored"), "{said}");
}

#[test]
fn a_rewind_never_races_a_running_turn() {
    let (mut cockpit, fake, thread) = two_turns("rewind-mid-turn");
    let first = prompts(&cockpit, thread)[0].1.clone().unwrap();
    let _ = cockpit.send(thread, "three".into());
    live(&fake).send(text("thi")).unwrap();
    cockpit.pump();
    let refused = cockpit.rewind(thread, &first, false, false).now().unwrap_err().to_string();
    assert!(refused.contains("turn is running"), "{refused}");
    assert!(fake.rewinds.borrow().is_empty());
}

/// The agent takes a while to answer a rewind. A prompt sent meanwhile
/// waits for the answer: the cut would take it with the turns it drops.
#[test]
fn a_prompt_sent_before_a_rewind_is_answered_goes_out_after_it() {
    use ferrite_engine::providers::{Cut, Rewound};
    let sends: [fn(&mut Cockpit, ThreadKey); 2] = [
        |cockpit, thread| drop(cockpit.send(thread, "three".into())),
        |cockpit, thread| drop(cockpit.queue(thread, "three".into())),
    ];
    let answers = [
        (Cut::InPlace, vec!["one", "three"]),
        (Cut::Refused("not now".into()), vec!["one", "two", "three"]),
    ];
    for send in sends {
        for (cut, shown) in answers.clone() {
            let (mut cockpit, fake, thread) = two_turns("rewind-unanswered");
            let second = prompts(&cockpit, thread)[1].1.clone().unwrap();
            *fake.answer_later.borrow_mut() = true;
            cockpit.rewind(thread, &second, false, false).now().unwrap();
            cockpit.pump();
            send(&mut cockpit, thread);
            cockpit.pump();
            assert_eq!(texts(&cockpit, thread), ["one", "two"], "{cut:?}");
            assert_eq!(waiting(&cockpit, thread), ["three"], "it waits, in sight");

            let answer = fake.unanswered.borrow_mut().pop().unwrap();
            answer.send(Ok(Rewound { cut: cut.clone(), files: None })).unwrap();
            cockpit.pump();
            cockpit.pump();
            assert_eq!(texts(&cockpit, thread), shown, "{cut:?}");
            assert!(waiting(&cockpit, thread).is_empty());
            live(&fake).send(text("third")).unwrap();
            cockpit.pump();
            assert!(cockpit.thread(thread).unwrap().transcript().turn_started().is_some());

            live(&fake).send(ended()).unwrap();
            cockpit.pump();
            cockpit.park(thread).now().unwrap();
            cockpit.revive(thread).now().unwrap();
            assert_eq!(texts(&cockpit, thread), shown, "read back from the log: {cut:?}");
        }
    }
}

/// `three`, sent while the agent leaves a rewind unanswered, shows in the
/// queue alone. Once `ends` ends the wait without a cut, it shows as sent
/// alone, and the agent is handed it once.
fn a_prompt_goes_out_once_when(name: &str, ends: impl FnOnce(&mut Cockpit, &Fake)) {
    let (mut cockpit, fake, thread) = two_turns(name);
    let second = prompts(&cockpit, thread)[1].1.clone().unwrap();
    *fake.answer_later.borrow_mut() = true;
    cockpit.rewind(thread, &second, false, false).now().unwrap();
    cockpit.pump();
    let _ = cockpit.send(thread, "three".into());
    for _ in 0..3 {
        cockpit.pump();
        assert_eq!(texts(&cockpit, thread), ["one", "two"]);
        assert_eq!(waiting(&cockpit, thread), ["three"], "it waits, in sight");
    }

    ends(&mut cockpit, &fake);
    for _ in 0..3 {
        cockpit.pump();
        let shown = [texts(&cockpit, thread), waiting(&cockpit, thread)].concat();
        assert_eq!(shown, ["one", "two", "three"], "never lost, never twice");
    }
    assert_eq!(texts(&cockpit, thread), ["one", "two", "three"]);
    assert_eq!(
        cockpit.take_retrieved_prompt(thread).and_then(|ask| ask.now().unwrap()),
        None,
        "nor handed back to the Composer too"
    );
    let native = fake.native.borrow().iter().map(|(_, text)| text.clone()).collect::<Vec<_>>();
    let handed = [native, fake.sent.borrow().clone()].concat();
    assert_eq!(handed.iter().filter(|text| *text == "three").count(), 1, "{handed:?}");

    live(&fake).send(text("third")).unwrap();
    live(&fake).send(ended()).unwrap();
    cockpit.pump();
    cockpit.park(thread).now().unwrap();
    cockpit.revive(thread).now().unwrap();
    assert_eq!(texts(&cockpit, thread), ["one", "two", "three"], "read back from the log");
}

#[test]
fn a_prompt_held_behind_a_rewind_goes_out_once_when_the_agent_never_answers() {
    let clock = ferrite_core::clock::ThreadFixture::install(ferrite_core::clock::now());
    a_prompt_goes_out_once_when("rewind-timeout", |_, _| clock.advance(Duration::from_secs(31)));
}

#[test]
fn a_prompt_held_behind_a_rewind_goes_out_once_when_the_agent_dies() {
    a_prompt_goes_out_once_when("rewind-agent-dies", |cockpit, fake| {
        live(fake).send(SessionEvent::Closed { reason: "the agent crashed".into() }).unwrap();
        cockpit.pump();
        // The answer it owed goes with its process.
        fake.unanswered.borrow_mut().clear();
    });
}

#[test]
fn a_fork_opens_a_new_thread_with_the_conversation_before_its_prompt() {
    let (mut cockpit, _fake, thread) = two_turns("rewind-fork");
    let second = prompts(&cockpit, thread)[1].1.clone().unwrap();
    cockpit.fork(thread, Some(&second), None).now().unwrap();
    cockpit.pump();
    let fork = cockpit
        .threads()
        .into_iter()
        .find(|open| *open != thread)
        .expect("the fork is open");
    assert_eq!(
        prompts(&cockpit, fork)
            .into_iter()
            .map(|(text, _)| text)
            .collect::<Vec<_>>(),
        vec!["one".to_string()]
    );
    // The source keeps everything.
    assert_eq!(prompts(&cockpit, thread).len(), 2);
}

/// A fork of the whole conversation (an answer's latest Fork, the Thread's
/// menu, a side chat) takes every prompt, asks the agent with no prompt to
/// stop before, lands the windows on the new Thread and leaves its draft in
/// the new Thread's Composer.
#[test]
fn a_whole_fork_opens_focused_with_its_draft() {
    let (mut cockpit, fake, thread) = two_turns("rewind-fork-whole");
    cockpit.take_asked();
    cockpit
        .fork(thread, None, Some("> the passage".into())).now()
        .unwrap();
    cockpit.pump();
    let asked = fake.forks.borrow().last().unwrap().clone();
    assert_eq!(asked.before, None);
    assert_eq!(asked.session.as_deref(), Some("sess-1"));
    let fork = cockpit
        .threads()
        .into_iter()
        .find(|open| *open != thread)
        .expect("the fork is open");
    assert_eq!(
        prompts(&cockpit, fork)
            .into_iter()
            .map(|(text, _)| text)
            .collect::<Vec<_>>(),
        vec!["one".to_string(), "two".to_string()]
    );
    assert!(
        cockpit
            .take_asked()
            .iter()
            .any(|asked| *asked == crate::cockpit::Asked::Focus { thread: fork, fork_of: Some(thread) }),
        "the windows land on the fork"
    );
    assert_eq!(
        cockpit.take_retrieved_prompt(fork).and_then(|ask| ask.now().unwrap()),
        Some(("> the passage".into(), false))
    );
}

/// A side chat opens at any time, mid-turn too (Claude's, captured
/// `bg-sidechat-midturn.png`): a fork of the whole conversation is asked
/// while a turn runs, without stopping it. A cut at a prompt still waits.
#[test]
fn a_whole_fork_is_asked_while_a_turn_runs() {
    let (mut cockpit, fake, thread) = two_turns("rewind-fork-midturn");
    let second = prompts(&cockpit, thread)[1].1.clone().unwrap();
    let _ = cockpit.send(thread, "three".into());
    live(&fake).send(text("working")).unwrap();
    cockpit.pump();
    assert_eq!(
        cockpit.fork(thread, Some(&second), None).now().map_err(|why| why.to_string()),
        Err("a turn is running; stop it first".to_string())
    );
    cockpit.fork(thread, None, None).now().unwrap();
    cockpit.pump();
    assert_eq!(fake.forks.borrow().last().unwrap().before, None);
    assert_eq!(*fake.interrupts.borrow(), 0, "the running turn goes on");
    assert!(
        cockpit.threads().into_iter().any(|open| open != thread),
        "the fork is open"
    );
}

/// The Thread opened anew holds its last rows alone: where its first prompt
/// stands, and what it said, are in the log.
#[test]
fn an_edit_reaches_a_prompt_the_thread_no_longer_holds() {
    let (mut cockpit, fake, thread) = two_turns("rewind-far");
    let first = prompts(&cockpit, thread)[0].1.clone().unwrap();
    for turn in 0..40 {
        let _ = cockpit.send(thread, format!("more {turn}"));
        live(&fake).send(text(&"z".repeat(20_000))).unwrap();
        live(&fake).send(ended()).unwrap();
        cockpit.pump();
    }
    cockpit.park(thread).now().unwrap();
    revive_awake(&mut cockpit, thread);
    let held = cockpit.engine().thread(thread.thread()).unwrap().transcript();
    assert!(held.blocks().iter().all(|row| row.prompt_id.as_ref() != Some(&first)));

    cockpit.rewind(thread, &first, false, true).now().unwrap();
    cockpit.pump();

    assert_eq!(fake.rewinds.borrow().last().unwrap().prompt, first);
    assert_eq!(texts(&cockpit, thread), Vec::<String>::new());
    assert_eq!(
        cockpit.take_retrieved_prompt(thread).and_then(|ask| ask.now().unwrap()),
        Some(("one".into(), false))
    );
}
