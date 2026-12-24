//! The queue as a restart hands it over: this build's, or that of a Server
//! from before each prompt had one stage.
use super::*;

/// A queue on its way to the Server that takes over.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
pub(in super::super) enum Carried {
    Now(Queue),
    #[serde(skip_serializing)]
    Earlier(Earlier),
}

/// What a Server up to schema 20 hands over: a list for each place a prompt
/// can be. It kept beside the queue what waited for the Session.
#[derive(Deserialize)]
pub(in super::super) struct Earlier {
    items: Vec<QueuedPrompt>,
    metadata: Metadata,
    admitting: Vec<String>,
    /// For the Composer, each ahead of its draft or not.
    recovered: Vec<(String, bool)>,
    /// What a provider that keeps its queue held when its Session went.
    #[serde(default)]
    unsettled: Vec<String>,
    cancel: Option<Asked>,
    /// Taken back to go out again at once, the first to go first.
    resend: Vec<String>,
    /// The native ids it had asked its provider to drop.
    dropped: Vec<String>,
}

/// The prompt it had asked its provider for back.
#[derive(Deserialize)]
struct Asked {
    /// The provider's.
    id: String,
    then: Then,
}

#[derive(Deserialize)]
struct Metadata {
    /// Handed to the provider and not seen read.
    pending: IndexMap<String, String>,
    consumed: Vec<String>,
    #[serde(default)]
    after_turn: Vec<Held>,
}

impl Carried {
    /// The queue, over a log that holds `held`, each where that says it is. An earlier Server's `awaiting`
    /// waits for the Session, and what it had handed over went to `to`.
    pub fn open(self, awaiting: Vec<Held>, to: Handed, held: Vec<(String, Went)>) -> Queue {
        let mut queue = match self {
            Carried::Now(queue) => queue,
            Carried::Earlier(earlier) => earlier.open(awaiting, to),
        };
        for (id, went) in held {
            queue.lines.are(&id, went);
        }
        queue
    }
}

impl Earlier {
    fn open(self, awaiting: Vec<Held>, to: Handed) -> Queue {
        let Self { items, metadata, admitting, recovered, unsettled, cancel, resend, dropped } = self;
        let mut queue = Queue::default();
        metadata.consumed.into_iter().for_each(|id| queue.over(id));
        let mut pending = metadata.pending;
        let mut handed = |queue: &mut Queue, id: String, at: At| {
            if let Some(text) = pending.shift_remove(&id) {
                queue.insert(Held { id, text }, Stage::Handed { to: to.clone(), at });
            }
        };
        for item in items {
            let id = stable_id(&item).to_string();
            handed(&mut queue, id.clone(), At::Queued { native: item.id.clone() });
            if !queue.prompts.contains_key(&id) {
                queue.insert(Held { id, text: item.text }, Stage::Foreign { native: item.id });
            }
        }
        let since = ferrite_core::clock::instant();
        for id in admitting {
            handed(&mut queue, id, At::Sending { since });
        }
        for id in unsettled {
            handed(&mut queue, id, At::Gone);
        }
        for (id, text) in pending {
            queue.insert(Held { id, text }, Stage::Handed { to: to.clone(), at: At::Unlisted { since } });
        }
        for held in awaiting {
            queue.insert(held, Stage::Waits(Until::SessionTakes));
        }
        for held in metadata.after_turn {
            queue.insert(held, Stage::Waits(Until::TurnEnds));
        }
        for (text, prepend) in recovered {
            queue.give_back_held(Held { id: mint_prompt_id(), text }, prepend);
        }
        resend.into_iter().rev().for_each(|text| queue.goes_next(text));
        queue.cancel = cancel.and_then(|Asked { id: native, then }| {
            let id = queue.ids(|stage| stage.native() == Some(native.as_str())).pop()?;
            Some(Cancelling { native, id, then })
        });
        // Which prompt each was it does not say, and nothing of it is left.
        queue.dropping = dropped.into_iter().map(|native| (native.clone(), Dropping { id: native, asked: true })).collect();
        queue
    }
}
