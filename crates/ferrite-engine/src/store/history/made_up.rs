//! Made-up Threads that live on after they were opened (`lived`), with all
//! that can come between two lines.

use std::collections::{BTreeMap, BTreeSet};

use ferrite_core::transcript::Input;
use ferrite_core::{DecisionDelivery, RunState, SessionControl, SessionEvent};

use super::lived::{outcome, shrink, Lived, Step};
use super::window::{Answers, Link, IN_TURN, LINKS};
use super::world::World;
use crate::store::compat_tests::scratch;
use crate::store::revive_tests::Rng;
use crate::store::Store;

/// The Thread of seed `seed`, opened somewhere in it.
fn made_up(seed: u64) -> Vec<Step> {
    let store = Store::open(scratch("made-up")).unwrap();
    let id = World::write(&store, seed, 1 + seed as usize % 9);
    let log = std::fs::read_to_string(store.log_path(id)).unwrap();
    let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let lines: Vec<&str> = log.split_inclusive('\n').collect();
    let open = 1 + rng.below(lines.len() as u64 - 1) as usize;
    let mut steps = Vec::new();
    let mut started = BTreeSet::new();
    let mut running = BTreeSet::new();
    let mut lines = lines.into_iter().enumerate().peekable();
    while let Some((at, line)) = lines.next() {
        if at == open {
            // A crash can lose the last newline, once the header is there.
            let torn = at > 1 && rng.below(4) == 0;
            if let Some(Step::Line(last)) = steps.last_mut().filter(|_| torn) {
                last.pop();
            }
            steps.push(Step::Open);
            steps.extend((0..rng.below(4)).map(|_| Step::Load(rng.below(5) as usize)));
            steps.push(Step::Connect);
        }
        if let Some(call) = call_of(line).filter(|call| started.insert(call.id.clone())) {
            let drafts = if at < open { 0 } else { rng.below(3) };
            steps.extend((0..drafts).map(|_| call.draft()));
        }
        // A provider says what a call changed by the time it ends.
        let late = edited(line).is_some_and(|call| !running.contains(&call));
        if at >= open && late {
            continue;
        }
        runs(&mut running, line);
        steps.push(Step::Line(line.to_owned()));
        // A prompt and what is known of it are heard at once.
        let observed = |line: &str| line.starts_with(r#"{"type":"prompt_observation""#);
        let parts = lines.peek().is_none_or(|(_, next)| !observed(next));
        if at >= open && parts {
            steps.extend(meanwhile(&mut rng));
        }
    }
    steps
}

/// The call whose files `line` says changed.
fn edited(line: &str) -> Option<String> {
    let line: serde_json::Value = serde_json::from_str(line).ok()?;
    let event = &line["observation"]["event"];
    let changes = event["kind"] == "file_changes";
    changes.then(|| event["id"].as_str().map(str::to_owned))?
}

/// Which calls run after `line`. The end of anyone's turn ends them all.
fn runs(running: &mut BTreeSet<String>, line: &str) {
    let line: serde_json::Value = serde_json::from_str(line).unwrap_or_default();
    let event = &line["observation"]["event"];
    let call = || event["id"].as_str().unwrap_or_default().to_owned();
    let ends = |it: &serde_json::Value, at: &str| {
        let kinds = ["turn_ended", "closed", "rewind", "status", "detached", "background_turn_ended"];
        it[at].as_str().is_some_and(|kind| kinds.contains(&kind))
    };
    match event["kind"].as_str() {
        Some("tool_started") => drop(running.insert(call())),
        Some("tool_completed" | "tool_denied") => drop(running.remove(&call())),
        _ if ends(&line, "type") || ends(&line["observation"], "kind") || ends(event, "kind") => {
            running.clear();
        }
        _ => {}
    }
}

struct Call {
    id: String,
    name: String,
    input: serde_json::Value,
}

/// The call of Main's that `line` starts.
fn call_of(line: &str) -> Option<Call> {
    let line: serde_json::Value = serde_json::from_str(line).ok()?;
    let main = &line["observation"];
    let started = &main["event"];
    if main["kind"] != "main_content" || started["kind"] != "tool_started" {
        return None;
    }
    let word = |name: &str| started[name].as_str().map(str::to_owned);
    Some(Call {
        id: word("id")?,
        name: word("name")?,
        input: started["input"].clone(),
    })
}

impl Call {
    /// While it is still being written.
    fn draft(&self) -> Step {
        Step::Hear(Input::Event(SessionEvent::ToolDraft {
            id: self.id.clone(),
            name: self.name.clone(),
            input: self.input.clone(),
        }))
    }
}

fn meanwhile(rng: &mut Rng) -> Vec<Step> {
    let mut somewhere = || rng.below(5) as usize;
    let at = somewhere();
    match rng.below(80) {
        0..=4 => vec![Step::Load(at)],
        5 => vec![Step::Load(at), Step::Look],
        6 => vec![Step::Hide(at)],
        23 | 24 => vec![Step::Down(at)],
        7 | 8 => vec![Step::Flush],
        9 | 10 => vec![Step::Look],
        11 => vec![Step::Connect, Step::Look],
        12 => vec![Step::Disconnect, Step::Look, Step::Connect],
        // Its Session ends inside its turn, as a restart ends it.
        31 | 32 => vec![
            Step::Hear(Input::Revived),
            Step::Look,
            Step::Disconnect,
            Step::Connect,
        ],
        13 => vec![Step::Hear(Input::Notice("Ferrite says".into()))],
        14 => vec![Step::Ask(at, DecisionDelivery::Blocking)],
        15 => vec![Step::Ask(at, DecisionDelivery::Async)],
        16..=18 => vec![Step::Answer(
            [Some(true), Some(false), None][rng.below(3) as usize],
        )],
        19 => vec![Step::Hear(Input::Event(SessionEvent::HookRan {
            id: format!("hook {}", rng.below(3)),
            name: "stop".into(),
            outcome: (rng.below(2) == 0).then(|| "ok".into()),
        }))],
        20 => vec![Step::Hear(Input::Event(SessionEvent::ThinkingTokens {
            estimated: rng.below(900),
        }))],
        21 | 22 => vec![Step::Running],
        27..=30 => vec![Step::Hear(Input::Event(SessionEvent::RunState {
            state: [RunState::Running, RunState::RequiresAction, RunState::Idle]
                [rng.below(3) as usize],
        }))],
        25 | 26 => {
            let mode = "plan".into();
            vec![Step::Hear(Input::Event(SessionEvent::ControlRefused {
                control: SessionControl::SetPermissionMode { mode },
                message: format!("refused {}", rng.below(2)),
            }))]
        }
        33..=36 => vec![Step::Attach(at)],
        // One window opens and another at once: an answer to the first may
        // still be on its way.
        37 | 38 => vec![Step::Load(at), Step::Attach(at), Step::Load(at)],
        39 => vec![Step::Unheard("taken unheard".into()), Step::Look, Step::Connect],
        40 => vec![Step::HandOver],
        41 | 42 => vec![Step::HandOff],
        43 => vec![Step::Rewind(rng.below(3) as usize)],
        44 | 45 => vec![Step::Nest(at)],
        46 => vec![Step::Stick(true)],
        47 => vec![Step::Stick(false)],
        48 => vec![Step::Refuse],
        49 => vec![Step::Ask(at, DecisionDelivery::Async), Step::Attach(at)],
        50..=53 => ["a", "b"]
            .map(|text| {
                let text = text.into();
                Step::Hear(Input::Event(SessionEvent::TextDelta { text }))
            })
            .into(),
        _ => vec![],
    }
}

/// Live through each seed's Thread. Each kind of difference is told once, by
/// the fewest steps that still show it.
fn every_seed_lives(seeds: std::ops::Range<u64>, links: &[Link]) -> Answers {
    let mut kinds: BTreeMap<String, (usize, u64)> = BTreeMap::new();
    let mut all = Answers::default();
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    for seed in seeds {
        match outcome(&made_up(seed), links) {
            Ok(Lived { answers, .. }) => {
                all.taken += answers.taken;
                all.dropped += answers.dropped;
            }
            Err(differs) => kinds.entry(differs.what).or_insert((0, seed)).0 += 1,
        }
    }
    let told: Vec<String> = kinds
        .iter()
        .map(|(what, (seeds, first))| {
            let steps = shrink(made_up(*first), links, what);
            let detail = outcome(&steps, links).err().map(|it| it.detail);
            let steps: Vec<_> = steps.iter().map(Step::to_string).collect();
            format!(
                "==== {what}: {seeds} seeds, the first {first}\n{}\n{}",
                steps.join("\n"),
                detail.unwrap_or_default()
            )
        })
        .collect();
    std::panic::set_hook(hook);
    assert!(told.is_empty(), "{}", told.join("\n\n"));
    all
}

#[test]
fn a_thread_opened_from_pages_lives_as_one_replayed_whole() {
    let all = every_seed_lives(0..10, &LINKS);
    assert!(all.dropped > 0, "no answer came out of its turn: {all:?}");
}

/// The same property over more seeds, for rarer interleavings.
#[test]
#[ignore = "soak: the full seed sweep"]
fn a_thread_opened_from_pages_lives_as_one_replayed_whole_across_many_seeds() {
    every_seed_lives(0..500, &LINKS);
}

/// The same where no answer is lost, and so none may be dropped.
#[test]
#[ignore = "soak: the full seed sweep"]
fn a_thread_whose_answers_come_in_turn_takes_each_across_many_seeds() {
    every_seed_lives(0..500, &IN_TURN);
}
