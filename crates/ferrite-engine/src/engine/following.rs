//! Following each Thread's agent (`workspace::follow`) off the pump. What an
//! agent touches is compared with its checkouts as the disk spells them, and
//! a folder can take seconds to answer (ADR 0009). So what is seen of an
//! agent waits here, in order, and is judged on a thread of its own; the
//! binding moves once that says where to.

use std::collections::VecDeque;
use std::sync::mpsc::TryRecvError;

use ferrite_core::doorbell;
use ferrite_core::git_read::canonical;
use serde_json::Value;

use super::*;
use crate::workspace::follow::{judged_by, Follow, Move};

/// What was seen of one Thread's agent. A restart carries it, what is not
/// judged yet included.
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Following {
    /// What it has gathered from what was judged.
    #[serde(flatten)]
    pub gathered: Follow,
    /// What was seen since, oldest first.
    #[serde(default)]
    seen: VecDeque<Seen>,
    #[serde(skip)]
    judging: Judging,
}

/// The answer to come, for a copy to do without: it judges `seen` again.
#[derive(Default)]
struct Judging(Option<Receiver<Judged>>);

impl Clone for Judging {
    fn clone(&self) -> Self {
        Self::default()
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) enum Seen {
    Started { id: String, name: String, input: Value },
    Completed {
        id: String,
        is_error: bool,
        #[serde(with = "ferrite_core::clock::carried")]
        at: Instant,
    },
    /// Git's worktrees of the Thread's repository, as listed then.
    Listed {
        listed: Vec<PathBuf>,
        #[serde(with = "ferrite_core::clock::carried")]
        at: Instant,
    },
}

/// Where the Thread is while what was seen is judged.
struct Place {
    binding: WorkspaceBinding,
    cwd: PathBuf,
    /// Its worktree, when Ferrite did not make it: gone, the Thread goes
    /// back to the main checkout.
    adopted: Option<PathBuf>,
}

/// What came of judging the oldest `judged` of what was seen: up to the one
/// that moves the Thread, since the rest is seen from there.
struct Judged {
    gathered: Follow,
    judged: usize,
    moved: Option<WorkspaceBinding>,
}

impl Following {
    pub fn see(&mut self, seen: Seen) {
        self.seen.push_back(seen);
    }

    pub fn wants_listing(&self) -> bool {
        self.gathered.wants_listing()
    }

    /// Where the agent moved next, by what was seen of it since `place`, or
    /// none: what is left is being judged, or nothing is.
    fn next_move(&mut self, place: impl Fn() -> Option<Place>, in_place: bool) -> Option<WorkspaceBinding> {
        loop {
            let judged = match self.judging.0.take() {
                Some(judging) => match judging.try_recv() {
                    Ok(judged) => judged,
                    Err(TryRecvError::Empty) => {
                        self.judging = Judging(Some(judging));
                        return None;
                    }
                    // It is judged again.
                    Err(TryRecvError::Disconnected) => continue,
                },
                None if self.seen.is_empty() => return None,
                None => {
                    let Some(place) = place() else {
                        self.seen.clear();
                        return None;
                    };
                    let (gathered, seen) = (self.gathered.clone(), self.seen.clone());
                    if !in_place {
                        let (told, judging) = doorbell::channel();
                        std::thread::spawn(move || {
                            ferrite_core::spawn::serve_the_operator();
                            let _ = told.send(judge(gathered, seen, &place));
                        });
                        self.judging = Judging(Some(judging));
                        return None;
                    }
                    judge(gathered, seen, &place)
                }
            };
            self.gathered = judged.gathered;
            self.seen.drain(..judged.judged);
            if judged.moved.is_some() {
                return judged.moved;
            }
        }
    }
}

/// A Thread that parked before all that was seen of its agent was judged.
/// Nothing is asked of it until that is (`Engine::waits_for`), so it opens
/// again where its agent went.
pub(super) struct Parting {
    follow: Following,
    binding: WorkspaceBinding,
    root: Option<PathBuf>,
    told: Settles,
}

impl Parting {
    /// None where all was judged.
    pub fn of(follow: Following, binding: Option<WorkspaceBinding>, root: Option<PathBuf>) -> Option<Self> {
        let binding = binding.filter(|_| !follow.seen.is_empty())?;
        Some(Self { follow, binding, root, told: Settles::pending().0 })
    }

    pub fn over(&self) -> Receipt {
        self.told.receipt()
    }
}

/// Judge `seen`, asking the disk.
fn judge(mut gathered: Follow, seen: VecDeque<Seen>, place: &Place) -> Judged {
    let mut judged = 0;
    for seen in seen {
        judged += 1;
        let moved = match seen {
            Seen::Started { id, name, input } => gathered.observe_started(&id, &name, &input, &place.cwd),
            Seen::Completed { id, is_error, at } => gathered.observe_completed(&id, is_error, at),
            Seen::Listed { listed, at } => gathered.observe_listing(listed, at, place.adopted.as_deref()),
        };
        let moved = moved.map(|moved| place.after(moved)).filter(|next| *next != place.binding);
        if moved.is_some() {
            return Judged { gathered, judged, moved };
        }
    }
    Judged { gathered, judged, moved: None }
}

impl Place {
    fn after(&self, moved: Move) -> WorkspaceBinding {
        let repo = self.binding.repo().to_path_buf();
        match moved {
            Move::Into(path) if canonical(&path) != canonical(&repo) => WorkspaceBinding::Worktree { repo, path },
            Move::Into(_) | Move::ToMain => WorkspaceBinding::Main { checkout: repo },
        }
    }
}

/// Main's tool calls, as `follow` wants to see them: a start with its input,
/// or a finish with its verdict. Subagents never move the Thread — they may
/// well be working somewhere else on purpose.
pub(super) fn seen_in(event: &SessionEvent) -> Option<Seen> {
    use ferrite_core::activity::{ActivityEvent, ExecutionEvent};
    match event {
        SessionEvent::ToolStarted { id, name, input }
        | SessionEvent::Activity(ActivityEvent::MainContent {
            event: ExecutionEvent::ToolStarted { id, name, input },
            ..
        }) => Some(Seen::Started { id: id.clone(), name: name.clone(), input: judged_by(input) }),
        SessionEvent::ToolCompleted { id, is_error, .. }
        | SessionEvent::Activity(ActivityEvent::MainContent {
            event: ExecutionEvent::ToolCompleted { id, is_error, .. },
            ..
        }) => Some(Seen::Completed { id: id.clone(), is_error: *is_error, at: ferrite_core::clock::instant() }),
        _ => None,
    }
}

impl Engine {
    /// Move each Thread to where its agent was found to have gone, and have
    /// what was seen since judged.
    pub(super) fn follow_agents(&mut self) {
        let in_place = self.parked_listing.in_place();
        for (_, state) in self.threads.walk_mut() {
            let wanted = state.follow.wants_listing();
            loop {
                let (binding, root) = (state.workspace.as_ref(), state.session_project_root.as_deref());
                let place = || place_of(binding?, root, &self.registry);
                let Some(next) = state.follow.next_move(place, in_place) else {
                    break;
                };
                state.state_changed = true;
                rebind(state, next);
            }
            state.state_changed |= state.follow.wants_listing() != wanted;
        }
    }

    /// Whether where a parked Thread's agent went is still being judged.
    pub fn places_a_park(&self) -> bool {
        !self.partings.is_empty()
    }

    /// Bind each parked Thread to where its agent was as it parked.
    pub(super) fn place_parks(&mut self) {
        let in_place = self.parked_listing.in_place();
        for (thread, mut parting) in std::mem::take(&mut self.partings) {
            let Parting { follow, binding, root, .. } = &mut parting;
            while let Some(next) =
                follow.next_move(|| place_of(binding, root.as_deref(), &self.registry), in_place)
            {
                let bound = PersistedBinding::from_live(&next);
                if let Err(error) = self.store.amend(thread, |facts| facts.workspace = Some(bound)) {
                    ferrite_core::log!("thread {thread}: that its agent moved could not be saved: {error}");
                    continue;
                }
                *binding = next;
                follow.gathered.reset();
                // Its row says where it works.
                self.parked_listing.reread(thread);
            }
            match parting.follow.seen.is_empty() {
                true => parting.told.settle(Ok(())),
                false => {
                    self.partings.insert(thread, parting);
                }
            }
        }
    }
}

fn place_of(binding: &WorkspaceBinding, root: Option<&Path>, registry: &Registry) -> Option<Place> {
    let cwd = checkout::effective_cwd(root, Some(binding))?.to_path_buf();
    let adopted = match binding {
        WorkspaceBinding::Worktree { path, .. } if registry.branch_for(path).is_none() => Some(path.clone()),
        _ => None,
    };
    Some(Place { binding: binding.clone(), cwd, adopted })
}

/// The agent moved to `next`: the header is rewritten first, so a Thread
/// parked a moment later revives there too; a refused rewrite leaves the
/// binding as it was — the log and the live state never disagree. The live
/// Session is not restarted: the agent already works there by its own paths,
/// and the next spawn (revive, watchdog restart) lands in the new cwd
/// through the one cwd chain.
fn rebind(state: &mut Thread, next: WorkspaceBinding) {
    let bound = PersistedBinding::from_live(&next);
    if let Err(error) = state.writer.amend(|facts| facts.workspace = Some(bound)) {
        state.apply(Input::Notice(format!(
            "that its agent moved could not be saved: {error}"
        )));
        return;
    }
    state.workspace = Some(next);
    state.follow.gathered.reset();
}
