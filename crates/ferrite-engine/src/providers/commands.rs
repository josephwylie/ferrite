//! Provider-owned command discovery, without a Thread or model turn.
//! Run off the UI thread; every probe is bounded and reaps its process.
//! Claude's model menu rides the same initialize answer, so it is read
//! here too; Codex has its own `model/list` (`codex::catalog`).

use std::io::{self, BufRead, BufReader, Write};
use std::path::Path;
use std::process::{ChildStdin, ChildStdout, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use ferrite_core::{provider::Provider, ModelInfo, SessionCommand};
use serde_json::{json, Value};

pub fn list(program: &str, provider: Provider, cwd: &Path) -> io::Result<Vec<SessionCommand>> {
    let timeout = match provider {
        Provider::Grok | Provider::Gemini => Duration::from_secs(20),
        Provider::Claude | Provider::Codex => Duration::from_secs(10),
    };
    list_with_timeout(program, provider, cwd, timeout)
}

fn list_with_timeout(
    program: &str,
    provider: Provider,
    cwd: &Path,
    timeout: Duration,
) -> io::Result<Vec<SessionCommand>> {
    if matches!(provider, Provider::Grok | Provider::Gemini) {
        return probe_acp(program, provider, cwd, timeout, Duration::from_secs(2));
    }
    probe(program, provider, cwd, timeout, query)
}

/// The model menu the installed Claude CLI announces at initialize — the
/// same menu a Session's handshake carries, without a Thread. Call off
/// the UI thread.
pub fn claude_models(program: &str, cwd: &Path) -> io::Result<Vec<ModelInfo>> {
    probe(
        program,
        Provider::Claude,
        cwd,
        Duration::from_secs(10),
        |writer, reader, _, _| {
            claude_initialize(writer, reader, |capabilities| capabilities.models)
        },
    )
}

/// Start the provider's CLI, run `query` against its stdio, and reap the
/// process on every exit.
fn probe<T: Send + 'static>(
    program: &str,
    provider: Provider,
    cwd: &Path,
    timeout: Duration,
    query: fn(ChildStdin, BufReader<ChildStdout>, Provider, &Path) -> io::Result<T>,
) -> io::Result<T> {
    ferrite_core::disk::pump::waits();
    let mut command = ferrite_core::spawn::agent(ferrite_core::spawn::spawnable_program(program));
    match provider {
        Provider::Codex => {
            command.arg("app-server");
        }
        Provider::Claude => {
            command.args([
                "-p",
                "--input-format",
                "stream-json",
                "--output-format",
                "stream-json",
                "--verbose",
            ]);
        }
        Provider::Grok | Provider::Gemini => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "ACP discovery uses probe_acp",
            ));
        }
    }
    let mut child = command
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    #[cfg(windows)]
    let job = ferrite_core::job::Job::assign_or_reap(&mut child)?;
    let stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let cwd = cwd.to_path_buf();
    let (tx, rx) = mpsc::sync_channel(1);
    let worker = std::thread::Builder::new()
        .name("ferrite-command-list".into())
        .spawn(move || {
            let _ = tx.send(query(stdin, BufReader::new(stdout), provider, &cwd));
        });
    let result = worker.and_then(|_| {
        rx.recv_timeout(timeout).map_err(|error| {
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("Command discovery did not complete: {error}"),
            )
        })?
    });
    #[cfg(windows)]
    job.terminate();
    let _ = child.kill();
    let _ = child.wait();
    result
}

enum AcpStep {
    SessionReady,
    Done(io::Result<Vec<SessionCommand>>),
}

/// Start an ACP CLI (`grok agent stdio` or `agy acp`), read its commands
/// from `initialize`'s `_meta.availableCommands` or the
/// `available_commands_update` right after `session/new`, and reap the
/// process on every exit.
fn probe_acp(
    program: &str,
    provider: Provider,
    cwd: &Path,
    timeout: Duration,
    post_session_wait: Duration,
) -> io::Result<Vec<SessionCommand>> {
    ferrite_core::disk::pump::waits();
    let mut command = ferrite_core::spawn::agent(ferrite_core::spawn::spawnable_program(program));
    match provider {
        Provider::Grok => {
            command.args(["--no-auto-update", "agent", "--no-leader", "stdio"]);
        }
        Provider::Gemini => {
            command.arg("acp");
        }
        Provider::Claude | Provider::Codex => {
            unreachable!("{} is not an ACP provider", provider.cli_name());
        }
    }
    let mut child = command
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    #[cfg(windows)]
    let job = ferrite_core::job::Job::assign_or_reap(&mut child)?;
    let stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    let cwd = cwd.to_path_buf();
    let (tx, rx) = mpsc::sync_channel(2);
    let worker = std::thread::Builder::new()
        .name("ferrite-acp-command-list".into())
        .spawn(move || {
            let result = query_acp(stdin, BufReader::new(stdout), &cwd, || {
                let _ = tx.send(AcpStep::SessionReady);
            });
            let _ = tx.send(AcpStep::Done(result));
        });
    let result = worker.and_then(|_| match rx.recv_timeout(timeout) {
        Ok(AcpStep::Done(result)) => result,
        Ok(AcpStep::SessionReady) => match rx.recv_timeout(post_session_wait) {
            Ok(AcpStep::Done(result)) => result,
            Ok(AcpStep::SessionReady) | Err(mpsc::RecvTimeoutError::Timeout) => Ok(Vec::new()),
            Err(mpsc::RecvTimeoutError::Disconnected) => Ok(Vec::new()),
        },
        Err(error) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!("Command discovery did not complete: {error}"),
        )),
    });
    #[cfg(windows)]
    job.terminate();
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn query_acp(
    mut writer: impl Write,
    mut reader: impl BufRead,
    cwd: &Path,
    mut on_session_ready: impl FnMut(),
) -> io::Result<Vec<SessionCommand>> {
    write(
        &mut writer,
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1,"clientCapabilities":{}}}),
    )?;
    let mut line = String::new();
    let mut initialized = false;
    let mut session_id: Option<String> = None;
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return if session_id.is_some() {
                Ok(Vec::new())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Provider closed during command discovery",
                ))
            };
        }
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = value.get("id").and_then(Value::as_u64);
        if !initialized {
            if id != Some(1) {
                continue;
            }
            if let Some(error) = value.get("error") {
                return Err(io::Error::other(super::acp::update::rpc_error_message(error)));
            }
            let commands =
                super::acp::update::commands(value.pointer("/result/_meta/availableCommands"));
            if !commands.is_empty() {
                return Ok(commands);
            }
            write(
                &mut writer,
                json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "session/new",
                    "params": {"cwd": cwd.display().to_string(), "mcpServers": []},
                }),
            )?;
            initialized = true;
            continue;
        }
        if id == Some(2) {
            if let Some(error) = value.get("error") {
                return Err(io::Error::other(super::acp::update::rpc_error_message(error)));
            }
            session_id = value
                .pointer("/result/sessionId")
                .and_then(Value::as_str)
                .map(str::to_string);
            let commands =
                super::acp::update::commands(value.pointer("/result/_meta/availableCommands"));
            if !commands.is_empty() {
                close_acp_session(&mut writer, session_id.as_deref());
                return Ok(commands);
            }
            on_session_ready();
            continue;
        }
        if value.get("method").and_then(Value::as_str) == Some("session/update")
            && value.pointer("/params/update/sessionUpdate").and_then(Value::as_str)
                == Some("available_commands_update")
        {
            let commands = super::acp::update::commands(
                value.pointer("/params/update/availableCommands"),
            );
            close_acp_session(&mut writer, session_id.as_deref());
            return Ok(commands);
        }
    }
}

fn close_acp_session(writer: &mut impl Write, session_id: Option<&str>) {
    if let Some(session_id) = session_id {
        let _ = write(
            writer,
            json!({"jsonrpc":"2.0","id":3,"method":"session/close","params":{"sessionId":session_id}}),
        );
    }
}

fn write(writer: &mut impl Write, value: Value) -> io::Result<()> {
    writeln!(writer, "{value}")?;
    writer.flush()
}

fn query(
    mut writer: impl Write,
    mut reader: impl BufRead,
    provider: Provider,
    cwd: &Path,
) -> io::Result<Vec<SessionCommand>> {
    if provider == Provider::Claude {
        return claude_initialize(writer, reader, |capabilities| capabilities.commands);
    }
    write(
        &mut writer,
        json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"ferrite","version":env!("CARGO_PKG_VERSION")}}}),
    )?;
    let mut line = String::new();
    let mut initialized = false;
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Provider closed during command discovery",
            ));
        }
        let Ok(frame) = serde_json::from_str(&line) else {
            continue;
        };
        if !initialized {
            if let Some(result) = super::codex::wire::parse_response(&frame, 1) {
                result.map_err(io::Error::other)?;
                write(&mut writer, json!({"method":"initialized"}))?;
                write(
                    &mut writer,
                    json!({"id":2,"method":"skills/list","params":{"cwds":[cwd],"forceReload":true}}),
                )?;
                initialized = true;
            }
        } else if let Some(result) = super::codex::wire::parse_response(&frame, 2) {
            let result = result.map_err(io::Error::other)?;
            if !result["data"].is_array() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "skills/list carried no data",
                ));
            }
            return Ok(super::codex::wire::parse_skills(result));
        }
    }
}

/// Ask Claude's initialize and take what `pick` wants from the answer.
fn claude_initialize<T>(
    mut writer: impl Write,
    mut reader: impl BufRead,
    pick: impl FnOnce(super::ClaudeCapabilities) -> T,
) -> io::Result<T> {
    write(
        &mut writer,
        json!({"type":"control_request","request_id":"commands","request":{"subtype":"initialize"}}),
    )?;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Provider closed during command discovery",
            ));
        }
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(capabilities) = super::claude::wire::parse_capabilities(&value, "commands") {
            return Ok(pick(capabilities));
        }
        if value["response"]["request_id"] == "commands"
            && value["response"]["subtype"] == "error"
        {
            return Err(io::Error::other(value["response"]["error"].to_string()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codex_discovery_is_scoped_and_never_creates_a_thread() {
        let input = concat!("{\"id\":1,\"result\":{}}\n", "{\"id\":2,\"result\":{\"data\":[{\"skills\":[{\"name\":\"global\",\"path\":\"/home/skills/global/SKILL.md\",\"enabled\":true},{\"name\":\"disabled\",\"path\":\"/disabled\",\"enabled\":false}]}]}}\n");
        let mut output = Vec::new();
        let commands = query(
            &mut output,
            input.as_bytes(),
            Provider::Codex,
            Path::new("/workspace"),
        )
        .unwrap();
        assert_eq!(commands.len(), 1);
        assert_eq!(commands[0].name, "global");
        let requests: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            requests
                .iter()
                .map(|r| r["method"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["initialize", "initialized", "skills/list"]
        );
        assert_eq!(requests[2]["params"]["cwds"], json!(["/workspace"]));
    }

    #[test]
    fn claude_discovery_uses_the_effective_menu_without_sending_a_prompt() {
        let input = "{\"type\":\"control_response\",\"response\":{\"request_id\":\"commands\",\"subtype\":\"success\",\"response\":{\"commands\":[{\"name\":\"global\",\"description\":\"Global skill\"}]}}}\n";
        let mut output = Vec::new();
        let commands = query(
            &mut output,
            input.as_bytes(),
            Provider::Claude,
            Path::new("/workspace"),
        )
        .unwrap();
        assert_eq!(commands[0].name, "global");
        let request: Value = serde_json::from_slice(&output).unwrap();
        assert_eq!(request["request"]["subtype"], "initialize");
        assert_eq!(request["type"], "control_request");
    }
    #[test]
    #[ignore = "queries installed provider CLIs, without model turns"]
    fn installed_providers_discover_global_commands_without_threads() {
        let cwd = std::env::current_dir().unwrap();
        for provider in [Provider::Claude, Provider::Codex] {
            let program = super::super::discover::program(provider);
            let commands = list(&program, provider, &cwd).unwrap();
            assert!(
                !commands.is_empty(),
                "installed provider should have commands"
            );
            println!(
                "{provider:?}: {} commands; diagnosing-bugs={}",
                commands.len(),
                commands
                    .iter()
                    .any(|command| command.name == "diagnosing-bugs")
            );
        }
    }

    #[test]
    fn refused_and_malformed_catalogs_fail_instead_of_becoming_empty_menus() {
        for tail in [
            "{\"id\":2,\"error\":{\"message\":\"refused\"}}\n",
            "{\"id\":2,\"result\":{}}\n",
        ] {
            let input = format!("{{\"id\":1,\"result\":{{}}}}\n{tail}");
            assert!(query(
                Vec::new(),
                input.as_bytes(),
                Provider::Codex,
                Path::new("/workspace")
            )
            .is_err());
        }
        let input = "{\"type\":\"control_response\",\"response\":{\"request_id\":\"commands\",\"subtype\":\"error\",\"error\":\"refused\"}}\n";
        assert!(query(
            Vec::new(),
            input.as_bytes(),
            Provider::Claude,
            Path::new("/workspace")
        )
        .is_err());
    }

    #[test]
    fn grok_discovery_reads_available_commands_from_initialize() {
        let input = "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":1,\"_meta\":{\"availableCommands\":[{\"name\":\"compact\",\"description\":\"Compact history\",\"builtin\":true},{\"name\":\"tdd\",\"description\":\"Test-driven development\"}]}}}\n";
        let mut output = Vec::new();
        let mut session_ready = false;
        let commands = query_acp(&mut output, input.as_bytes(), Path::new("/workspace"), || {
            session_ready = true;
        })
        .unwrap();
        assert!(!session_ready, "initialize carried commands, so no session/new");
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[0].name, "compact");
        assert!(!commands[0].is_skill());
        assert_eq!(commands[1].name, "tdd");
        assert!(commands[1].is_skill());
        let requests: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0]["method"], "initialize");
    }

    #[test]
    fn agy_discovery_reads_available_commands_update_and_closes_session() {
        let input = concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":1}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"sessionId\":\"sess-1\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"session/update\",\"params\":{\"sessionId\":\"sess-1\",\"update\":{\"sessionUpdate\":\"available_commands_update\",\"availableCommands\":[{\"name\":\"goal\",\"description\":\"Run to goal\"},{\"name\":\"code-review\",\"description\":\"Review changes\"}]}}}\n",
        );
        let mut output = Vec::new();
        let mut session_ready = false;
        let commands = query_acp(&mut output, input.as_bytes(), Path::new("/workspace"), || {
            session_ready = true;
        })
        .unwrap();
        assert!(session_ready);
        assert_eq!(
            commands.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
            ["goal", "code-review"]
        );
        assert!(commands[1].is_skill());
        let requests: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(
            requests
                .iter()
                .map(|r| r["method"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["initialize", "session/new", "session/close"]
        );
        assert_eq!(requests[1]["params"]["cwd"], "/workspace");
        assert_eq!(requests[2]["params"]["sessionId"], "sess-1");
    }
}
