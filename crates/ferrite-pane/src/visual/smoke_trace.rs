//! What a packaged scenario leaves beside the run's other evidence, compiled
//! only with `browser-smoke`: one JSON object per line, each with the wall
//! clock it was written at (`unix_ms`).

use std::io::Write as _;
use std::path::PathBuf;

/// What happened to the operator's held gesture, in the boundaries scenario.
pub fn hold(line: serde_json::Value) {
    append("boundaries", "boundary-hold-trace.jsonl", line);
}

/// A find sent to the page or an answer to one, in the keys scenario.
pub fn find(line: serde_json::Value) {
    append("keys", "find-trace.jsonl", line);
}

/// Append `line`, an object, to `file` in `scenario`; elsewhere nothing.
fn append(scenario: &str, file: &str, mut line: serde_json::Value) {
    let Some(output) = std::env::var_os("FERRITE_BROWSER_WINDOW_OUTPUT").map(PathBuf::from) else {
        return;
    };
    if std::env::var("FERRITE_BROWSER_WINDOW_SCENARIO")
        .ok()
        .as_deref()
        != Some(scenario)
    {
        return;
    }
    let unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64;
    if let Some(fields) = line.as_object_mut() {
        fields.insert("unix_ms".into(), unix_ms.into());
    }
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(output.join(file))
    {
        let _ = writeln!(file, "{line}");
    }
}
