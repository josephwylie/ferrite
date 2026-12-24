//! Native queue RPC correlation and serialized, all-page reconciliation.
//!
//! Input written while a turn runs is *steered* (`turn/steer`): the server
//! folds it into the running turn at its next tool boundary, as the Codex
//! CLI's own Enter does. Only input with no turn to steer goes through the
//! after-turn queue (`thread/queue/add`). Both are mirrored the same way;
//! a steer's mirror id carries the `steer:` prefix because the server never
//! names it and cannot take it back.
use ferrite_core::{QueueEvent, QueuedPrompt, SessionEvent};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;

/// The mirror id of a steered prompt: the server names only the turn.
fn steer_id(client_id: &str) -> String {
    format!("steer:{client_id}")
}

/// Whether a mirror id names a steered prompt rather than a queued one.
pub(crate) fn is_steer_id(id: &str) -> bool {
    id.starts_with("steer:")
}

/// The server's refusals that mean the turn a steer names runs no more, from
/// its turn/steer handler (0.171.0): "no active turn to steer", and "expected
/// active turn id `…` but found `…`".
fn steer_missed_turn(error: &str) -> bool {
    error.contains("no active turn") || error.contains("expected active turn id")
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Queue {
    pub supported: bool,
    thread: String,
    next: u64,
    requests: HashMap<String, Request>,
    listing: bool,
    dirty: bool,
    early: Vec<Value>,
    paused: bool,
    page: Vec<QueuedPrompt>,
    /// The turn that ended last.
    ended: String,
    /// The steers refused because their turn was over, by that turn, whose
    /// end has not been heard yet. Until it is they would be steered into it
    /// again.
    refused: Vec<(String, String)>,
    /// Those whose turn has been heard to end, still to be said (`missed`).
    missed: Vec<String>,
}
#[derive(Serialize, Deserialize)]
enum Request {
    List,
    Add(String),
    Steer {
        client_id: String,
        input: Value,
        #[serde(default)]
        turn: String,
        /// Its turn ended before the server answered. The server says at once
        /// which steers a turn read, so it did not read this one, whatever it
        /// answers: it takes a steer into a turn it is just stopping, and
        /// drops it with that turn.
        #[serde(default)]
        over: bool,
    },
    Delete(String),
    Start,
}

impl Queue {
    fn request(&mut self, method: &str, params: Value, operation: Request) -> Value {
        self.next += 1;
        let id = format!("ferrite-queue-{}", self.next);
        self.requests.insert(id.clone(), operation);
        json!({"jsonrpc":"2.0", "id":id, "method":method,"params":params})
    }
    pub fn identify(&mut self, thread: &Value) -> Vec<SessionEvent> {
        self.thread = thread["id"].as_str().unwrap_or_default().into();
        self.paused = thread["turns"]
            .as_array()
            .and_then(|turns| turns.last())
            .is_some_and(|turn| turn["status"] == "interrupted");
        let mut events = Vec::new();
        if let Some(turns) = thread["turns"].as_array() {
            for turn in turns {
                if let Some(items) = turn["items"].as_array() {
                    for item in items {
                        let frame = json!({"method":"item/completed","params":{"threadId":self.thread,"item":item}});
                        for mut event in self.observe(&frame).0 {
                            if let SessionEvent::Queue(QueueEvent::Started { historical, .. }) =
                                &mut event
                            {
                                *historical = true;
                            }
                            events.push(event);
                        }
                    }
                }
            }
        }
        for frame in std::mem::take(&mut self.early) {
            events.extend(self.observe(&frame).0);
        }
        events
    }
    pub fn initialize(&mut self, thread: &str) -> Value {
        self.thread = thread.into();
        self.list(None)
    }
    fn list(&mut self, cursor: Option<&str>) -> Value {
        self.listing = true;
        self.request(
            "thread/queue/list",
            json!({"threadId":self.thread,"cursor":cursor,"limit":100}),
            Request::List,
        )
    }
    pub fn add(&mut self, client: &str, input: Value) -> Value {
        self.request(
            "thread/queue/add",
            json!({"threadId":self.thread,"clientUserMessageId":client,"input":input}),
            Request::Add(client.into()),
        )
    }
    /// Fold `input` into the running turn `turn` at its next tool boundary.
    pub fn steer(&mut self, client: &str, input: Value, turn: &str) -> Value {
        self.request(
            "turn/steer",
            json!({"threadId":self.thread,"expectedTurnId":turn,"clientUserMessageId":client,"input":input}),
            Request::Steer {
                client_id: client.into(),
                input,
                turn: turn.into(),
                over: self.ended == turn,
            },
        )
    }
    /// The turns that `ended` names run no more: no steer of theirs still
    /// unanswered is read. An earlier Server did not write down which turn a
    /// steer went into: it is the one that ran then.
    fn turns_over(&mut self, ended: impl Fn(&str) -> bool) {
        let ended = |turn: &str| turn.is_empty() || ended(turn);
        for request in self.requests.values_mut() {
            if let Request::Steer { turn, over, .. } = request {
                *over |= ended(turn);
            }
        }
        let refused = std::mem::take(&mut self.refused);
        let (missed, waits): (Vec<_>, Vec<_>) = refused.into_iter().partition(|(turn, _)| ended(turn));
        self.refused = waits;
        self.missed.extend(missed.into_iter().map(|(_, client_id)| client_id));
    }
    /// The steers their turn ended without, to be said after its end is.
    pub fn missed(&mut self) -> Vec<SessionEvent> {
        let missed = self.missed.drain(..);
        missed.map(|client_id| SessionEvent::Queue(QueueEvent::Missed { client_id })).collect()
    }
    /// A steer has no server-side handle: once submitted it belongs to the
    /// turn, and only an interrupt gets it back.
    pub fn delete(&mut self, id: &str) -> std::io::Result<Value> {
        if is_steer_id(id) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "Codex cannot take back input already steering the running turn; Escape interrupts and resends it",
            ));
        }
        Ok(self.request(
            "thread/queue/delete",
            json!({"threadId":self.thread,"queuedSubmissionId":id}),
            Request::Delete(id.into()),
        ))
    }
    pub fn observe(&mut self, frame: &Value) -> (Vec<SessionEvent>, Vec<Value>) {
        let mut events = Vec::new();
        let mut requests = Vec::new();
        if self.thread.is_empty() {
            if matches!(
                frame["method"].as_str(),
                Some("item/started" | "item/completed" | "turn/completed" | "turn/started")
            ) && self.early.len() < 256
            {
                self.early.push(frame.clone());
            }
            return (events, requests);
        }
        let scoped = frame["params"]["threadId"].as_str() == Some(self.thread.as_str());
        let turn = frame["params"]["turn"]["id"].as_str().unwrap_or_default();
        if scoped && frame["method"] == "turn/started" {
            self.paused = false;
            self.turns_over(|other| other != turn);
        }
        if scoped && frame["method"] == "turn/completed" {
            self.paused = frame["params"]["turn"]["status"] == "interrupted";
            self.turns_over(|other| other == turn);
            self.ended = turn.into();
        }
        if scoped && frame["method"] == "thread/queue/changed" {
            if self.listing {
                self.dirty = true;
            } else {
                requests.push(self.list(None));
            }
        }
        if scoped
            && matches!(
                frame["method"].as_str(),
                Some("item/started" | "item/completed")
            )
        {
            let item = &frame["params"]["item"];
            if item["type"] == "userMessage" {
                if let Some(client) = item["clientId"].as_str() {
                    {
                        events.push(SessionEvent::Queue(QueueEvent::Started {
                            historical: false,
                            client_id: client.into(),
                            text: item["content"].as_array().map(|parts| {
                                parts
                                    .iter()
                                    .filter_map(|part| part["text"].as_str())
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            }),
                        }));
                    }
                }
            }
        }
        let operation = frame["id"].as_str().and_then(|id| self.requests.remove(id));
        let result = &frame["result"];
        let error = frame.get("error").map(|e| {
            e["message"]
                .as_str()
                .unwrap_or("native queue request failed")
                .to_string()
        });
        match operation {
            Some(Request::Add(client_id)) => {
                if let Some(error) = error {
                    events.push(SessionEvent::Queue(QueueEvent::Failed { client_id, error }));
                } else if let Some(item) = prompt(&result["queuedSubmission"]) {
                    events.push(SessionEvent::Queue(QueueEvent::Accepted(item)));
                    if self.paused {
                        self.paused = false;
                        requests.push(self.request(
                            "thread/queue/start",
                            json!({"threadId":self.thread}),
                            Request::Start,
                        ));
                    }
                } else {
                    events.push(SessionEvent::Queue(QueueEvent::Failed {
                        client_id,
                        error: "invalid native queue acknowledgment; delivery uncertain".into(),
                    }));
                }
            }
            Some(Request::Steer { client_id, input, turn, over }) => {
                let missed = error.as_deref().is_none_or(steer_missed_turn);
                if over && missed {
                    events.push(SessionEvent::Queue(QueueEvent::Missed { client_id }));
                } else if let Some(error) = error {
                    if missed {
                        self.refused.push((turn, client_id));
                    } else {
                        events.push(SessionEvent::Queue(QueueEvent::Failed { client_id, error }));
                    }
                } else {
                    events.push(SessionEvent::Queue(QueueEvent::Accepted(QueuedPrompt {
                        id: steer_id(&client_id),
                        client_id,
                        text: input_text(&input),
                    })));
                }
            }
            Some(Request::Delete(id)) => {
                events.push(SessionEvent::Queue(QueueEvent::Cancelled {
                    id,
                    cancelled: error.is_none() && result["deleted"] == true,
                    error,
                }));
                if self.listing {
                    self.dirty = true;
                } else {
                    requests.push(self.list(None));
                }
            }
            Some(Request::List) => {
                if error.is_some() || !result["data"].is_array() {
                    self.supported = false;
                    self.listing = false;
                    self.page.clear();
                    let error = error.unwrap_or_else(|| "its answer has no list".into());
                    events.push(SessionEvent::Queue(QueueEvent::Unlisted {
                        error: format!("Codex did not say what its queue holds: {error}"),
                    }));
                } else {
                    self.supported = true;
                    self.page
                        .extend(result["data"].as_array().unwrap().iter().filter_map(prompt));
                    if let Some(cursor) = result["nextCursor"].as_str() {
                        requests.push(self.list(Some(cursor)));
                    } else {
                        self.listing = false;
                        if self.dirty {
                            self.dirty = false;
                            self.page.clear();
                            requests.push(self.list(None));
                        } else {
                            events.push(SessionEvent::Queue(QueueEvent::Snapshot(std::mem::take(
                                &mut self.page,
                            ))));
                        }
                    }
                }
            }
            Some(Request::Start) => {
                if let Some(error) = error {
                    self.paused = true;
                    events.push(SessionEvent::Queue(QueueEvent::Failed {
                        client_id: String::new(),
                        error: format!("native queue remains paused: {error}"),
                    }));
                }
            }
            None => {}
        }
        (events, requests)
    }
}
fn prompt(value: &Value) -> Option<QueuedPrompt> {
    value["input"].as_array()?;
    Some(QueuedPrompt {
        id: value["id"].as_str()?.into(),
        client_id: value["clientUserMessageId"]
            .as_str()
            .unwrap_or_default()
            .into(),
        text: input_text(&value["input"]),
    })
}
fn input_text(input: &Value) -> String {
    input
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|v| v["text"].as_str())
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_snapshot_pages_and_change_race_reconcile_before_publishing() {
        let capture: Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/codex-native-queue-0.153.4.json"
        ))
        .unwrap();
        let items = capture["after_process_restart"].as_array().unwrap();
        let mut queue = Queue::default();
        let request = queue.initialize("root");
        let (_, next) = queue.observe(
            &json!({"id":request["id"],"result":{"data":[items[0]],"nextCursor":"page2"}}),
        );
        assert!(queue.supported);
        queue.observe(&json!({"method":"thread/queue/changed","params":{"threadId":"root"}}));
        let (events, refresh) = queue
            .observe(&json!({"id":next[0]["id"],"result":{"data":[items[1]],"nextCursor":null}}));
        assert!(events.is_empty(), "a raced snapshot is not authoritative");
        let (events, _) = queue
            .observe(&json!({"id":refresh[0]["id"],"result":{"data":items,"nextCursor":null}}));
        assert!(
            matches!(&events[..], [SessionEvent::Queue(QueueEvent::Snapshot(items))] if items.len() == 2)
        );
        let add = queue.add("client", json!([]));
        let (events, _) = queue.observe(&json!({"id":add["id"],"error":{"message":"refused"}}));
        assert!(
            matches!(&events[..], [SessionEvent::Queue(QueueEvent::Failed { client_id, .. })] if client_id == "client")
        );
    }

    fn missed(events: &[SessionEvent]) -> Vec<&str> {
        let missed = events.iter().filter_map(|event| match event {
            SessionEvent::Queue(QueueEvent::Missed { client_id }) => Some(client_id.as_str()),
            _ => None,
        });
        missed.collect()
    }

    /// Every answer to a steer whose turn is over, before or after that is
    /// heard, says it was missed, once the turn's end has been said. Codex
    /// 0.171.0 answers one it admits into a turn it is stopping as taken, and
    /// drops it with the turn.
    #[test]
    fn a_steer_its_turn_ended_without_is_missed_whatever_the_answer() {
        let input = || json!([{"type":"text","text":"also"}]);
        let ends = json!({"method":"turn/completed","params":{"threadId":"root","turn":{"id":"turn-1","status":"interrupted"}}});
        let taken = json!({"result":{"turnId":"turn-1"}});
        let refused = |why: &str| json!({"error":{"message":why}});
        let gone = ["no active turn to steer", "expected active turn id `turn-1` but found `turn-2`"].map(refused);
        for answer in [taken].into_iter().chain(gone) {
            let mut queue = Queue::default();
            queue.initialize("root");
            let steer = queue.steer("c1", input(), "turn-1");
            queue.observe(&ends);
            assert!(queue.missed().is_empty(), "it is not answered");
            let mut answered = answer.clone();
            answered["id"] = steer["id"].clone();
            let (events, requests) = queue.observe(&answered);
            assert_eq!((missed(&events), requests.len()), (vec!["c1"], 0), "{answer}");
            // Steered as its end was heard, it names a turn that is over.
            let late = queue.steer("c2", input(), "turn-1");
            answered["id"] = late["id"].clone();
            assert_eq!(missed(&queue.observe(&answered).0), ["c2"], "{answer}");
        }
        let mut queue = Queue::default();
        queue.initialize("root");
        let steer = queue.steer("c1", input(), "turn-1");
        let mut answered = refused("no active turn to steer");
        answered["id"] = steer["id"].clone();
        let (events, _) = queue.observe(&answered);
        assert!(events.is_empty() && queue.missed().is_empty(), "the turn is still shown as running");
        queue.observe(&ends);
        assert_eq!(missed(&queue.missed()), ["c1"]);
    }

    /// The Server before this one handed its queue over with a steer in
    /// flight, and it did not write down into which turn. That is the turn
    /// that runs.
    #[test]
    fn a_steer_an_earlier_server_sent_is_missed_with_the_turn_that_runs() {
        let ends = json!({"method":"turn/completed","params":{"threadId":"root","turn":{"id":"turn-1","status":"interrupted"}}});
        let next = json!({"method":"turn/started","params":{"threadId":"root","turn":{"id":"turn-2"}}});
        for over in [ends, next] {
            let mut queue: Queue = serde_json::from_value(json!({
                "supported": true, "thread": "root", "next": 1, "listing": false, "dirty": false,
                "early": [], "paused": false, "page": [],
                "requests": {"ferrite-queue-1": {"Steer": {"client_id": "c1", "input": [{"type":"text","text":"also"}]}}},
            }))
            .unwrap();
            queue.observe(&over);
            let (events, _) = queue.observe(&json!({"id": "ferrite-queue-1", "result": {"turnId": "turn-1"}}));
            assert_eq!(missed(&events), ["c1"], "{over}");
        }
    }

    /// Mid-turn input steers the running turn, and a steer can never be
    /// deleted.
    #[test]
    fn a_steer_mirrors_by_client_id() {
        let mut queue = Queue::default();
        queue.initialize("root");
        let input = json!([{"type":"text","text":"also run the tests"}]);
        let steer = queue.steer("c1", input.clone(), "turn-1");
        assert_eq!(steer["method"], "turn/steer");
        assert_eq!(steer["params"]["expectedTurnId"], "turn-1");
        assert_eq!(steer["params"]["clientUserMessageId"], "c1");
        let (events, requests) =
            queue.observe(&json!({"id":steer["id"],"result":{"turnId":"turn-1"}}));
        assert!(requests.is_empty());
        assert!(
            matches!(&events[..], [SessionEvent::Queue(QueueEvent::Accepted(item))]
                if item.id == "steer:c1" && item.client_id == "c1" && item.text == "also run the tests")
        );
        assert!(queue.delete("steer:c1").is_err());
    }
}
