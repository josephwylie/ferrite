use std::process::{Command, Stdio};

#[test]
fn every_letter_is_drawn_and_no_store_is_left_behind() {
    types("short", "200 of 200 letters drawn in the Thread's prompt box");
}

#[test]
fn every_letter_is_drawn_in_a_side_chat_while_its_agent_streams() {
    types("inside-live", "200 of 200 letters drawn in the side chat's prompt box");
}

fn types(case: &str, work: &str) {
    let run = Command::new(std::env::var_os("CARGO_BIN_EXE_ferrite-bench").unwrap())
        .args(["typing", "--case", case])
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the bench");
    let pid = run.id();
    let output = run.wait_with_output().expect("wait for the bench");
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("text");
    let line = stdout.lines().find_map(|line| line.strip_prefix("BENCH ")).expect("a BENCH line");
    let sample: serde_json::Value = serde_json::from_str(line).expect("JSON");
    assert_eq!(sample["errors"], 0);
    assert!(sample["work"].as_str().expect("the work done").starts_with(work));
    assert!(sample["values"]["draws_per_letter"].as_f64().expect("a count") >= 1.0);

    let root = std::env::temp_dir().join("ferrite-bench");
    assert!(!root.join("runs").join(format!("{pid}-typing")).exists());
    assert!(!root.join("default-store").join(pid.to_string()).exists());
}
