//! Where the Factory keeps itself (#226; ADR 0025, 0037). Each Project's
//! part is its own file beside the Store, and its Archive another, so one
//! Project's store failing leaves every other Project's Factory running,
//! and a write costs that one Project's board, never every Task the
//! Factory has held.
//!
//! Persist, then act. A change shows at once and is handed to its file's
//! lane (`Store`); what it sets off, and whoever asked for it, waits until
//! the disk has it. One the disk refuses is withdrawn with every change
//! made from it, and what the Server reported it did (a Worker started, a
//! read come back) is taken again over what the disk holds and saved later:
//! it already happened. The step decides nothing for a Project whose last
//! change is not on disk, so what was withdrawn of its own it decides
//! again. An idle pass writes nothing and copies nothing.
//!
//! The next ids are kept in a file of their own, on disk before any part
//! that holds an id they gave: one Project's unreadable part cannot make
//! another give its ids again.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{
    starts, Answer, Command, Effect, Refusal, RefusalCode, Runs, Seen, State, FILE_NAME,
    SCHEMA_VERSION,
};
use ferrite_core::factory_board::{
    Board, Coordinator, Status, Task, TaskId, Workflow, WorkflowId, DEFAULT_LIMIT,
};
use ferrite_core::project::ProjectId;
use ferrite_core::ThreadId;

use crate::store::{wait_all, Change, Document, Documents, Receipt};

/// The directory beside the Store that holds each Project's part.
pub const DIR_NAME: &str = "factory";

/// How long a Project the disk refused waits before it is saved again.
const RETRY_MS: i64 = 1_000;

/// One Project's archived Tasks, as written.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Archived {
    version: u32,
    tasks: Vec<Task>,
}

/// One Project's part of the Factory.
struct Part {
    /// Its board: its Workflows, its Coordinator and proposals, and the
    /// Tasks not in its Archive's file. An archived Task stays here until
    /// that file holds it, so no failed write loses one.
    state: State,
    /// Its board as the disk holds it.
    saved: State,
    /// The changes of its board handed over and not on disk, in order.
    saving: VecDeque<Saving>,
    /// What the Server reported and the disk has not: kept when the change
    /// that brought it is withdrawn.
    facts: Vec<(Command, i64)>,
    /// Its board says what no save carries.
    unsaved: bool,
    /// What the board's changes set off, until a save carries them.
    held: Vec<Effect>,
    /// Its archived Tasks, in the order they were archived.
    archive: Document<Vec<Task>>,
    /// What waits for the Archive's file: what a delete sets off.
    deleting: Vec<(Receipt, Vec<Effect>)>,
    /// Why its files could not be read: it refuses every command, steps
    /// nothing and is never written.
    unreadable: Option<String>,
    /// Why the disk refused its board last, and its Archive; cleared by the
    /// next save it takes.
    failing: Option<String>,
    archive_failing: Option<String>,
    /// No earlier than this is each saved again unasked.
    retry_ms: i64,
    archive_retry_ms: i64,
}

/// One change of a board, handed over.
struct Saving {
    state: State,
    /// What it set off, once it is on disk.
    effects: Vec<Effect>,
    /// How many of the part's `facts` it carries.
    facts: usize,
    receipt: Receipt,
}

/// The files the parts are saved to.
#[derive(Clone)]
struct Files {
    dir: PathBuf,
    documents: Documents,
}

impl Files {
    fn read<T: serde::de::DeserializeOwned>(&self, path: &Path) -> io::Result<Option<T>> {
        let bytes = self.documents.read(path)?;
        bytes.map(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::other)).transpose()
    }

    /// Hand over what `path` is to hold, after `after`. Whoever is being
    /// answered waits for it only when it is `owed`.
    fn save(
        &self,
        path: PathBuf,
        value: &impl Serialize,
        after: Vec<Receipt>,
        owed: bool,
    ) -> io::Result<Receipt> {
        let documents = if owed { self.documents.clone() } else { self.documents.unasked() };
        documents.promise(path, Change::Whole(serde_json::to_vec_pretty(value)?), after)
    }

    fn save_archive(&self, project: ProjectId, tasks: &[Task], after: Vec<Receipt>, owed: bool) -> io::Result<Receipt> {
        let archived = Archived { version: SCHEMA_VERSION, tasks: tasks.to_vec() };
        self.save(archive_path(&self.dir, project), &archived, after, owed)
    }
}

/// The next Task's, Workflow's and proposal's numbers, across every
/// Project: an id is never given twice by one Server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Ids {
    task: u64,
    workflow: u64,
    proposal: u64,
}

impl Ids {
    /// What a Project's State gives next, before it makes anything.
    fn lend(self, state: &mut State) {
        state.next = self.task;
        state.next_workflow = self.workflow;
        state.next_proposal = self.proposal;
    }

    /// What follows once `state` has made what it made.
    fn of(state: &State) -> Self {
        Self {
            task: state.next,
            workflow: state.next_workflow,
            proposal: state.next_proposal,
        }
    }

    fn max(self, other: Self) -> Self {
        Self {
            task: self.task.max(other.task),
            workflow: self.workflow.max(other.workflow),
            proposal: self.proposal.max(other.proposal),
        }
    }
}

/// Where a command's subject is.
enum Found {
    Board(ProjectId),
    Archive(ProjectId),
}

pub struct Factory {
    parts: BTreeMap<ProjectId, Part>,
    /// Where the parts are saved; `None` keeps them in memory (tests).
    files: Option<Files>,
    ids: Ids,
    /// The ids file.
    ids_kept: Document<Ids>,
    revision: u64,
    /// Moves only when an Archive changes.
    archive_revision: u64,
    /// Effects decided by commands, handed out by the next step.
    pub(super) pending: Vec<Effect>,
    /// How many Tasks may be Working at once, across every Project.
    limit: usize,
    /// Each GitHub start's reads, kept only while the Server runs.
    pub(super) polls: BTreeMap<WorkflowId, starts::Poll>,
    /// The Workers that were working when it was loaded and have not been
    /// seen since: lost, it was the restart that lost them (#226).
    restarted: BTreeSet<ThreadId>,
    /// The Tasks that were working with no Worker yet when it was loaded:
    /// the restart came between deciding to start one and starting it.
    unstarted: BTreeSet<TaskId>,
    /// Why the whole store could not be read (an older single file): it
    /// refuses every command, steps nothing and writes nothing.
    trouble: Option<String>,
}

fn fresh_state(ids: Ids) -> State {
    State {
        version: SCHEMA_VERSION,
        next: ids.task,
        next_workflow: ids.workflow,
        next_proposal: ids.proposal,
        ..State::default()
    }
}

fn failed(message: impl Into<String>) -> Refusal {
    Refusal::new(RefusalCode::Failed, message)
}

/// The number in an id such as `t-12`: their order is the order they
/// were made in.
fn number(id: &str) -> u64 {
    id.rsplit('-')
        .next()
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

fn newer(path: &Path, version: u32) -> io::Result<()> {
    if version > SCHEMA_VERSION {
        return Err(io::Error::other(format!(
            "{} is from a newer Ferrite (version {version})",
            path.display()
        )));
    }
    Ok(())
}

fn unreadable(path: &Path, error: impl std::fmt::Display) -> String {
    format!(
        "The Factory's store at {} could not be read, so nothing in it runs and nothing is \
         saved: {error}. Fix or move the file and restart Ferrite.",
        path.display()
    )
}

fn part_path(dir: &Path, project: ProjectId) -> PathBuf {
    dir.join(format!("{}.json", project.get()))
}

fn archive_path(dir: &Path, project: ProjectId) -> PathBuf {
    dir.join(format!("{}.archive.json", project.get()))
}

fn ids_path(dir: &Path) -> PathBuf {
    dir.join("ids.json")
}

/// Hand over the next ids if they moved, for a part that holds one: what
/// that part's save comes after.
fn save_ids(files: &Files, kept: &mut Document<Ids>, ids: Ids) -> io::Result<Vec<Receipt>> {
    if ids != **kept {
        kept.change(ids, |after| files.save(ids_path(&files.dir), &ids, after, false))?;
    }
    Ok(kept.unsaved().cloned().into_iter().collect())
}

fn unsaved(error: impl std::fmt::Display) -> String {
    format!(
        "The Factory could not be saved, so what it decided waits: {error}. It tries again on \
         its own."
    )
}

/// The archived Task a script's repeated submission already started.
fn archived_submission(command: &Command, archive: &[Task]) -> Option<TaskId> {
    let Command::Submit {
        workflow, identity, ..
    } = command
    else {
        return None;
    };
    let request = starts::script_request(workflow, identity);
    archive
        .iter()
        .find(|task| task.request.as_deref() == Some(request.as_str()))
        .map(|task| task.id.clone())
}

/// An older Factory in one file: split into each Project's part and
/// Archive, saved, and the old file set aside. It waits for the disk: the
/// Factory opens before the Server serves.
fn migrate(files: &Files, state: State, legacy: &Path) -> io::Result<()> {
    let ids = Ids {
        task: state.next.max(1),
        workflow: state.next_workflow.max(1),
        proposal: state.next_proposal.max(1),
    };
    let (archived, tasks): (Vec<Task>, Vec<Task>) = state.tasks.into_iter().partition(Task::archived);
    let mut parts: BTreeMap<ProjectId, (State, Vec<Task>)> = BTreeMap::new();
    fn part(parts: &mut BTreeMap<ProjectId, (State, Vec<Task>)>, project: ProjectId, ids: Ids) -> &mut (State, Vec<Task>) {
        parts.entry(project).or_insert_with(|| (fresh_state(ids), Vec::new()))
    }
    for task in archived {
        part(&mut parts, task.project, ids).1.push(task);
    }
    for task in tasks {
        part(&mut parts, task.project, ids).0.tasks.push(task);
    }
    for workflow in state.workflows {
        part(&mut parts, workflow.project, ids).0.workflows.push(workflow);
    }
    for coordinator in state.coordinators {
        part(&mut parts, coordinator.project, ids).0.coordinators.push(coordinator);
    }
    for proposal in state.proposals {
        part(&mut parts, proposal.project, ids).0.proposals.push(proposal);
    }
    let mut saves = Vec::new();
    for (project, (board, archive)) in &parts {
        if !archive.is_empty() {
            saves.push(files.save_archive(*project, archive, Vec::new(), false)?);
        }
        saves.push(files.save(part_path(&files.dir, *project), board, Vec::new(), false)?);
    }
    let documents = files.documents.unasked();
    let mut aside = legacy.as_os_str().to_owned();
    aside.push(".migrated");
    let kept = documents.promise(aside.into(), Change::Whole(std::fs::read(legacy)?), saves)?;
    let gone = documents.promise(legacy.to_path_buf(), Change::Remove, vec![kept])?;
    wait_all(&[gone]).map_err(io::Error::other)
}

impl Part {
    fn new(state: State) -> Self {
        Self {
            saved: state.clone(),
            state,
            saving: VecDeque::new(),
            facts: Vec::new(),
            unsaved: false,
            held: Vec::new(),
            archive: Document::new(Vec::new()),
            deleting: Vec::new(),
            unreadable: None,
            failing: None,
            archive_failing: None,
            retry_ms: 0,
            archive_retry_ms: 0,
        }
    }

    /// Hand its board over as it is now, after `after` and its last change.
    fn save(
        &mut self,
        files: &Files,
        project: ProjectId,
        mut after: Vec<Receipt>,
        owed: bool,
    ) -> io::Result<()> {
        after.extend(self.saving.back().map(|last| last.receipt.clone()));
        let receipt = files.save(part_path(&files.dir, project), &self.state, after, owed)?;
        self.saving.push_back(Saving {
            state: self.state.clone(),
            effects: std::mem::take(&mut self.held),
            facts: self.facts.len(),
            receipt,
        });
        self.unsaved = false;
        Ok(())
    }

    /// Take what the disk said since: what is on disk hands out what it set
    /// off. Whether what it shows changed.
    fn settle(&mut self, now_ms: i64, effects: &mut Vec<Effect>) -> bool {
        let mut moved = false;
        while let Some(saved) = self.saving.front().and_then(|first| first.receipt.poll()) {
            match saved {
                Ok(()) => {
                    let on_disk = self.saving.pop_front().expect("the front");
                    self.saved = on_disk.state;
                    effects.extend(on_disk.effects);
                    self.facts.drain(..on_disk.facts);
                    for later in &mut self.saving {
                        later.facts -= on_disk.facts;
                    }
                    moved |= self.failing.take().is_some();
                }
                Err(why) => {
                    self.withdraw(&why, now_ms);
                    moved = true;
                }
            }
        }
        let archived = self.archive.unsaved().is_some();
        if let Some(why) = self.archive.settle() {
            self.archive_refused(&why, now_ms);
            moved = true;
        } else if archived && self.archive.unsaved().is_none() {
            moved |= self.archive_failing.take().is_some();
        }
        self.deleting.retain_mut(|(receipt, set_off)| match receipt.poll() {
            None => true,
            Some(Ok(())) => {
                effects.append(set_off);
                false
            }
            Some(Err(_)) => false,
        });
        moved
    }

    /// The disk refused a change: the board goes back to what the disk
    /// holds, and takes again what the Server did.
    fn withdraw(&mut self, why: &str, now_ms: i64) {
        if self.failing.is_none() {
            ferrite_core::log!("factory: a Project's Factory could not be saved: {why}");
        }
        self.failing = Some(unsaved(why));
        self.retry_ms = now_ms + RETRY_MS;
        self.saving.clear();
        self.held.clear();
        self.state = self.saved.clone();
        self.unsaved = !self.facts.is_empty();
        for (fact, at_ms) in &self.facts {
            // One about what was withdrawn has nothing to change.
            let _ = self.state.command(fact.clone(), *at_ms, &mut self.held);
        }
    }

    fn archive_refused(&mut self, why: &str, now_ms: i64) {
        self.archive_failing = Some(unsaved(why));
        self.archive_retry_ms = now_ms + RETRY_MS;
    }

    /// Whether the step may decide for it: what it decided last is on disk,
    /// and a disk that refused it has had its rest.
    fn may_step(&self, now_ms: i64) -> bool {
        self.unreadable.is_none()
            && self.saving.is_empty()
            && (now_ms >= self.retry_ms || self.failing.is_none())
    }

    /// The Tasks just archived go to the Archive's file, and leave the board
    /// once it holds them: whether they left.
    fn sweep(&mut self, files: Option<&Files>, project: ProjectId, now_ms: i64) -> bool {
        if !self.state.tasks.iter().any(Task::archived)
            || self.archive.unsaved().is_some()
            || (self.archive_failing.is_some() && now_ms < self.archive_retry_ms)
        {
            return false;
        }
        let archive = &self.archive;
        let moving: Vec<Task> = self
            .state
            .tasks
            .iter()
            .filter(|task| task.archived() && !archive.iter().any(|kept| kept.id == task.id))
            .cloned()
            .collect();
        if !moving.is_empty() {
            let next: Vec<Task> = archive.iter().cloned().chain(moving).collect();
            if let Some(files) = files {
                let handed = files
                    .save_archive(project, &next, Vec::new(), false)
                    .and_then(|receipt| self.archive.change(next, |_| Ok(receipt)));
                if let Err(error) = handed {
                    self.archive_refused(&error.to_string(), now_ms);
                }
                return false;
            }
            self.archive = Document::new(next);
        }
        self.state.tasks.retain(|task| !task.archived());
        true
    }

    fn trouble(&self) -> Option<&String> {
        self.unreadable
            .as_ref()
            .or(self.failing.as_ref())
            .or(self.archive_failing.as_ref())
    }
}

impl Factory {
    pub fn in_memory() -> Self {
        Self {
            parts: BTreeMap::new(),
            files: None,
            ids: Ids {
                task: 1,
                workflow: 1,
                proposal: 1,
            },
            ids_kept: Document::new(Ids {
                task: 0,
                workflow: 0,
                proposal: 0,
            }),
            revision: 0,
            archive_revision: 0,
            pending: Vec::new(),
            limit: DEFAULT_LIMIT,
            polls: BTreeMap::new(),
            restarted: BTreeSet::new(),
            unstarted: BTreeSet::new(),
            trouble: None,
        }
    }

    /// The Factory kept beside the Store in `store` (a fresh one when
    /// there is none). A Project's part that cannot be read, or that a
    /// newer Ferrite wrote, says why on the board and does nothing: it is
    /// never started afresh over, nor written. Every other Project's part
    /// runs. A Factory still in one older file is moved into parts first.
    pub fn open(store: &Path, documents: Documents) -> Self {
        let mut factory = Self::in_memory();
        let dir = store.join(DIR_NAME);
        let files = Files { dir: dir.clone(), documents };
        factory.files = Some(files.clone());
        let legacy = store.join(FILE_NAME);
        match files.read::<State>(&legacy).and_then(|state| {
            if let Some(state) = &state {
                newer(&legacy, state.version)?;
            }
            Ok(state)
        }) {
            Ok(None) => {}
            Ok(Some(state)) => {
                if let Err(error) = migrate(&files, state, &legacy) {
                    factory.trouble = Some(unreadable(&legacy, error));
                    return factory;
                }
            }
            Err(error) => {
                factory.trouble = Some(unreadable(&legacy, error));
                return factory;
            }
        }
        let ids = ids_path(&dir);
        match files.read::<Ids>(&ids) {
            Ok(None) => {}
            Ok(Some(written)) => {
                factory.ids = factory.ids.max(written);
                factory.ids_kept = Document::new(written);
            }
            Err(error) => {
                factory.trouble = Some(unreadable(&ids, error));
                return factory;
            }
        }
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return factory,
            Err(error) => {
                factory.trouble = Some(unreadable(&dir, error));
                return factory;
            }
        };
        let mut projects = BTreeSet::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let stem = name
                .strip_suffix(".archive.json")
                .or_else(|| name.strip_suffix(".json"));
            if let Some(id) = stem.and_then(|stem| stem.parse::<u64>().ok()) {
                if let Ok(project) = serde_json::from_value::<ProjectId>(id.into()) {
                    projects.insert(project);
                }
            }
        }
        for project in projects {
            let part = factory.read_part(&files, project);
            factory.parts.insert(project, part);
        }
        factory.loaded();
        factory
    }

    fn read_part(&self, files: &Files, project: ProjectId) -> Part {
        let dir = &files.dir;
        let mut part = Part::new(fresh_state(self.ids));
        let path = part_path(dir, project);
        match files.read::<State>(&path).and_then(|state| {
            state
                .map(|state| newer(&path, state.version).map(|_| state))
                .transpose()
        }) {
            Ok(Some(state)) => part = Part::new(state),
            Ok(None) => {}
            Err(error) => {
                part.unreadable = Some(unreadable(&path, error));
                return part;
            }
        }
        let path = archive_path(dir, project);
        match files.read::<Archived>(&path).and_then(|archived| {
            archived
                .map(|archived| newer(&path, archived.version).map(|_| archived))
                .transpose()
        }) {
            Ok(archived) => {
                part.archive = Document::new(archived.map(|archived| archived.tasks).unwrap_or_default());
            }
            Err(error) => {
                part = Part::new(State::default());
                part.unreadable = Some(unreadable(&path, error));
            }
        }
        part
    }

    /// After loading: ids continue past every part's, and what the
    /// restart caught is remembered for the first step. An archived Task
    /// still on the board goes to the Archive at the first write.
    fn loaded(&mut self) {
        for part in self.parts.values_mut() {
            // A Task written to both is the Archive's.
            let archived: BTreeSet<TaskId> = part.archive.iter().map(|t| t.id.clone()).collect();
            part.state.tasks.retain(|task| !archived.contains(&task.id));
            self.ids.task = self.ids.task.max(part.state.next);
            self.ids.workflow = self.ids.workflow.max(part.state.next_workflow);
            self.ids.proposal = self.ids.proposal.max(part.state.next_proposal);
            part.saved = part.state.clone();
            for task in &part.state.tasks {
                if matches!(task.status, Status::Working | Status::NeedsHuman) {
                    self.restarted.extend(task.worker);
                }
                if task.status == Status::Working && task.worker.is_none() {
                    self.unstarted.insert(task.id.clone());
                }
            }
        }
        for task in self.parts.values().flat_map(|part| part.archive.iter()) {
            self.ids.task = self.ids.task.max(number(&task.id) + 1);
        }
    }

    /// The Project whose part holds what `command` is about: the Archive,
    /// for a Task on its way there.
    fn route(&self, command: &Command) -> Result<Found, Refusal> {
        use Command::*;
        let parts = || {
            self.parts
                .iter()
                .filter(|(_, part)| part.unreadable.is_none())
        };
        let on_board = |found: &dyn Fn(&State) -> bool| {
            parts()
                .find(|(_, part)| found(&part.state))
                .map(|(project, _)| *project)
        };
        let archived = |found: &dyn Fn(&Task) -> bool| {
            parts()
                .find(|(_, part)| part.archive.iter().any(found))
                .map(|(project, _)| Found::Archive(*project))
        };
        let task = |id: &str| {
            archived(&|task: &Task| task.id == id)
                .or_else(|| {
                    on_board(&|state: &State| state.tasks.iter().any(|task| task.id == id))
                        .map(Found::Board)
                })
                .ok_or_else(super::unknown_task)
        };
        let worker = |thread: ThreadId| {
            on_board(&|state: &State| state.tasks.iter().any(|task| task.had_worker(thread)))
                .map(Found::Board)
                .or_else(|| archived(&|task: &Task| task.had_worker(thread)))
                .ok_or_else(super::not_a_worker)
        };
        let workflow = |id: &str| {
            on_board(&|state: &State| state.workflows.iter().any(|made| made.id == id))
                .map(Found::Board)
                .ok_or_else(|| {
                    Refusal::new(RefusalCode::UnknownWorkflow, "no Workflow has that id")
                })
        };
        match command {
            Start { project, .. }
            | CreateWorkflow { project, .. }
            | Clear { project }
            | CoordinatorSay { project, .. }
            | CoordinatorStarted { project, .. }
            | CoordinatorFailed { project, .. }
            | CoordinatorAgent { project, .. } => Ok(Found::Board(*project)),
            RenameWorkflow { workflow: id, .. }
            | AddStep { workflow: id, .. }
            | EditStep { workflow: id, .. }
            | MoveStep { workflow: id, .. }
            | DeleteStep { workflow: id, .. }
            | SaveWorkflow { workflow: id, .. }
            | EditApproval { workflow: id, .. }
            | EditStart { workflow: id, .. }
            | Automation { workflow: id, .. }
            | Backlog { workflow: id, .. }
            | GitHubRead { workflow: id, .. }
            | Submit { workflow: id, .. } => workflow(id),
            WorkerStarted { task: id, .. }
            | WorkerFailed { task: id, .. }
            | Stop { task: id }
            | Resume { task: id }
            | Delete { task: id }
            | AnswerQuestion { task: id, .. }
            | Approve { task: id }
            | Rework { task: id, .. }
            | Redirect { task: id, .. }
            | WorktreeTidied { task: id, .. }
            | GitHubHead { task: id, .. } => task(id),
            Report { worker: thread, .. }
            | OperatorSaid { worker: thread, .. }
            | Ask { worker: thread, .. }
            | ReportRevision { worker: thread, .. }
            | ReportEvidence { worker: thread, .. } => worker(*thread),
            Propose { coordinator, .. } => on_board(&|state: &State| {
                state
                    .coordinators
                    .iter()
                    .any(|each| each.thread == Some(*coordinator))
            })
            .map(Found::Board)
            .ok_or_else(|| {
                Refusal::new(
                    RefusalCode::NotACoordinator,
                    "this Thread is no Project's Coordinator",
                )
            }),
            AcceptProposal { proposal, .. } | DismissProposal { proposal } => {
                on_board(&|state: &State| state.proposals.iter().any(|each| each.id == *proposal))
                    .map(Found::Board)
                    .ok_or_else(super::coordinator::unknown_proposal)
            }
        }
    }

    /// One change, whoever asks. Its effects come out of a later step, once
    /// it is on disk, and whoever asked is owed that (`Documents::owing`).
    pub fn command(&mut self, command: Command, now_ms: i64) -> Result<Answer, Refusal> {
        self.command_after(command, now_ms, Vec::new())
    }

    /// `command`, on disk only after `after`: a Worker's Task after its
    /// Thread.
    pub fn command_after(
        &mut self,
        command: Command,
        now_ms: i64,
        after: Vec<Receipt>,
    ) -> Result<Answer, Refusal> {
        if let Some(trouble) = &self.trouble {
            return Err(failed(trouble.clone()));
        }
        self.settle(now_ms);
        self.heard(&command);
        let project = match self.route(&command)? {
            Found::Archive(project) => return self.archived(project, command),
            Found::Board(project) => project,
        };
        let ids = self.ids;
        let part = self
            .parts
            .entry(project)
            .or_insert_with(|| Part::new(fresh_state(ids)));
        if let Some(trouble) = &part.unreadable {
            return Err(failed(trouble.clone()));
        }
        // A repeat is answered with what it repeats, and once that is saved.
        let owe_last = |part: &Part, files: Option<&Files>| {
            if let (Some(files), Some(last)) = (files, part.saving.back()) {
                files.documents.owe(last.receipt.clone());
            }
        };
        if let Some(task) = archived_submission(&command, &part.archive) {
            return Ok(Answer::Duplicate(task));
        }
        let fact = command.reports_effect().then(|| (command.clone(), now_ms));
        ids.lend(&mut part.state);
        let mut next = part.state.clone();
        let mut effects = Vec::new();
        let answer = next.command(command, now_ms, &mut effects)?;
        if next == part.state {
            owe_last(part, self.files.as_ref().filter(|_| fact.is_none()));
            self.pending.extend(effects);
            return Ok(answer);
        }
        let made = Ids::of(&next);
        let before = std::mem::replace(&mut part.state, next);
        let held = part.held.len();
        part.held.extend(effects);
        if let Some(files) = &self.files {
            let owed = fact.is_none();
            part.facts.extend(fact);
            let handed = save_ids(files, &mut self.ids_kept, made).and_then(|ids| {
                part.save(files, project, ids.into_iter().chain(after).collect(), owed)
            });
            match handed {
                Ok(()) => {}
                Err(error) if owed => {
                    part.state = before;
                    part.held.truncate(held);
                    return Err(failed(format!("the Factory could not be saved: {error}")));
                }
                // It happened: the next step saves it.
                Err(error) => {
                    part.unsaved = true;
                    part.failing = Some(unsaved(error));
                }
            }
        } else {
            self.pending.append(&mut part.held);
            if part.sweep(None, project, now_ms) {
                self.archive_revision += 1;
            }
        }
        self.revision += 1;
        self.ids = made;
        Ok(answer)
    }

    /// Take what the disk said since: what a saved change set off comes out
    /// of the next step, and a change it refused is withdrawn.
    pub fn settle(&mut self, now_ms: i64) {
        self.ids_kept.settle();
        for part in self.parts.values_mut() {
            let archived = part.archive.len();
            if part.settle(now_ms, &mut self.pending) {
                self.revision += 1;
            }
            if part.archive.len() != archived {
                self.archive_revision += 1;
            }
        }
    }

    /// A command about an archived Task: it can be deleted; a Worker of
    /// one reports into the past; nothing else changes it.
    fn archived(&mut self, project: ProjectId, command: Command) -> Result<Answer, Refusal> {
        let part = self.parts.get_mut(&project).expect("routed to it");
        match command {
            Command::Delete { task } => {
                let mut archive = part.archive.to_vec();
                let at = archive
                    .iter()
                    .position(|each| each.id == task)
                    .ok_or_else(super::unknown_task)?;
                let mut effects = Vec::new();
                super::deleted(archive.remove(at), &mut effects);
                let on_board = part.state.tasks.len();
                part.state.tasks.retain(|each| each.id != task);
                let left = part.state.tasks.len() != on_board;
                match &self.files {
                    Some(files) => {
                        let unsaved = |error| failed(format!("the Factory could not be saved: {error}"));
                        // Off the board first, or it would be archived again.
                        if left {
                            part.save(files, project, Vec::new(), true).map_err(unsaved)?;
                        }
                        let after = part
                            .archive
                            .unsaved()
                            .into_iter()
                            .chain(part.saving.back().map(|last| &last.receipt))
                            .cloned()
                            .collect();
                        let receipt = files.save_archive(project, &archive, after, true).map_err(unsaved)?;
                        part.deleting.push((receipt.clone(), effects));
                        part.archive.change(archive, |_| Ok(receipt)).map_err(unsaved)?;
                    }
                    None => {
                        part.archive = Document::new(archive);
                        self.pending.append(&mut effects);
                    }
                }
                self.revision += 1;
                self.archive_revision += 1;
                Ok(Answer::Changed(true))
            }
            Command::Report { .. }
            | Command::OperatorSaid { .. }
            | Command::Ask { .. }
            | Command::ReportRevision { .. }
            | Command::ReportEvidence { .. }
            | Command::WorkerStarted { .. }
            | Command::WorkerFailed { .. }
            | Command::WorktreeTidied { .. }
            | Command::GitHubHead { .. }
            | Command::Stop { .. }
            | Command::Resume { .. }
            | Command::Approve { .. }
            | Command::AnswerQuestion { .. } => Ok(Answer::Changed(false)),
            _ => Err(Refusal::new(
                RefusalCode::NotNow,
                "an archived task is kept as it was: it can only be deleted",
            )),
        }
    }

    /// What it decided and has not handed out: what a restart hands to the
    /// Factory that follows (`take_up`), once it has heard the disk
    /// (`settle`).
    pub fn pending(&self) -> &[Effect] {
        &self.pending
    }

    /// Wait until the disk has taken or refused all that was handed to it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn settle_all(&mut self, now_ms: i64) {
        for part in self.parts.values() {
            let archive = part.archive.unsaved().into_iter();
            for receipt in part.saving.iter().map(|saving| &saving.receipt).chain(archive) {
                let _ = receipt.wait();
            }
        }
        self.settle(now_ms);
    }

    /// Take up what the Factory of the Server this one replaces decided and
    /// never handed out, ahead of its own: the next step hands it out. A
    /// Task whose Worker it starts is not one the restart caught before its
    /// start (`recovery::unstarted`): the start was put off, not lost.
    pub fn take_up(&mut self, effects: Vec<Effect>) {
        for effect in &effects {
            if let Effect::StartWorker { task, .. } = effect {
                self.unstarted.remove(task);
            }
        }
        self.pending.splice(0..0, effects);
    }

    /// One pass: what to do now, given the time and what each Worker's
    /// Thread is doing. A Worker the Server says nothing of is left as it
    /// is.
    pub fn step(&mut self, now_ms: i64, workers: &BTreeMap<ThreadId, Seen>) -> Vec<Effect> {
        if self.trouble.is_some() {
            return Vec::new();
        }
        self.settle(now_ms);
        // What was decided is done before more is: `workers` do not show it.
        if self.files.is_some() && !self.pending.is_empty() {
            return std::mem::take(&mut self.pending);
        }
        // What the restart caught is dealt with once the disk says so.
        self.unstarted.retain(|id| {
            self.parts
                .values()
                .flat_map(|part| &part.saved.tasks)
                .any(|task| task.id == *id && task.status == Status::Working && task.worker.is_none())
        });
        let mut stepped: BTreeMap<ProjectId, bool> = self
            .parts
            .iter()
            .filter(|(_, part)| part.may_step(now_ms))
            .map(|(project, part)| (*project, part.unsaved))
            .collect();
        for (project, changed) in &mut stepped {
            let part = self.parts.get_mut(project).expect("listed above");
            // A schedule's or GitHub's Task takes the next id across
            // every Project, as a command's does.
            self.ids.lend(&mut part.state);
            *changed |= part
                .state
                .pass_starts(now_ms, &self.unstarted, &mut part.held);
            self.ids = Ids::of(&part.state);
        }
        let admit = self.admissions();
        let none = BTreeSet::new();
        for (project, changed) in stepped {
            let part = self.parts.get_mut(&project).expect("listed above");
            let passed = part.state.pass(
                now_ms,
                workers,
                admit.get(&project).unwrap_or(&none),
                &self.restarted,
                &mut part.held,
            );
            let left = part.sweep(self.files.as_ref(), project, now_ms);
            if left {
                self.archive_revision += 1;
            }
            if !(changed || passed || left) {
                self.pending.append(&mut part.held);
                // Seen once, a Worker lost later was not lost to the restart.
                let seen = |thread: &ThreadId| {
                    workers.contains_key(thread)
                        && part.state.tasks.iter().any(|task| task.worker == Some(*thread))
                };
                self.restarted.retain(|thread| !seen(thread));
                continue;
            }
            self.revision += 1;
            let Some(files) = &self.files else {
                self.pending.append(&mut part.held);
                continue;
            };
            let handed = save_ids(files, &mut self.ids_kept, self.ids)
                .and_then(|ids| part.save(files, project, ids, false));
            if let Err(error) = handed {
                part.withdraw(&error.to_string(), now_ms);
            }
        }
        self.poll(now_ms);
        std::mem::take(&mut self.pending)
    }

    /// `step`, once the disk has taken or refused what came before it, with
    /// what it sets off once the disk has it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn saved_step(&mut self, now_ms: i64, workers: &BTreeMap<ThreadId, Seen>) -> Vec<Effect> {
        self.settle_all(now_ms);
        let mut effects = std::mem::take(&mut self.pending);
        effects.extend(self.step(now_ms, workers));
        self.settle_all(now_ms);
        effects.append(&mut self.pending);
        effects
    }

    /// Which Queued Tasks may start working now, oldest first, while
    /// fewer than the limit hold a place across every Project: a Task
    /// waiting on a Provider permission keeps its own, since answering
    /// it lets its Worker go on at once.
    fn admissions(&self) -> BTreeMap<ProjectId, BTreeSet<TaskId>> {
        let readable = || {
            self.parts
                .iter()
                .filter(|(_, part)| part.unreadable.is_none())
        };
        let working = readable()
            .flat_map(|(_, part)| &part.state.tasks)
            .filter(|task| task.running())
            .count();
        let room = self.limit.saturating_sub(working);
        let mut queued: Vec<(u64, ProjectId, &TaskId)> = readable()
            .flat_map(|(project, part)| part.state.tasks.iter().map(move |task| (project, task)))
            .filter(|(_, task)| task.status == Status::Queued)
            .map(|(project, task)| (number(&task.id), *project, &task.id))
            .collect();
        queued.sort();
        let mut admit: BTreeMap<ProjectId, BTreeSet<TaskId>> = BTreeMap::new();
        for (_, project, task) in queued.into_iter().take(room) {
            admit.entry(project).or_default().insert(task.clone());
        }
        admit
    }

    fn boards(&self) -> impl Iterator<Item = &State> {
        self.parts
            .values()
            .filter(|part| part.unreadable.is_none())
            .map(|part| &part.state)
    }

    /// What the windows draw, the Archive with it.
    pub fn board(&self) -> Board {
        let mut board = self.changes();
        let mut archive: Vec<Task> = self
            .parts
            .values()
            .flat_map(|part| {
                let on_board = |id: &TaskId| part.state.tasks.iter().any(|task| task.id == *id);
                part.archive.iter().filter(move |task| !on_board(&task.id)).cloned()
            })
            .collect();
        archive.sort_by_key(|task| task.keeping.archived_ms);
        board.archive = Some(archive);
        board
    }

    /// The board without the Archive: what a window is told when only the
    /// board changed.
    pub fn changes(&self) -> Board {
        let mut tasks: Vec<Task> = self
            .boards()
            .flat_map(|state| state.tasks.iter().cloned())
            .collect();
        tasks.sort_by_key(|task| number(&task.id));
        let mut workflows: Vec<Workflow> = self
            .boards()
            .flat_map(|state| state.workflows.iter().cloned())
            .collect();
        workflows.sort_by_key(|workflow| number(&workflow.id));
        let mut proposals: Vec<ferrite_core::factory_board::Proposal> = self
            .boards()
            .flat_map(|state| state.proposals.iter().cloned())
            .collect();
        proposals.sort_by_key(|proposal| number(&proposal.id));
        Board {
            tasks,
            workflows,
            trouble: self.trouble.clone(),
            troubles: self
                .parts
                .iter()
                .filter_map(|(project, part)| Some((*project, part.trouble()?.clone())))
                .collect(),
            coordinators: self.coordinators().cloned().collect(),
            proposals,
            archive: None,
        }
    }

    pub fn workflow(&self, id: &str) -> Option<&Workflow> {
        self.boards()
            .flat_map(|state| &state.workflows)
            .find(|workflow| workflow.id == id)
    }

    pub fn proposal(&self, id: &str) -> Option<&ferrite_core::factory_board::Proposal> {
        self.boards()
            .flat_map(|state| &state.proposals)
            .find(|proposal| proposal.id == id)
    }

    pub(super) fn workflows(&self) -> impl Iterator<Item = &Workflow> {
        self.boards().flat_map(|state| &state.workflows)
    }

    pub fn coordinators(&self) -> impl Iterator<Item = &Coordinator> {
        self.boards().flat_map(|state| &state.coordinators)
    }

    /// `thread` is a Project's Coordinator.
    pub fn coordinates(&self, thread: ThreadId) -> bool {
        self.coordinators()
            .any(|coordinator| coordinator.thread == Some(thread))
    }

    /// The current Worker of each Task on the board: the Threads whose
    /// doing the step is told.
    pub fn watched(&self) -> impl Iterator<Item = ThreadId> + '_ {
        self.boards()
            .flat_map(|state| &state.tasks)
            .filter_map(|task| task.worker)
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Moves only when an Archive changed.
    pub fn archive_revision(&self) -> u64 {
        self.archive_revision
    }

    /// How many Tasks may be Working at once.
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Set from Settings, within [`ferrite_core::factory_board::LIMIT_RANGE`].
    pub fn set_limit(&mut self, limit: usize) {
        self.limit = ferrite_core::factory_board::clamp_limit(limit);
    }

    /// A Task on the board or in the Archive.
    pub fn task(&self, id: &str) -> Option<&Task> {
        self.parts
            .values()
            .flat_map(|part| part.state.tasks.iter().chain(part.archive.iter()))
            .find(|task| task.id == id)
    }

    /// The Task `thread` is (or was) a Worker of.
    pub fn task_of(&self, thread: ThreadId) -> Option<&Task> {
        self.parts
            .values()
            .flat_map(|part| part.state.tasks.iter().chain(part.archive.iter()))
            .find(|task| task.had_worker(thread))
    }
}
