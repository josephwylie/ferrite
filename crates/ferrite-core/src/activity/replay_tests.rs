use super::*;
use crate::thread_log::activity::PersistedActivity;

const CALL: &str = r#"[\"claude\",\"root\",\"toolu_call\"]"#;

/// Replay saved observations, each written with `$` for the call's own key.
fn replayed(lines: &[&str]) -> Activity {
    let mut activity = Activity::default();
    for line in lines {
        let saved: PersistedActivity = serde_json::from_str(&line.replace('$', CALL)).unwrap();
        activity.apply(ActivityInput::ReplayEvent(saved.live()));
    }
    activity
}

fn calls_of_agents(activity: &Activity) -> Vec<String> {
    activity
        .view()
        .invocations()
        .map(|(call, _)| call)
        .filter(|call| !call.starts_with("task:"))
        .collect()
}

const INTRODUCED: &str = r#"{"kind":"discovered","key":"$","parent":null,"name":null,"description":null,"agent_kind":null,"coverage":"unavailable"}"#;
const HEARTBEAT: &str = r#"{"kind":"content","key":"$","id":null,"event":{"kind":"progress","event":{"kind":"tool","id":"toolu_call-heartbeat-0","message":"Bash","elapsed_ms":30000}}}"#;
const JOINED: &str = r#"{"kind":"alias","from":"[\"claude\",\"root\",\"task:shell\"]","to":"$"}"#;
const FAILED: &str = r#"{"kind":"status","key":"$","state":"failed"}"#;
const NOTICE: &str =
    r#"{"kind":"content","key":"$","id":"outcome","event":{"kind":"notice","text":"exit code 1"}}"#;
const RAN: &str = r#"{"kind":"completion_observation","subject":{"kind":"subagent","key":"$"},"elapsed_ms":5226,"completed_at":"2026-12-21T12:35:12.341+10:30"}"#;
const SPOKE: &str =
    r#"{"kind":"content","key":"$","id":"said","event":{"kind":"text","text":"Found it"}}"#;

/// Logs from before heartbeats were read hold these records, in this order,
/// for a command that ran 30 s.
#[test]
fn a_saved_heartbeat_replays_as_no_agent() {
    for log in [
        &[INTRODUCED, HEARTBEAT][..],
        &[INTRODUCED, HEARTBEAT, JOINED, FAILED, NOTICE, RAN],
        // What a revive carries over of it from before where it starts.
        &[INTRODUCED, JOINED, FAILED, RAN],
    ] {
        let activity = replayed(log);
        assert_eq!(calls_of_agents(&activity), [""; 0], "{log:?}");
    }
}

#[test]
fn a_saved_agent_first_known_by_its_own_words_or_work_replays() {
    let live = INTRODUCED.replace("unavailable", "live");
    let working = FAILED.replace("failed", "working");
    let waiting = FAILED.replace("failed", "waiting");
    let tool = r#"{"kind":"content","key":"$","id":"t","event":{"kind":"tool_started","id":"t","name":"Bash","input":{}}}"#;
    for log in [
        &[INTRODUCED, &live, SPOKE][..],
        &[INTRODUCED, SPOKE],
        &[INTRODUCED, tool],
        &[INTRODUCED, &working],
        &[INTRODUCED, &waiting],
        &[INTRODUCED, HEARTBEAT, &live, SPOKE, JOINED, FAILED, RAN],
    ] {
        let activity = replayed(log);
        assert_eq!(calls_of_agents(&activity), ["toolu_call"], "{log:?}");
    }
}
