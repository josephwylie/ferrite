#![cfg(unix)]
use ferrite_core::progress::StepStatus;
use serde_json::json;
use crate::support::*;

#[test]
fn proposed_tool_input_does_not_create_or_complete_a_native_plan() {
    let r = Replay::new(
        "claude",
        vec![
            json!({"type":"assistant","uuid":"create","message":{"id":"msg","content":[{"type":"tool_use","id":"tool","name":"TaskCreate","input":{"subject":"Not accepted"}}]}}),
        ],
    );
    assert!(fold(r.drain()).view().main().transcript().todos().is_none());
}

#[test]
fn a_failed_task_create_adds_no_task() {
    let r = Replay::new(
        "claude",
        vec![
            json!({"type":"user","uuid":"failed","tool_use_result":{"success":false,"task":{"id":"9","subject":"Never made"}},"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"create","is_error":true,"content":"could not create"}]}}),
        ],
    );
    assert!(fold(r.drain()).view().main().transcript().progress().plan.is_empty());
}

#[test]
fn native_task_get_status_is_not_mistaken_for_pending_creation() {
    let r = Replay::new(
        "claude",
        vec![
            json!({"type":"user","uuid":"task","tool_use_result":{"task":{"id":"17","subject":"Implemented","status":"completed","description":"Done","blocks":[],"blockedBy":[]}},"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"get","content":"Done"}]}}),
        ],
    );
    let a = fold(r.drain());
    let p = a.view().main().transcript().progress();
    assert_eq!(p.plan.len(), 1);
    assert_eq!(p.plan[0].status, StepStatus::Completed);
}

#[test]
fn authoritative_native_task_lists_replace_the_plan_and_keep_task_ids() {
    let receipt = |id: &str, result: serde_json::Value| json!({"type":"user","uuid":id,"tool_use_result":result,"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":id,"content":"OK"}]}});
    let r = Replay::new(
        "claude",
        vec![
            receipt("old", json!({"task":{"id":"old","subject":"Remove me"}})),
            receipt(
                "list",
                json!({"tasks":[{"id":"b","subject":"Keep me","status":"in_progress","blockedBy":[]}]}),
            ),
            receipt(
                "update",
                json!({"success":true,"taskId":"b","updatedFields":["status"],"statusChange":{"from":"in_progress","to":"completed"}}),
            ),
        ],
    );
    let a = fold(r.drain());
    let p = a.view().main().transcript().progress();
    assert_eq!(p.plan.len(), 1);
    assert_eq!(p.plan[0].text, "Keep me");
    assert_eq!(p.plan[0].status, StepStatus::Completed);
}

#[test]
fn native_todo_receipt_replaces_the_previous_todo_plan() {
    let r = Replay::new(
        "claude",
        vec![
            json!({"type":"user","uuid":"todos","tool_use_result":{"oldTodos":[{"content":"Old","status":"pending","activeForm":"Old"}],"newTodos":[{"content":"Current","status":"in_progress","activeForm":"Working"}]},"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"todo","content":"Updated"}]}}),
        ],
    );
    let a = fold(r.drain());
    let p = a.view().main().transcript().progress();
    assert_eq!(p.plan.len(), 1);
    assert_eq!(p.plan[0].text, "Current");
    assert_eq!(p.plan[0].status, StepStatus::InProgress);
}

/// A captured fixture's frames (`tests/fixtures`), one JSON value a line.
fn fixture(name: &str) -> Vec<serde_json::Value> {
    // Cargo runs a crate's tests in the crate's own directory.
    let path = std::path::Path::new("tests/fixtures").join(name);
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Each distinct plan Main's transcript held, folding `events` in order.
fn plans(events: Vec<ferrite_core::SessionEvent>) -> Vec<Vec<(String, StepStatus)>> {
    use ferrite_core::activity::{Activity, ActivityInput};
    let mut activity = Activity::default();
    activity.apply(ActivityInput::Connect { generation: 1 });
    let mut plans: Vec<Vec<(String, StepStatus)>> = Vec::new();
    for event in events {
        let at = std::time::Instant::now();
        activity.apply(match event {
            ferrite_core::SessionEvent::Activity(event) => ActivityInput::Observe {
                generation: 1,
                event,
                at,
            },
            event => ActivityInput::Main {
                input: ferrite_core::transcript::Input::Event(event),
                at,
            },
        });
        let plan: Vec<_> = activity
            .view()
            .main()
            .transcript()
            .progress()
            .plan
            .iter()
            .map(|step| (step.text.clone(), step.status))
            .collect();
        if !plan.is_empty() && plans.last() != Some(&plan) {
            plans.push(plan);
        }
    }
    plans
}

fn plan(steps: &[(&str, StepStatus)]) -> Vec<(String, StepStatus)> {
    steps
        .iter()
        .map(|(text, status)| ((*text).into(), *status))
        .collect()
}

/// Real `codex` 0.166.0 on a multi-step task, its own `update_plan`
/// enabled (`tools.update_plan.enabled`): `turn/plan/updated` moves the
/// plan card's steps as it works.
#[test]
fn codex_plans_with_its_own_update_plan_and_the_steps_move_as_it_works() {
    use StepStatus::*;
    let r = Replay::new("codex", fixture("codex-update-plan-0.166.0.jsonl"));
    let step = |names: [StepStatus; 3]| {
        plan(&[
            ("Create module and tests", names[0]),
            ("Run unittest tests", names[1]),
            ("Write README", names[2]),
        ])
    };
    assert_eq!(
        plans(r.drain()),
        [
            step([InProgress, Pending, Pending]),
            step([Completed, InProgress, Pending]),
            step([Completed, Completed, InProgress]),
            step([Completed, Completed, Completed]),
        ]
    );
}
