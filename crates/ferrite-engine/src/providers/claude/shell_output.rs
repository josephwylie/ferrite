//! A Bash call's output while it runs, in the foreground or backgrounded.
//!
//! stream-json reports a Bash call's output only when the call ends, so a
//! running test suite would show no count until it finished. Claude Code
//! runs every Bash call as a shell task (`system/task_started`, `task_type`
//! `local_bash`) and writes the task's output to a file while it runs:
//! `<tmp>/claude-<uid>/<project>/<session>/tasks/<task>.output` on Unix
//! (observed on 2.1.289) and `<tmp>/claude/<project>/…` on Windows
//! (2.1.354). `<tmp>` is `CLAUDE_CODE_TMPDIR`, else `/tmp`, on Windows the
//! user's temp directory. `<project>` is the CLI's own name for the cwd, a
//! slug or a hash of it, so it is not guessed: the Session's id names the
//! directory under it, and is unique. The CLI removes the file when the
//! call ends.
//!
//! Following that file turns it into the same `ToolOutputDelta`s Codex
//! streams natively, so the row's `└ running 357 tests` bar and `212/357`
//! count work on both providers. Where the file never appears (another
//! layout, a CLI that writes none) nothing is sent and the row reads as it
//! did: the call's result when it ends. The result itself always comes from
//! stream-json; these deltas only fill the wait.
//!
//! A freeze stops every follower where it has read to (`park`) and the
//! hand-off carries that; the thawed Session follows on from there
//! (`resume`), so no output is sent twice or skipped.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use ferrite_core::SessionEvent;

/// How often a followed file is read.
const POLL: Duration = Duration::from_millis(150);
/// How long a task's file may take to appear before following gives up.
const APPEAR_WITHIN: Duration = Duration::from_secs(20);
/// How much of one call's output is streamed; its result carries the rest.
const STREAM_LIMIT: u64 = 1 << 20;

/// The foreground shell tasks being followed, by the tool call each serves.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct ShellOutputs {
    session: Option<String>,
    /// Tool call id → its follower.
    #[serde(skip)]
    following: HashMap<String, Follower>,
    /// Task id → the tool call it runs.
    tasks: HashMap<String, String>,
    /// The follows a freeze stopped, each as far as it had read.
    parked: Vec<Follow>,
}

impl ShellOutputs {
    /// Read one stream-json line for what starts or ends a follow.
    pub(super) fn observe(&mut self, value: &Value, sender: &ferrite_core::doorbell::SyncSender<SessionEvent>) {
        match (value["type"].as_str(), value["subtype"].as_str()) {
            (Some("system"), Some("init")) => {
                self.session = value["session_id"].as_str().map(str::to_owned);
            }
            (Some("system"), Some("task_started")) => self.started(value, sender),
            (Some("system"), Some("task_notification" | "task_updated")) => {
                let terminal = matches!(
                    value["status"]
                        .as_str()
                        .or(value["patch"]["status"].as_str()),
                    Some("completed" | "failed" | "stopped" | "killed")
                );
                if terminal {
                    if let Some(tool) = value["task_id"]
                        .as_str()
                        .and_then(|task| self.tasks.remove(task))
                    {
                        self.stop(&tool);
                    }
                }
            }
            // A background launch's result only acknowledges the launch: the
            // shell runs on, and its notification ends the follow.
            (Some("user"), _) if value["tool_use_result"]["backgroundTaskId"].is_string() => {}
            (Some("user"), _) => {
                for block in value["message"]["content"].as_array().into_iter().flatten() {
                    if block["type"] == "tool_result" {
                        if let Some(tool) = block["tool_use_id"].as_str() {
                            self.stop(tool);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn started(&mut self, value: &Value, sender: &ferrite_core::doorbell::SyncSender<SessionEvent>) {
        let (Some(task), Some(tool)) = (value["task_id"].as_str(), value["tool_use_id"].as_str())
        else {
            return;
        };
        // Main's own calls only: a subagent's rows are its own. A
        // backgrounded call's row runs on past its turn (HD64), so its
        // output streams there too, until its notification settles it.
        let main = value["owned_by_subagent"] != true
            && matches!(value.get("parent_tool_use_id"), None | Some(Value::Null));
        if value["task_type"] != "local_bash" || !main {
            return;
        }
        let Some(session) = self.session.clone() else {
            return;
        };
        self.stop(tool);
        self.tasks.insert(task.to_owned(), tool.to_owned());
        let root = std::env::var_os("CLAUDE_CODE_TMPDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| if cfg!(windows) { std::env::temp_dir() } else { PathBuf::from("/tmp") });
        let locator = Locator {
            root,
            session,
            task: task.to_owned(),
        };
        self.follow(Follow::new(locator, tool.to_owned()), sender);
    }

    fn follow(&mut self, follow: Follow, sender: &ferrite_core::doorbell::SyncSender<SessionEvent>) {
        let tool = follow.tool.clone();
        if let Some(follower) = Follower::start(follow, sender.clone()) {
            self.following.insert(tool, follower);
        }
    }

    fn stop(&mut self, tool: &str) {
        if let Some(follower) = self.following.remove(tool) {
            follower.stop.store(true, Ordering::Relaxed);
        }
    }

    /// The Session ended: every follower stops.
    pub(super) fn stop_all(&mut self) {
        for (_, follower) in self.following.drain() {
            follower.stop.store(true, Ordering::Relaxed);
        }
        self.tasks.clear();
    }

    /// A freeze: every follower stops, and is waited for, so none sends
    /// after it. What each had read to stays, for `resume`.
    pub(super) fn park(&mut self) {
        for follower in self.following.values() {
            follower.stop.store(true, Ordering::Relaxed);
        }
        for (_, follower) in self.following.drain() {
            // `None`: it ended on its own as it was stopped.
            if let Ok(Some(follow)) = follower.thread.join() {
                self.parked.push(follow);
            }
        }
    }

    /// The reader reads again: the follows a freeze stopped go on.
    pub(super) fn resume(&mut self, sender: &ferrite_core::doorbell::SyncSender<SessionEvent>) {
        for follow in std::mem::take(&mut self.parked) {
            self.follow(follow, sender);
        }
    }
}

/// The most of a finished background command's output a handback keeps:
/// its row holds a bounded output anyway, and the tail is where a command
/// says how it ended.
const HANDBACK_LIMIT: u64 = 64 * 1024;

/// A background task's output file, as its notification names it: the
/// tail, at most `HANDBACK_LIMIT` bytes of it, lossily decoded. `None`
/// when the file cannot be read (another machine's path, a CLI that
/// removed it).
pub(super) fn read_output(path: &str) -> Option<String> {
    ferrite_core::disk::pump::waits();
    let mut file = File::open(path).ok()?;
    let length = file.metadata().ok()?.len();
    let skip = length.saturating_sub(HANDBACK_LIMIT);
    file.seek(SeekFrom::Start(skip)).ok()?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    // A cut tail starts at the next whole line.
    Some(match (skip > 0, text.find('\n')) {
        (true, Some(at)) => text[at + 1..].to_owned(),
        _ => text.into_owned(),
    })
}

/// Where one task's output file is: found under whichever user's and
/// project's directory holds this Session, whose id is unique.
#[derive(Serialize, Deserialize)]
struct Locator {
    root: PathBuf,
    session: String,
    task: String,
}

impl Locator {
    fn find(&self) -> Option<PathBuf> {
        ferrite_core::disk::pump::waits();
        let file = Path::new(&self.session).join("tasks").join(format!("{}.output", self.task));
        entries(&self.root)
            .filter(|user| {
                let name = user.file_name().unwrap_or_default().to_string_lossy();
                name == "claude" || name.starts_with("claude-")
            })
            .flat_map(|user| entries(&user))
            .map(|project| project.join(&file))
            .find(|path| path.is_file())
    }
}

fn entries(dir: &Path) -> impl Iterator<Item = PathBuf> {
    ferrite_core::disk::pump::waits();
    std::fs::read_dir(dir).into_iter().flatten().flatten().map(|entry| entry.path())
}

/// One task's file followed as a tool call's output, and how far it has
/// been read.
#[derive(Serialize, Deserialize)]
struct Follow {
    locator: Locator,
    tool: String,
    /// The bytes of the file already read.
    offset: u64,
    /// Read, and held back: a character the read cut.
    partial: Vec<u8>,
}

impl Follow {
    fn new(locator: Locator, tool: String) -> Self {
        Self {
            locator,
            tool,
            offset: 0,
            partial: Vec::new(),
        }
    }
}

/// A follow on its own thread, sending what the file gains as the tool
/// call's output until stopped, the file goes, or the Session closes.
/// Stopped, it hands the follow back.
struct Follower {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Option<Follow>>,
}

impl Follower {
    fn start(
        mut follow: Follow,
        sender: ferrite_core::doorbell::SyncSender<SessionEvent>,
    ) -> Option<Self> {
        ferrite_core::disk::pump::waits();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("ferrite-claude-shell-output".into())
            .spawn(move || {
                let begun = Instant::now();
                let mut file: Option<(PathBuf, File)> = None;
                while !stopped.load(Ordering::Relaxed) {
                    if file.is_none() {
                        match follow
                            .locator
                            .find()
                            .and_then(|path| Some((path.clone(), File::open(path).ok()?)))
                        {
                            Some(found) => file = Some(found),
                            None if begun.elapsed() > APPEAR_WITHIN => return None,
                            None => {
                                thread::sleep(POLL);
                                continue;
                            }
                        }
                    }
                    let (path, handle) = file.as_mut()?;
                    if !path.exists() {
                        return None;
                    }
                    let mut gained = Vec::new();
                    if handle.seek(SeekFrom::Start(follow.offset)).is_err()
                        || handle.read_to_end(&mut gained).is_err()
                    {
                        return None;
                    }
                    if !gained.is_empty() {
                        follow.offset += gained.len() as u64;
                        follow.partial.extend_from_slice(&gained);
                        let text = take_text(&mut follow.partial);
                        if !text.is_empty()
                            && sender
                                .send(SessionEvent::ToolOutputDelta {
                                    id: follow.tool.clone(),
                                    text,
                                })
                                .is_err()
                        {
                            return None;
                        }
                        if follow.offset >= STREAM_LIMIT {
                            return None;
                        }
                    }
                    thread::sleep(POLL);
                }
                Some(follow)
            })
            .ok()?;
        Some(Self { stop, thread })
    }
}

/// The valid UTF-8 at the front of `bytes`, taken; a character cut by the
/// read stays for the next.
fn take_text(bytes: &mut Vec<u8>) -> String {
    let valid = match std::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        Err(error) if error.error_len().is_none() => error.valid_up_to(),
        Err(_) => {
            let text = String::from_utf8_lossy(bytes).into_owned();
            bytes.clear();
            return text;
        }
    };
    let rest = bytes.split_off(valid);
    String::from_utf8(std::mem::replace(bytes, rest)).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The file is found as each platform's CLI lays it out, and another
    /// Session's of the same task is not taken for it.
    #[test]
    fn a_tasks_file_is_found_by_its_session() {
        let root = std::env::temp_dir().join(format!("ferrite-shell-find-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let locator = |session: &str| Locator {
            root: root.clone(),
            session: session.into(),
            task: "b1".into(),
        };
        assert_eq!(locator("unix").find(), None);
        for (project, session) in [
            ("claude-501/-work-repo", "unix"),
            ("claude/7c8a4831c1e424a8", "windows"),
            ("claude/0147bab9f6f4f809", "other"),
            ("not-claude/x", "stray"),
        ] {
            let tasks = root.join(project).join(session).join("tasks");
            std::fs::create_dir_all(&tasks).unwrap();
            std::fs::write(tasks.join("b1.output"), session).unwrap();
        }
        for session in ["unix", "windows"] {
            assert_eq!(std::fs::read_to_string(locator(session).find().unwrap()).unwrap(), session);
        }
        assert_eq!(locator("stray").find(), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// A handback reads the task's whole output file, or the tail of a
    /// long one from its next whole line; a missing file reads as nothing.
    #[test]
    fn a_handback_reads_the_tail_of_the_output_file() {
        let dir = std::env::temp_dir().join(format!("ferrite-handback-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let short = dir.join("short.output");
        std::fs::write(&short, "bg-done\n").unwrap();
        assert_eq!(read_output(short.to_str().unwrap()).as_deref(), Some("bg-done\n"));
        let long = dir.join("long.output");
        let line = "x".repeat(99) + "\n";
        std::fs::write(&long, line.repeat(1000) + "last\n").unwrap();
        let tail = read_output(long.to_str().unwrap()).unwrap();
        assert!(tail.len() as u64 <= HANDBACK_LIMIT);
        assert!(tail.starts_with('x') && tail.ends_with("last\n"));
        assert_eq!(read_output(dir.join("gone").to_str().unwrap()), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cut_character_waits_for_the_next_read() {
        let mut bytes = "ok \u{2713}".as_bytes().to_vec();
        let last = bytes.pop().unwrap();
        assert_eq!(take_text(&mut bytes), "ok ");
        bytes.push(last);
        assert_eq!(take_text(&mut bytes), "\u{2713}");
        assert!(bytes.is_empty());
    }

    /// A shell task's file streams as its call's output, a backgrounded
    /// one's too: its launch result leaves it running, and only its
    /// notification ends the follow.
    #[test]
    fn a_foreground_shell_streams_its_file_as_the_calls_output() {
        let root =
            std::env::temp_dir().join(format!("ferrite-shell-output-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let tasks = root
            .join("claude-501")
            .join("-work-repo")
            .join("session-1")
            .join("tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        std::fs::write(tasks.join("b1.output"), "running 2 tests\ntest a ... ok\n").unwrap();
        let (sender, events) = ferrite_core::doorbell::sync_channel(16);
        let follower = Follower::start(
            Follow::new(
                Locator {
                    root: root.clone(),
                    session: "session-1".into(),
                    task: "b1".into(),
                },
                "toolu_1".into(),
            ),
            sender,
        )
        .unwrap();
        let first = events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            first,
            SessionEvent::ToolOutputDelta {
                id: "toolu_1".into(),
                text: "running 2 tests\ntest a ... ok\n".into(),
            }
        );
        follower.stop.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_dir_all(&root);

        let mut outputs = ShellOutputs::default();
        let (sender, events) = ferrite_core::doorbell::sync_channel(16);
        outputs.observe(
            &serde_json::json!({"type":"system","subtype":"init","session_id":"s"}),
            &sender,
        );
        outputs.observe(
            &serde_json::json!({"type":"system","subtype":"task_started","task_id":"b2","tool_use_id":"toolu_2","task_type":"local_bash","is_backgrounded":true}),
            &sender,
        );
        assert!(outputs.following.contains_key("toolu_2"));
        outputs.observe(
            &serde_json::json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_2","content":"Command running in background with ID: b2."}]},"tool_use_result":{"stdout":"","backgroundTaskId":"b2"}}),
            &sender,
        );
        assert!(
            outputs.following.contains_key("toolu_2"),
            "the launch is not the end"
        );
        outputs.observe(
            &serde_json::json!({"type":"system","subtype":"task_notification","task_id":"b2","tool_use_id":"toolu_2","status":"completed"}),
            &sender,
        );
        assert!(!outputs.following.contains_key("toolu_2"));
        outputs.observe(
            &serde_json::json!({"type":"system","subtype":"task_started","task_id":"b3","tool_use_id":"toolu_3","task_type":"local_bash","is_backgrounded":false}),
            &sender,
        );
        assert!(outputs.following.contains_key("toolu_3"));
        outputs.observe(
            &serde_json::json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_3","content":"done"}]}}),
            &sender,
        );
        assert!(outputs.following.is_empty(), "the result ends the follow");
        drop(events);
    }

    /// A follow a freeze stops goes on, once carried and resumed, from
    /// where it had read: nothing sent twice, nothing skipped.
    #[test]
    fn a_parked_follow_resumes_where_it_had_read() {
        let root = std::env::temp_dir().join(format!("ferrite-shell-park-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let tasks = root.join("claude-501").join("-work-repo").join("s").join("tasks");
        std::fs::create_dir_all(&tasks).unwrap();
        let file = tasks.join("b1.output");
        std::fs::write(&file, "first\n").unwrap();
        let locator = Locator {
            root: root.clone(),
            session: "s".into(),
            task: "b1".into(),
        };
        let (sender, events) = ferrite_core::doorbell::sync_channel(16);
        let mut outputs = ShellOutputs::default();
        outputs.follow(Follow::new(locator, "toolu_1".into()), &sender);
        let delta = |text: &str| SessionEvent::ToolOutputDelta {
            id: "toolu_1".into(),
            text: text.into(),
        };
        let wait = Duration::from_secs(5);
        assert_eq!(events.recv_timeout(wait).unwrap(), delta("first\n"));

        outputs.park();
        let carried = serde_json::to_value(&outputs).unwrap();
        drop(outputs);
        std::fs::write(&file, "first\nsecond\n").unwrap();
        let mut outputs: ShellOutputs = serde_json::from_value(carried).unwrap();
        outputs.resume(&sender);

        assert_eq!(events.recv_timeout(wait).unwrap(), delta("second\n"));
        outputs.stop_all();
        let _ = std::fs::remove_dir_all(&root);
    }
}
