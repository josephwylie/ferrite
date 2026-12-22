use std::process::{Command, Stdio};

#[test]
fn every_letter_is_drawn_and_no_store_is_left_behind() {
    let run = Command::new(env!("CARGO_BIN_EXE_ferrite-bench"))
        .args(["typing", "--case", "short"])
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
    assert!(sample["work"].as_str().expect("the work done").starts_with("200 of 200 letters drawn"));
    assert!(sample["values"]["draws_per_letter"].as_f64().expect("a count") >= 1.0);

    let root = std::env::temp_dir().join("ferrite-bench");
    assert!(!root.join("runs").join(format!("{pid}-typing")).exists());
    assert!(!root.join("default-store").join(pid.to_string()).exists());
}
