//! The API's Projects (Herdr's Spaces), worktrees, saved machines
//! and the nav's focus: what an agent driving others asks beyond Threads
//! (ADR 0030). A Project is the registry's: keyed by its directories, it
//! is named on the wire by its number as a string (`api::project_id`) and
//! labelled by its title.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::super::Server;
use ferrite_engine::api::schema::{ProjectOpenParams, WorktreeCreateParams};
use ferrite_engine::api::{self, ApiError, Code};
use ferrite_engine::store::{Owing, Receipt};
use ferrite_core::project::ProjectId;
use ferrite_core::protocol::{Done, Op, ProjectAction};
use ferrite_engine::workspace;
use ferrite_core::ThreadId;

fn failed(error: impl ToString) -> ApiError {
    ApiError::new(Code::Failed, error.to_string())
}

impl Server {
    /// The Project `project.list` names `id`.
    pub(crate) fn project(&self, id: &str) -> Result<ProjectId, ApiError> {
        self.engine
            .registry()
            .projects()
            .iter()
            .map(|project| project.id)
            .find(|project| api::project_id(*project) == id)
            .ok_or_else(|| ApiError::new(Code::ProjectNotFound, "no Project has that id"))
    }

    /// `{"project": …}`: what every operation on one Project answers.
    pub(super) fn project_result(&self, project: ProjectId) -> Result<Value, ApiError> {
        api::project_info(&self.engine, project)
            .map(|info| json!({ "project": info }))
            .ok_or_else(|| ApiError::new(Code::ProjectNotFound, "no Project has that id"))
    }

    /// The directory of `project` holding the canonical `cwd`, or `cwd`
    /// itself when it is a linked worktree of one of them. Anywhere else is
    /// not the Project's.
    pub(super) fn directory_in(&self, project: ProjectId, cwd: &Path) -> Result<PathBuf, ApiError> {
        let entry = self
            .engine
            .registry()
            .project(project)
            .ok_or_else(|| ApiError::new(Code::ProjectNotFound, "no Project has that id"))?;
        if let Some(directory) = entry
            .directories()
            .filter(|directory| cwd.starts_with(directory))
            .max_by_key(|directory| directory.components().count())
        {
            return Ok(directory.to_path_buf());
        }
        let worktree_of_project = self.engine.registry().looked().checkout_of(cwd).is_some_and(|checkout| {
            checkout.linked
                && entry
                    .directories()
                    .any(|directory| directory == checkout.repo)
        });
        if worktree_of_project {
            return Ok(cwd.to_path_buf());
        }
        Err(ApiError::new(
            Code::InvalidRequest,
            format!("{} is not in that Project's directories", cwd.display()),
        ))
    }

    /// The Project holding `cwd` — or, for a linked worktree, holding its
    /// repository — else `cwd` registered as one, with `label`.
    pub(super) fn open_project(&mut self, params: ProjectOpenParams) -> Result<Value, ApiError> {
        let cwd = self.engine.registry().looked().resolve(&params.cwd).map_err(failed)?;
        let project = match self.holding(&cwd) {
            Some(project) => project,
            None => {
                let Some(Done::Project { project }) = self.execute(Op::Project {
                    action: ProjectAction::Register { roots: vec![cwd] },
                })?
                else {
                    return Err(failed("no Project was registered"));
                };
                if let Some(title) = params.label {
                    self.execute(Op::Project {
                        action: ProjectAction::Rename { project, title },
                    })?;
                }
                project
            }
        };
        if params.focus {
            self.focus_project(project);
        }
        self.project_result(project)
    }

    /// The Project whose directories hold the canonical `cwd`: for a linked
    /// worktree in none of them, the one holding its repository.
    pub(crate) fn holding(&self, cwd: &Path) -> Option<ProjectId> {
        let registry = self.engine.registry();
        registry.containing(cwd).or_else(|| {
            let checkout = registry.looked().checkout_of(cwd).filter(|checkout| checkout.linked)?;
            registry.containing(&checkout.repo)
        })
    }

    /// Land every window on `project`'s first open Thread (Herdr's
    /// `workspace focus`), and name it. A Project with no open Thread has
    /// nothing for a window to show: nothing moves.
    pub(super) fn focus_project(&mut self, project: ProjectId) -> Option<ThreadId> {
        let thread = *self.threads_of(project).first()?;
        self.engine.ask_focus(thread, None);
        Some(thread)
    }

    /// Park every open Thread of `project`, as closing their Panes does.
    pub(super) fn close_project(&mut self, project: ProjectId) -> Result<Value, ApiError> {
        let threads = self.threads_of(project);
        for &thread in &threads {
            self.park(thread)?;
        }
        let mut answer = self.project_result(project)?;
        answer["parked"] = json!(threads);
        Ok(answer)
    }

    /// The open Threads of `project`, in the order they opened.
    fn threads_of(&self, project: ProjectId) -> Vec<ThreadId> {
        self.engine
            .open_threads()
            .iter()
            .copied()
            .filter(|thread| self.engine.project_id(*thread) == Some(project))
            .collect()
    }

    /// A new worktree of `cwd`'s repository on `branch`, from `base`, for
    /// a Thread to start in (`thread.start --cwd` its path), as Herdr's
    /// `worktree create` makes one for its pane.
    pub(super) fn create_worktree(
        &mut self,
        params: WorktreeCreateParams,
        then: impl FnOnce(&mut Server, Owing<Result<Value, ApiError>>) + 'static,
    ) {
        let WorktreeCreateParams { cwd, branch, base } = params;
        self.knowing(vec![cwd.clone()], move |server| {
            let repo = server
                .engine
                .registry()
                .looked()
                .checkout_of(&cwd)
                .map(|checkout| checkout.repo)
                .ok_or_else(|| ApiError::new(Code::InvalidRequest, "cwd is not in a git checkout"));
            let placed = repo.and_then(|repo| {
                let (project, path) = server.engine.place_worktree(&repo, &branch).map_err(failed)?;
                Ok((repo, project, path))
            });
            let (repo, project, path) = match placed {
                Ok(placed) => placed,
                Err(error) => return then(server, Owing::refused(error)),
            };
            let (tree, named) = (path.clone(), branch.clone());
            let add = move || workspace::add_worktree(&repo, &tree, &named, base.as_deref()).map_err(failed);
            server.apart(add, move |server, added| {
                let made = server.owing(|server| {
                    added?;
                    server.engine.worktree_made(project, &branch, &path).map_err(failed)?;
                    Ok(json!({
                        "worktree": { "path": path, "branch": branch },
                        "project": api::project_id(project),
                    }))
                });
                then(server, made);
            });
        });
    }

    /// Remove the worktree at `path`, as Herdr's `worktree remove` does:
    /// never forced, so a tree with modified or untracked files is refused
    /// and left whole; otherwise every open Thread in it is parked, the
    /// worktree removed, and its Threads bound to the repository's main
    /// checkout. The branch stays: it keeps the work reachable.
    pub(crate) fn remove_worktree(
        &mut self,
        path: PathBuf,
        then: impl FnOnce(&mut Server, Owing<Result<Value, ApiError>>) + 'static,
    ) {
        let over = self.engine.removing_worktree();
        let (tree, bound) = (path.clone(), self.engine.threads_in_worktree(&path));
        let look = move || {
            let checkout = workspace::checkout_of(&tree)
                .filter(|checkout| checkout.linked)
                .ok_or_else(|| {
                    ApiError::new(
                        Code::WorktreeNotFound,
                        format!("no linked worktree is at {}", tree.display()),
                    )
                })?;
            if !workspace::is_clean(&tree).map_err(failed)? {
                return Err(ApiError::new(
                    Code::DirtyWorktreeRequiresForce,
                    format!(
                        "{} has modified or untracked files; nothing was removed",
                        tree.display()
                    ),
                ));
            }
            Ok((checkout.repo, bound().map_err(failed)?))
        };
        self.apart(look, move |server, looked| {
            // One opened since would be left open in a tree that is gone.
            let opening: Vec<Receipt> = looked
                .iter()
                .flat_map(|(_, bound)| bound)
                .filter_map(|(thread, ..)| server.engine.waits_for(*thread))
                .collect();
            if !opening.is_empty() {
                return server.once_saved(opening, move |server, _| server.remove_worktree(path, then));
            }
            let parked = looked.and_then(|(repo, bound)| {
                for (thread, ..) in &bound {
                    if server.engine.thread(*thread).is_some() {
                        server.park(*thread)?;
                    }
                }
                Ok((repo, bound))
            });
            let (repo, bound) = match parked {
                Ok(parked) => parked,
                Err(error) => return then(server, Owing::refused(error)),
            };
            let threads: Vec<ThreadId> = bound.iter().map(|(thread, ..)| *thread).collect();
            let gone = server.engine.shut(threads.iter().copied());
            let tree = path.clone();
            let remove = move || workspace::remove_worktree(&repo, &tree).map_err(failed);
            server.apart(remove, move |server, removed| {
                let retired = server.owing(|server| {
                    removed?;
                    for (thread, repo, path) in bound {
                        server.engine.retire_worktree(thread, repo, &path).map_err(failed)?;
                    }
                    server.engine.forget_worktree(&path).map_err(failed)?;
                    Ok(json!({ "removed": path, "parked": threads }))
                });
                gone.settle(Ok(()));
                over.settle(Ok(()));
                then(server, retired);
            });
        });
    }

    /// Delete `thread`. One from before Projects takes the worktree it was
    /// made with (`Engine::own_worktree`), by the rules of `remove_worktree`,
    /// unless another Thread works there, a fork of it: refused that, it
    /// stays too.
    pub(crate) fn delete_thread(
        &mut self,
        thread: ThreadId,
        then: impl FnOnce(&mut Server, Result<Option<Done>, ApiError>) + 'static,
    ) {
        let delete = move |server: &mut Server, then| {
            let deleted = server.owing(|server| server.execute(Op::Delete { thread }));
            server.answer(deleted, then);
        };
        let Some(tree) = self.engine.own_worktree(thread) else {
            return delete(self, then);
        };
        let bound = self.engine.threads_in_worktree(&tree);
        self.apart(move || bound().map_err(failed), move |server, bound| match bound {
            Err(error) => then(server, Err(error)),
            Ok(bound) if bound.iter().any(|(other, ..)| *other != thread) => delete(server, then),
            Ok(_) => server.remove_worktree(tree, move |server, removed| {
                server.answer(removed, move |server, removed| match removed {
                    Err(error) if error.code != Code::WorktreeNotFound => then(server, Err(error)),
                    _ => delete(server, then),
                });
            }),
        });
    }

    /// The saved machines a command can ask instead (`--machine`), each by
    /// its name, with when a paired link's session ends there; one turned
    /// off is left out, since it is never asked. `server_id` is this
    /// machine's own.
    pub(crate) fn machines(&self) -> Result<Value, ApiError> {
        let settings = self.settings().map_err(failed)?;
        let machines: Vec<Value> = settings
            .machines
            .iter()
            .filter(|machine| machine.enabled)
            .map(|machine| {
                let expires_at = machine
                    .expires(&self.settings_dir)
                    .and_then(ferrite_core::clock::utc_stamp);
                json!({
                    "id": machine.name,
                    "label": machine.name,
                    "target": machine.target,
                    "expires_at": expires_at,
                })
            })
            .collect();
        Ok(json!({ "server_id": self.id, "machines": machines }))
    }
}
