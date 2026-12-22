//! A Thread's prompts on their way into a turn as the Composer shows
//! them: what became of one sent, each one queued, and where it stands.
//! The queue that holds them is the Engine's.

/// Where a prompt the operator queued stands on its way into a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    /// Ferrite holds it: no Session can take it yet.
    Holding,
    /// Handed to the provider, which has not acknowledged it yet.
    Sending,
    /// Waiting for the running turn to end, held by Ferrite or in the
    /// provider's queue.
    Queued,
    /// Folded into the running turn at its next tool boundary (Codex).
    Steering,
    /// In the provider's queue while a turn runs, joining that turn at its
    /// next tool round and still to be taken back until then (Claude,
    /// `Session::queue_folds`).
    Folding,
    /// A state this build does not know, or a Server too old to say.
    #[serde(other)]
    Unknown,
}

impl Delivery {
    /// Whether a prompt standing here is said in the chat, on its way to
    /// the agent, rather than in the queue strip. `steers`: its Session
    /// folds what is sent mid-turn into that turn.
    pub fn in_chat(self, steers: bool) -> bool {
        match self {
            Self::Holding | Self::Steering | Self::Folding => true,
            Self::Sending => steers,
            Self::Queued | Self::Unknown => false,
        }
    }
}

/// What a message sent while a turn runs does: joins that turn, or waits
/// for it to end. A provider that cannot steer queues either.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FollowUp {
    Queue,
    #[default]
    #[serde(other)]
    Steer,
}

impl FollowUp {
    pub fn other(self) -> Self {
        match self {
            Self::Queue => Self::Steer,
            Self::Steer => Self::Queue,
        }
    }

    pub fn is_steer(&self) -> bool {
        *self == Self::Steer
    }
}

/// One queued prompt, as the Composer shows it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct QueueItem {
    /// Stable from the moment it is queued until a turn picks it up: the
    /// client id it is held and handed to the provider under. What cancel
    /// and edit name it by.
    pub id: String,
    pub text: String,
    pub delivery: Delivery,
}

/// What became of a prompt the operator sent, as far as the Engine can
/// tell at once. The caller keeps the whole draft until it knows.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "a refused or unconfirmed send leaves the draft with the caller"]
pub enum Admission {
    /// On the wire: the Session has it.
    Delivered,
    /// Waiting for the Session to start. If it never does, the prompt comes
    /// back through `take_retrieved_prompt`.
    Held,
    /// Not sent, and nothing will send it: the words say why.
    Refused(String),
    /// The Server did not say whether it took the prompt (it never answered
    /// or went away mid-act): sending again may duplicate it.
    Unconfirmed(String),
    /// Not sent: the window held it through a restart that did not go
    /// through (ADR 0054). Nothing in the Thread says so: the words do.
    NotSent(String),
}

/// A new id for a prompt the window sends (`Op::Send`'s `prompt_id`): a
/// random UUID, the shape a provider takes a prompt's id in.
pub fn mint_prompt_id() -> String {
    let mut bytes: [u8; 16] = rand::random();
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// Whether `id` has a UUID's shape: a Server hands a window's prompt id
/// to a provider only then.
pub fn is_prompt_id(id: &str) -> bool {
    let groups: Vec<&str> = id.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.bytes().all(|byte| byte.is_ascii_hexdigit()))
}
