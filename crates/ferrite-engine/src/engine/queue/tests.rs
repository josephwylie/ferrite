use super::lines::Settled;
use super::*;
use crate::store::{Receipt, Store, ThreadWriter};
use ferrite_core::checkout::WorkspaceBinding;

fn held(id: &str) -> Held {
    Held { id: id.into(), text: format!("text of {id}") }
}

/// A Thread's log in a Store of its own, and that Store.
fn log(name: &str) -> (Store, ferrite_core::ThreadId, ThreadWriter) {
    let dir = crate::store::compat_tests::scratch(name);
    let store = Store::open(dir).unwrap();
    let main = WorkspaceBinding::Main { checkout: "/fixture/repo".into() };
    let (id, writer) = store.create(Provider::Claude, None, main).unwrap();
    (store, id, writer)
}

/// The queue as a Server that starts on the log now reads it.
fn reopened(store: &Store, id: ferrite_core::ThreadId) -> Queue {
    store.flush().unwrap();
    Queue::read(store.load(id).unwrap().held_prompts(), Vec::new())
}

fn back(queue: &Queue) -> Vec<&str> {
    queue.recovered().map(|(text, _)| text).collect()
}

fn on(provider: Provider, session: &str) -> Handed {
    Handed { provider, session: Some(session.into()) }
}

fn codex() -> Handed {
    on(Provider::Codex, "conversation")
}

fn claude() -> Handed {
    on(Provider::Claude, "conversation")
}

/// The queue of a log that holds `prompts`, in that order, each handed to
/// whom it is given with.
fn read(prompts: &[(&str, Handed)]) -> Queue {
    let held = |(id, to): &(&str, Handed)| HeldPrompt { id: (*id).into(), text: (*id).into(), went: Went::To(to.clone()) };
    Queue::read(prompts.iter().map(held).collect(), vec!["client".into()])
}

/// Whether the log now read holds any prompt.
fn any_held(store: &Store, id: ferrite_core::ThreadId) -> bool {
    !reopened(store, id).prompts.is_empty()
}

fn accept(queue: &mut Queue, id: &str, until: Until, writer: &mut ThreadWriter) -> Receipt {
    queue.accept(held(id), until, None, writer).unwrap();
    queue.saving(id).unwrap().clone()
}

fn item(native: &str, id: &str) -> QueuedPrompt {
    QueuedPrompt { id: native.into(), client_id: id.into(), text: id.into() }
}

fn waits(queue: &mut Queue, id: &str) {
    queue.insert(Held { id: id.into(), text: id.into() }, Stage::Waits(Until::SessionTakes));
}

/// `id` is with `to`, which has not said it took it.
fn sending(queue: &mut Queue, id: &str, to: &Handed) {
    waits(queue, id);
    queue.prepare(id, to.clone());
}

/// `id` is in the queue of `to`, as `native`.
fn queued(queue: &mut Queue, native: &str, id: &str, to: &Handed) {
    sending(queue, id, to);
    queue.observe(QueueEvent::Accepted(item(native, id)), to);
}

fn started(id: &str, historical: bool) -> QueueEvent {
    QueueEvent::Started { historical, client_id: id.into(), text: Some("wire".into()) }
}

fn cancelled(native: &str) -> QueueEvent {
    QueueEvent::Cancelled { id: native.into(), cancelled: true, error: None }
}

fn delivery(queue: &Queue) -> Vec<(String, Delivery)> {
    queue.listing(false).into_iter().map(|item| (item.id, item.delivery)).collect()
}

/// One id from held to queued; each stage says where the prompt stands.
#[test]
fn listing_names_each_prompt_by_one_id_and_its_delivery() {
    let mut queue = Queue::default();
    queued(&mut queue, "steer:steered", "steered", &codex());
    sending(&mut queue, "sending", &codex());
    waits(&mut queue, "held");
    let expected = |sending: Delivery| {
        [("held".into(), Delivery::Holding), ("sending".into(), sending), ("steered".into(), Delivery::Steering)]
    };
    assert_eq!(delivery(&queue), expected(Delivery::Sending));
    queue.observe(QueueEvent::Accepted(item("native", "sending")), &codex());
    assert_eq!(delivery(&queue), expected(Delivery::Queued), "acknowledged, it keeps its id");
    assert_eq!(
        queue.cancellation(Some("steered"), Then::Restore { prepend: false }).as_deref(),
        Some("steer:steered"),
        "cancel takes the prompt it names, not the latest"
    );
}

/// No agent has a prompt before the disk does, and one that waits is given
/// back once to whoever opens the Thread after a crash.
#[test]
fn a_prompt_that_waits_for_its_turn_outlives_the_server() {
    let (store, id, mut writer) = log("queue-waits");
    let mut queue = Queue::default();
    let receipt = accept(&mut queue, "waits", Until::TurnEnds, &mut writer);
    assert!(!queue.saved("waits"));
    receipt.wait().unwrap();
    assert!(queue.settle(None).moved);
    assert!(queue.saved("waits"));

    let mut opened = reopened(&store, id);
    assert!(opened.to_ask(&codex()).is_empty(), "no agent has it");
    opened.settle_gone(HashMap::new());
    let taken = opened.take_recovered().unwrap();
    assert_eq!(taken, ("text of waits".into(), false, None), "with no word of an agent");
    opened.log(&mut writer);
    assert!(!any_held(&store, id), "the window has it");
}

/// What the disk refused is the window's still, and nothing here.
#[test]
fn a_prompt_the_disk_refused_is_not_held() {
    use std::sync::atomic::Ordering;
    let (store, id, mut writer) = log("queue-refused");
    let mut queue = Queue::default();
    store.faults().fail_commit.store(true, Ordering::SeqCst);
    let receipt = accept(&mut queue, "refused", Until::SessionTakes, &mut writer);
    assert!(receipt.wait().is_err());
    assert_eq!(queue.settle(None).refused.len(), 1);
    assert!(!queue.waits_for_session() && !queue.holds("refused"));
    store.faults().fail_commit.store(false, Ordering::SeqCst);
    queue.log(&mut writer);
    assert!(!any_held(&store, id));
}

/// A window that took a prompt back while its line was written has the text:
/// refused then, whoever sent it is not given it a second time.
#[test]
fn a_prompt_taken_back_during_its_save_is_refused_to_nobody() {
    use std::sync::atomic::Ordering;
    let (store, _, mut writer) = log("queue-taken-back");
    let mut queue = Queue::default();
    store.faults().fail_commit.store(true, Ordering::SeqCst);
    let receipt = accept(&mut queue, "back", Until::SessionTakes, &mut writer);
    queue.give_back_waiting();
    assert_eq!(queue.take_recovered().unwrap().0, "text of back");
    assert!(receipt.wait().is_err());
    let Settled { refused, .. } = queue.settle(None);
    assert!(refused.is_empty());
}

/// No agent is handed a prompt before the disk has it whom it goes to, and
/// that moves no prompt past another.
#[test]
fn the_log_says_whom_a_prompt_goes_to_before_it_goes() {
    let (store, id, mut writer) = log("queue-handed");
    let mut queue = Queue::default();
    for waits in ["one", "two"] {
        accept(&mut queue, waits, Until::SessionTakes, &mut writer).wait().unwrap();
    }
    queue.settle(None);
    assert!(!queue.handed("one", &codex(), &mut writer));
    queue.saving("two").expect("the one behind it goes with it").wait().unwrap();
    queue.settle(None);
    assert!(queue.handed("one", &codex(), &mut writer));
    let other = on(Provider::Codex, "another");
    assert_eq!(reopened(&store, id).to_ask(&other), [("one".into(), codex()), ("two".into(), codex())]);
    assert!(!queue.handed("one", &other, &mut writer), "it named another conversation");
}

/// Prompts joined into one are held until the one is: no crash finds both, or
/// neither.
#[test]
fn a_prompt_takes_the_place_of_those_it_joins_in_one_line() {
    use std::sync::atomic::Ordering;
    let (store, id, mut writer) = log("queue-joins");
    let mut queue = Queue::default();
    for joins in ["one", "two"] {
        accept(&mut queue, joins, Until::SessionTakes, &mut writer).wait().unwrap();
        queue.prepare(joins, codex());
        queue.observe(QueueEvent::Accepted(item(&format!("steer:{joins}"), joins)), &codex());
    }
    queue.settle(None);
    queue.turn_ended(true);
    store.faults().fail_commit.store(true, Ordering::SeqCst);
    queue.log(&mut writer);
    assert!(queue.first_save().unwrap().wait().is_err());
    queue.settle(None);
    let texts = |queue: &Queue| queue.prompts.values().map(|prompt| prompt.text.clone()).collect::<Vec<_>>();
    assert_eq!(texts(&reopened(&store, id)), ["text of one", "text of two"]);
    let joined = queue.next_to_go().unwrap();
    assert!(!queue.saved(&joined.id), "it waits for the disk");

    store.faults().fail_commit.store(false, Ordering::SeqCst);
    writer.write_now().unwrap();
    queue.log(&mut writer);
    queue.first_save().unwrap().wait().unwrap();
    queue.settle(None);
    assert!(queue.saved(&joined.id));
    assert_eq!(texts(&reopened(&store, id)), ["text of one\n\ntext of two"]);
}

/// What the provider was handed and its agent had not read comes back to the
/// Composer, and with the last of it what waited for the turn, in the order
/// they were sent; what it had read is history, and comes back nowhere.
#[test]
fn a_dead_session_gives_back_what_its_agent_had_not_read() {
    let mut queue = Queue::default();
    for id in ["read", "z", "a"] {
        sending(&mut queue, id, &claude());
    }
    queue.insert(held("waits"), Stage::Waits(Until::TurnEnds));
    queue.insert(held("last"), Stage::Waits(Until::TurnEnds));
    sending(&mut queue, "last", &claude());
    queue.disconnect();
    assert_eq!(queue.listing(false).len(), 5, "they stand in the queue until it is known");
    let readings = [("read", Reading::Read), ("z", Reading::NotRead)];
    let unheard = queue.settle_gone(readings.map(|(id, reading)| (id.into(), reading)).into());
    assert_eq!(unheard, [Held { id: "read".into(), text: "read".into() }]);
    assert_eq!(back(&queue), ["z"], "nothing is known of the last, nor sent past it");
    queue.settle_gone([("a".into(), Reading::NotRead), ("last".into(), Reading::NotRead)].into());
    assert_eq!(back(&queue), ["z", "a", "text of waits", "last"]);
}

/// The operator takes or deletes, one by one, what a Session that is gone was
/// handed. With the last of it goes what waited behind: nothing else is to
/// come that would send it.
#[test]
fn nothing_waits_behind_a_prompt_taken_by_hand() {
    for prepend in [None, Some(true)] {
        let mut queue = Queue::default();
        for id in ["first", "second"] {
            queued(&mut queue, id, id, &codex());
        }
        queue.insert(held("waits"), Stage::Waits(Until::TurnEnds));
        queue.disconnect();
        queue.take_gone("first", prepend);
        assert!(!back(&queue).contains(&"text of waits"), "the second is ahead of it still");
        queue.take_gone("second", prepend);
        assert_eq!(back(&queue).last(), Some(&"text of waits"));
        assert!(queue.listing(false).is_empty(), "nothing stands as queued");
    }
}

/// A provider that keeps its own queue says after a restart what it still
/// has. A steer it never read is in neither that nor its history.
#[test]
fn a_steer_its_provider_no_longer_has_comes_back() {
    let mut reopened = read(&[("kept", codex()), ("read", codex()), ("lost", codex())]);
    assert!(reopened.next_session_says(&codex()));
    reopened.observe(started("read", true), &codex());
    let kept = || QueueEvent::Snapshot(vec![item("native", "kept")]);
    reopened.observe(kept(), &codex());
    assert_eq!(back(&reopened), ["lost"]);
    reopened.observe(kept(), &codex());
    assert_eq!(back(&reopened).len(), 1, "once");
}

/// What Codex says of its queue settles what that conversation was handed.
/// What Claude was, and what waits behind it, stands; what Codex was handed
/// in a conversation left since, nobody can say.
#[test]
fn a_list_settles_only_what_its_own_conversation_was_handed() {
    for says in [QueueEvent::Snapshot(Vec::new()), QueueEvent::Unlisted { error: "no answer".into() }] {
        let mut queue = read(&[("claudes", claude()), ("mine", codex()), ("left", on(Provider::Codex, "another"))]);
        queue.insert(held("behind"), Stage::Behind);
        let listed = matches!(says, QueueEvent::Snapshot(_));
        queue.observe(says, &codex());
        let doubts: Vec<bool> = std::iter::from_fn(|| queue.take_recovered()).map(|(_, _, notice)| notice.is_some()).collect();
        assert_eq!(doubts, [!listed, true]);
        assert_eq!(delivery(&queue), [("behind".into(), Delivery::Queued), ("claudes".into(), Delivery::Queued)]);
    }
}

/// A provider that cannot say what it still has leaves no prompt unseen, and
/// one it turns out to have is taken from the Composer again.
#[test]
fn a_queue_that_cannot_be_listed_gives_its_prompts_back() {
    let mut reopened = read(&[("kept", codex()), ("taken", codex())]);
    reopened.observe(QueueEvent::Unlisted { error: "no answer".into() }, &codex());
    assert_eq!(back(&reopened), ["kept", "taken"]);
    reopened.observe(QueueEvent::Snapshot(vec![item("native", "kept")]), &codex());
    assert_eq!(delivery(&reopened), [("kept".into(), Delivery::Queued)]);
    let (text, _, notice) = reopened.take_recovered().unwrap();
    assert_eq!(text, "taken");
    assert!(notice.unwrap().ends_with("may already have it: no answer"));
}

/// A list of what waits for the next turn says nothing of a steer, which the
/// running one has.
#[test]
fn a_list_of_the_queue_keeps_the_steers() {
    let mut queue = Queue::default();
    queued(&mut queue, "steer:now", "now", &codex());
    queue.observe(QueueEvent::Snapshot(Vec::new()), &codex());
    assert_eq!(delivery(&queue), [("now".into(), Delivery::Steering)]);
}

/// Whichever word of a take-back comes first, and whether Ferrite asked for
/// it or not, the prompt is the Composer's from that word on: a crash between
/// the two finds it held.
#[test]
fn a_prompt_its_provider_removed_is_never_nowhere() {
    let mut queue = Queue::default();
    for id in ["asked", "unasked"] {
        queued(&mut queue, id, id, &claude());
    }
    queue.cancellation(Some("asked"), Then::Restore { prepend: false }).unwrap();
    for id in ["asked", "unasked"] {
        queue.observe(QueueEvent::Removed { id: id.into() }, &claude());
        assert!(queue.holds(id), "{id} is held");
    }
    queue.observe(cancelled("asked"), &claude());
    assert_eq!(back(&queue), ["asked", "unasked"], "each once");
}

/// A confirmed take-back becomes what was asked: dropped, back to the
/// Composer, or out again at once.
#[test]
fn a_confirmed_take_back_does_what_it_was_for() {
    let mut queue = Queue::default();
    let asks = [("dropped", Then::Drop), ("restored", Then::Restore { prepend: true }), ("resent", Then::Resend)];
    for (id, then) in asks {
        queued(&mut queue, id, id, &claude());
        assert_eq!(queue.cancellation(Some(id), then).as_deref(), Some(id));
        queue.observe(cancelled(id), &claude());
    }
    assert_eq!(queue.recovered().collect::<Vec<_>>(), [("restored", true)]);
    assert!(queue.holds("restored"), "under the id the log holds it by");
    assert_eq!(queue.next_to_go().unwrap().text, "resent");
    assert!(!queue.at_provider());
}

#[test]
fn cancellation_race_never_restores_started_input_and_snapshot_owns_pending() {
    let mut queue = Queue::default();
    assert!(queue.observe(started("external-history", true), &codex()).read.is_none());
    queue.insert(Held { id: "client".into(), text: "raw\n@/tmp/image.png".into() }, Stage::Waits(Until::SessionTakes));
    queue.prepare("client", codex());
    queue.observe(QueueEvent::Accepted(item("native", "client")), &codex());
    assert_eq!(queue.cancellation(None, Then::Restore { prepend: false }).as_deref(), Some("native"));
    queue.observe(QueueEvent::Snapshot(Vec::new()), &codex());
    assert!(!queue.pending(), "the provider's queue is the one that runs");
    let read_now = queue.observe(started("client", false), &codex()).read;
    assert_eq!(read_now.unwrap().text, "raw\n@/tmp/image.png");
    queue.observe(QueueEvent::Cancelled { id: "native".into(), cancelled: false, error: None }, &codex());
    assert!(back(&queue).is_empty());
    // Read back from its log, it knows what is history already.
    let mut reopened = read(&[("crash-pending", codex())]);
    let recovered = reopened.observe(started("crash-pending", true), &codex());
    assert_eq!(recovered.read.unwrap().text, "crash-pending");
    assert!(recovered.historical);
    assert!(reopened.observe(started("client", false), &codex()).read.is_none());
}

/// Every end of a turn leaves its steers somewhere the operator sees: stopped,
/// they go out again as one with what was queued behind them; ended, each
/// Codex did not read goes out again in its place.
#[test]
fn no_steer_outlives_its_turn() {
    let turn = || {
        let mut queue = Queue::default();
        queued(&mut queue, "steer:first", "first", &codex());
        queued(&mut queue, "native", "second", &codex());
        waits(&mut queue, "third");
        queue
    };
    let mut ended = turn();
    ended.turn_ended(false);
    let standing = [("third", Delivery::Holding), ("first", Delivery::Holding), ("second", Delivery::Queued)];
    assert_eq!(delivery(&ended), standing.map(|(id, delivery)| (id.to_string(), delivery)));
    assert_eq!(ended.next_to_go().unwrap().id, "first");

    let mut stopped = turn();
    stopped.turn_ended(true);
    assert_eq!(stopped.next_to_go().unwrap().text, "first\n\nsecond");
    assert_eq!(stopped.take_drops(), ["native"], "the steer has no name there");
    assert!(stopped.take_drops().is_empty(), "asked once");
    // Codex may say what it had until it has dropped it.
    stopped.observe(QueueEvent::Snapshot(vec![item("native", "second")]), &codex());
    assert!(stopped.observe(started("first", false), &codex()).read.is_none());
    assert!(stopped.observe(cancelled("native"), &codex()).notice.is_none(), "it is not the operator's news");
    assert_eq!(delivery(&stopped).len(), 2);
}

/// A steer Codex says it could not take, and one it says nothing of, are
/// neither lost nor left "sending".
#[test]
fn a_prompt_its_provider_did_not_take_goes_out_again_or_back() {
    let clock = ferrite_core::clock::ThreadFixture::install(chrono::Local::now());
    let mut queue = Queue::default();
    sending(&mut queue, "missed", &codex());
    sending(&mut queue, "silent", &codex());
    queue.observe(QueueEvent::Missed { client_id: "missed".into() }, &codex());
    assert_eq!(queue.next_to_go().unwrap().id, "missed");
    clock.advance(WITHIN);
    assert!(!queue.give_up_unanswered(true), "its provider is at work");
    clock.advance(WITHIN - Duration::from_secs(1));
    assert!(!queue.give_up_unanswered(false));
    clock.advance(Duration::from_secs(1));
    assert!(queue.give_up_unanswered(false));
    let (text, _, notice) = queue.take_recovered().unwrap();
    assert_eq!(text, "silent");
    assert!(notice.unwrap().contains("may already have it"));
    // It is the operator's: taken late, it is dropped there.
    queue.observe(QueueEvent::Accepted(item("native", "silent")), &codex());
    assert_eq!(queue.take_drops(), ["native"]);
    assert_eq!(delivery(&queue), [("missed".into(), Delivery::Holding)]);
}

/// What was let go of, and who may have it all the same, is in the log until
/// that one's own list lacks it.
#[test]
fn a_prompt_let_go_is_dropped_by_whoever_still_has_it() {
    let (store, id, mut writer) = log("queue-let-go");
    let mut queue = Queue::default();
    queue.accept(held("gone"), Until::SessionTakes, Some(codex()), &mut writer).unwrap();
    queue.saving("gone").unwrap().clone().wait().unwrap();
    queue.settle(None);
    queue.prepare("gone", codex());
    queue.disconnect();
    queue.take_gone("gone", None);
    assert!(queue.listing(false).is_empty() && back(&queue).is_empty());
    queue.log(&mut writer);

    let mut next = reopened(&store, id);
    assert!(next.listing(false).is_empty() && !next.unsettled(), "it starts no agent, and comes back to nobody");
    let kept = || QueueEvent::Snapshot(vec![item("native", "gone")]);
    next.observe(kept(), &codex());
    next.observe(kept(), &codex());
    assert_eq!(next.take_drops(), ["native"], "asked once");
    assert!(next.listing(false).is_empty());
    next.log(&mut writer);
    assert!(any_held(&store, id), "until it is gone there");

    // It cannot be dropped: it runs, so it is shown.
    let mut refused = next.clone();
    let refusal = QueueEvent::Cancelled { id: "native".into(), cancelled: false, error: Some("no".into()) };
    refused.observe(refusal, &codex());
    assert_eq!(delivery(&refused), [("gone".into(), Delivery::Queued)]);

    // Read before that, it is history the operator sees.
    let read = next.clone().observe(started("gone", false), &codex()).read;
    assert_eq!(read.unwrap().text, "text of gone");

    next.observe(cancelled("native"), &codex());
    next.observe(QueueEvent::Snapshot(Vec::new()), &codex());
    next.log(&mut writer);
    assert!(!any_held(&store, id));

    // Left with its conversation, nobody runs it.
    let mut left = reopened(&store, id);
    left.insert(held("gone"), Stage::LetGo { from: codex() });
    left.to_ask(&claude());
    assert!(left.prompts.is_empty());
}

/// A Server from before each prompt had one stage hands over a list for each
/// place one can be. Each prompt is where it was.
#[test]
fn an_earlier_servers_queue_is_taken_whole() {
    let earlier = serde_json::json!({
        "items": [{"id": "native", "client_id": "queued", "text": "wire"}, {"id": "theirs", "client_id": "", "text": "theirs"}],
        "metadata": {
            "pending": {"queued": "queued", "sending": "sending"},
            "consumed": ["read"],
            "after_turn": [{"id": "later", "text": "later"}],
        },
        "admitting": ["sending"],
        "path": "queue.json",
        "cancel": null,
        "recovered": [["back", true]],
        "resend": [],
        "dropped": [],
        "unsettled": [],
    });
    let carried: Carried = serde_json::from_value(earlier).unwrap();
    let mut queue = carried.open(vec![held("waits")], codex(), Vec::new());
    let stands = [
        ("later", Delivery::Queued),
        ("waits", Delivery::Holding),
        ("sending", Delivery::Sending),
        ("theirs", Delivery::Queued),
        ("queued", Delivery::Queued),
    ];
    assert_eq!(delivery(&queue), stands.map(|(id, delivery)| (id.to_string(), delivery)));
    assert_eq!(queue.recovered().collect::<Vec<_>>(), [("back", true)]);
    assert!(queue.observe(started("read", false), &codex()).read.is_none());

    let again = serde_json::from_value(serde_json::to_value(Carried::Now(queue.clone())).unwrap());
    let Ok(Carried::Now(again)) = again else { panic!("this build's own is read as its own") };
    assert_eq!(again.listing(false), queue.listing(false));
}

/// Several prompts wait at one stage as the Server restarts. They go out, and
/// come back, in the order they were sent, though a JSON object says nothing
/// of the order of its keys: here each is written in the order of its names.
#[test]
fn a_restart_keeps_the_order_of_the_prompts() {
    let sent = ["z", "m", "a", "q"];
    let mut queue = Queue::default();
    sent.iter().for_each(|id| waits(&mut queue, id));
    let mut document = serde_json::to_value(Carried::Now(queue)).unwrap();
    document.sort_all_objects();
    let carried: Carried = serde_json::from_value(document).unwrap();
    let mut queue = carried.open(Vec::new(), codex(), Vec::new());
    assert_eq!(queue.next_to_go().unwrap().id, "z");
    queue.give_back_waiting();
    assert_eq!(back(&queue), sent);
}

/// It had asked its provider for a prompt back, and for one it had let go of
/// itself, when it handed over. The answers mean here what they did there.
#[test]
fn what_an_earlier_server_asked_its_provider_is_answered_here() {
    let earlier = serde_json::json!({
        "items": [{"id": "native", "client_id": "queued", "text": "wire"}],
        "metadata": {"pending": {"queued": "queued"}, "consumed": ["resent"]},
        "admitting": [],
        "path": "queue.json",
        "cancel": {"id": "native", "text": "wire", "then": "Resend"},
        "recovered": [],
        "resend": ["goes out", "then this"],
        "dropped": ["let go"],
    });
    let carried: Carried = serde_json::from_value(earlier).unwrap();
    let mut queue = carried.open(Vec::new(), codex(), Vec::new());
    let answered = |id: &str, cancelled| QueueEvent::Cancelled { id: id.into(), cancelled, error: None };
    assert_eq!(queue.observe(answered("let go", false), &codex()).notice, None, "it is no news");
    assert_eq!(queue.next_to_go().unwrap().text, "goes out");
    queue.observe(answered("native", true), &codex());
    let mut goes = Vec::new();
    while let Some(next) = queue.next_to_go() {
        queue.sent(&next.id);
        goes.push(next.text);
    }
    assert_eq!(goes, ["queued", "goes out", "then this"]);
}
