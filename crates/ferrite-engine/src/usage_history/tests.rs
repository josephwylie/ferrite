use std::io::Write as _;

use super::*;

/// A home with a folder for each CLI's history, and a ledger beside them.
struct Home {
    dir: PathBuf,
}

impl Home {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("usage-history-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        for folder in ["claude/project/subagents", "codex", "archived"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
        }
        Self { dir }
    }

    fn add(&self, file: &str, lines: &[String]) {
        let mut at = std::fs::OpenOptions::new().create(true).append(true).open(self.dir.join(file)).unwrap();
        for line in lines {
            writeln!(at, "{line}").unwrap();
        }
    }

    fn roots(&self) -> Vec<(Provider, PathBuf)> {
        vec![
            (Provider::Claude, self.dir.join("claude")),
            (Provider::Codex, self.dir.join("codex")),
            (Provider::Codex, self.dir.join("archived")),
        ]
    }

    /// Every count a scan tells of.
    fn scans(&self) -> Vec<UsageHistory> {
        let mut told = Vec::new();
        scan(&self.roots(), &self.ledger(), now(), None, |count| told.push(count)).unwrap();
        told
    }

    /// What a scan counts, by model.
    fn count(&self) -> Vec<(String, Tokens)> {
        let whole = self.scans().pop().unwrap();
        assert_eq!(whole.unread, 0);
        let mut models = std::collections::BTreeMap::<String, Tokens>::new();
        for spent in whole.spent {
            models.entry(spent.kind.model).or_default().add(&spent.tokens);
        }
        models.into_iter().collect()
    }

    fn ledger(&self) -> PathBuf {
        self.dir.join("usage-history.jsonl")
    }
}

/// The history is written now, so what it says must be recent.
fn now() -> SystemTime {
    SystemTime::now()
}

fn stamp(seconds: i64) -> String {
    let at = chrono::DateTime::from_timestamp_millis(millis(now()) as i64 / 1000 * 1000).unwrap();
    (at + chrono::Duration::seconds(seconds - 1000)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn claude(id: &str, at: i64, output: u64) -> String {
    serde_json::json!({
        "type": "assistant", "timestamp": stamp(at), "requestId": format!("req_{id}"),
        "message": {"id": format!("msg_{id}"), "model": "claude-opus-5-6", "role": "assistant",
            "content": [{"type": "text", "text": "a \"usage\" of words"}],
            "usage": {"input_tokens": 3, "cache_read_input_tokens": 100, "cache_creation_input_tokens": 50,
                "cache_creation": {"ephemeral_5m_input_tokens": 20, "ephemeral_1h_input_tokens": 30},
                "output_tokens": output, "speed": "standard"}}
    })
    .to_string()
}

fn opus(requests: u64, output: u64) -> (String, Tokens) {
    let each = |count| count * requests;
    let tokens = Tokens { input: each(3), cached: each(100), written: each(20), written_long: each(30), output };
    ("claude-opus-5-6".into(), tokens)
}

fn codex(at: i64, kind: &str, payload: serde_json::Value) -> String {
    serde_json::json!({"timestamp": stamp(at), "type": kind, "payload": payload}).to_string()
}

fn meta(id: &str, forked_from: Option<&str>) -> String {
    codex(0, "session_meta", serde_json::json!({"id": id, "forked_from_id": forked_from}))
}

fn turn(at: i64, model: &str) -> String {
    codex(at, "turn_context", serde_json::json!({"model": model}))
}

/// A count whose session has come to `total` input and a tenth of it
/// output, the last request's share `last`.
fn tokens(at: i64, total: u64, last: u64) -> String {
    let usage = |input: u64| serde_json::json!({"input_tokens": input, "cached_input_tokens": input / 2, "output_tokens": input / 10});
    codex(
        at,
        "event_msg",
        serde_json::json!({"type": "token_count", "info": {"total_token_usage": usage(total), "last_token_usage": usage(last)}}),
    )
}

fn gpt(input: u64) -> (String, Tokens) {
    let tokens = Tokens { input: input / 2, cached: input / 2, output: input / 10, ..Tokens::default() };
    ("gpt-6.3-astra".into(), tokens)
}

/// Claude writes a message once for each of its blocks, with what it had
/// put out so far, and a resumed session starts with a copy of them all.
#[test]
fn a_message_written_many_times_is_counted_once() {
    let home = Home::new("claude-copies");
    home.add("claude/project/a.jsonl", &[claude("1", 0, 8), claude("1", 1, 240), claude("2", 5, 60)]);
    home.add("claude/project/b.jsonl", &[claude("1", 0, 240), claude("2", 5, 60), claude("3", 9, 100)]);
    home.add("claude/project/subagents/c.jsonl", &[claude("4", 9, 100)]);
    assert_eq!(home.count(), [opus(4, 500)]);
}

#[test]
fn what_no_model_wrote_is_not_counted_and_an_advisor_is_under_its_own() {
    let home = Home::new("claude-advisor");
    let mut advised: serde_json::Value = serde_json::from_str(&claude("1", 0, 10)).unwrap();
    advised["message"]["usage"]["iterations"] = serde_json::json!([
        {"type": "message", "input_tokens": 3, "output_tokens": 10},
        {"type": "advisor_message", "model": "claude-fable-5-2", "input_tokens": 700, "output_tokens": 9},
    ]);
    let synthetic = claude("2", 0, 10).replace("claude-opus-5-6", "<synthetic>");
    home.add("claude/project/a.jsonl", &[advised.to_string(), synthetic, "{\"usage\" \"assistant\"".into()]);
    let fable = Tokens { input: 700, output: 9, ..Tokens::default() };
    assert_eq!(home.count(), [("claude-fable-5-2".into(), fable), opus(1, 10)]);
}

/// A file that has not changed is not opened again, one that grew is read
/// from where it was left, and a line still being written waits its end.
#[test]
fn only_what_is_new_is_read() {
    let home = Home::new("resume");
    let file = "claude/project/a.jsonl";
    home.add(file, &[claude("1", 0, 10)]);
    assert_eq!(home.scans()[0].unread, 1);
    assert_eq!(home.scans()[0].unread, 0, "nothing changed");

    let line = claude("2", 5, 20);
    let mut open = std::fs::OpenOptions::new().append(true).open(home.dir.join(file)).unwrap();
    open.write_all(&line.as_bytes()[..90]).unwrap();
    open.flush().unwrap();
    assert_eq!(home.count(), [opus(1, 10)]);
    open.write_all(&line.as_bytes()[90..]).unwrap();
    open.write_all(b"\n").unwrap();
    drop(open);
    assert_eq!(home.count(), [opus(2, 30)]);
    let kept = std::fs::read_to_string(home.ledger()).unwrap();
    assert_eq!(kept.matches("\"output\":10").count(), 1, "read once: {kept}");

    std::fs::write(home.dir.join(file), claude("3", 9, 7) + "\n" + &" ".repeat(4000)).unwrap();
    assert_eq!(home.count(), [opus(1, 7)], "another file in its place");
}

#[test]
fn what_a_file_held_outlasts_it_and_a_torn_ledger() {
    let home = Home::new("gone");
    home.add("claude/project/a.jsonl", &[claude("1", 0, 10)]);
    home.count();
    std::fs::remove_file(home.dir.join("claude/project/a.jsonl")).unwrap();
    let mut ledger = std::fs::OpenOptions::new().append(true).open(home.ledger()).unwrap();
    ledger.write_all(b"{\"schema\":1,\"prov").unwrap();
    drop(ledger);
    home.add("claude/project/b.jsonl", &[claude("2", 0, 10)]);
    assert_eq!(home.count(), [opus(2, 20)]);
    assert_eq!(home.count(), [opus(2, 20)], "the line after the torn one is whole");
}

/// A line damaged in the middle of the ledger costs no request: what a later
/// line went on from is read again.
#[test]
fn a_damaged_ledger_line_is_read_again() {
    let file = "claude/project/a.jsonl";
    for damaged in 0..4 {
        let home = Home::new("damaged");
        for round in 1..=4 {
            home.add(file, &[claude(&round.to_string(), 0, 10)]);
            home.count();
        }
        let kept = std::fs::read_to_string(home.ledger()).unwrap();
        let mut lines: Vec<&str> = kept.lines().collect();
        assert_eq!(lines.len(), 4);
        lines[damaged] = "noise";
        std::fs::write(home.ledger(), lines.join("\n") + "\n").unwrap();
        assert_eq!(home.count(), [opus(4, 40)], "line {damaged}");
        assert_eq!(home.scans()[0].unread, 0, "whole again");
    }
}

/// Files that stand as they were counted are looked at and no more.
#[test]
fn at_rest_nothing_is_opened() {
    let home = Home::new("rest");
    home.add("claude/project/a.jsonl", &[claude("1", 0, 10)]);
    let mut told = 0;
    let mut scan = |counted| scan(&home.roots(), &home.ledger(), now(), counted, |_| told += 1).unwrap();
    let counted = scan(None);
    assert!(counted.is_some());
    std::fs::remove_file(home.ledger()).unwrap();
    assert_eq!(scan(counted), counted);
    assert!(!home.ledger().exists());
    home.add("claude/project/a.jsonl", &[claude("2", 0, 10)]);
    assert_ne!(scan(counted), counted);
    assert!(home.ledger().exists());
    assert_eq!(told, 4, "as each of the two reads began and ended");
}

/// The lines that later ones replaced go, and nothing with them.
#[test]
fn the_ledger_is_written_anew_when_most_of_it_is_dead() {
    let home = Home::new("compact");
    let file = home.dir.join("claude/project/a.jsonl");
    for round in 1..=6 {
        std::fs::write(&file, claude(&round.to_string(), 0, round) + "\n" + &" ".repeat(round as usize * 100)).unwrap();
        assert_eq!(home.count(), [opus(1, round)]);
    }
    assert!(std::fs::read_to_string(home.ledger()).unwrap().lines().count() <= 3);
}

/// A count repeats the session's total: written again it is nothing new,
/// and one whose total went on by more than its last request had one no
/// line told of. The model is the turn's.
#[test]
fn a_codex_session_is_counted_by_what_its_total_grew() {
    let home = Home::new("codex");
    home.add(
        "codex/a.jsonl",
        &[
            meta("s", None),
            turn(1, "gpt-6.3-astra"),
            tokens(2, 1000, 1000),
            tokens(3, 1000, 1000),
            tokens(4, 4000, 1000),
            turn(5, "gpt-6-luna"),
            tokens(6, 4200, 200),
        ],
    );
    let luna = Tokens { input: 100, cached: 100, output: 20, ..Tokens::default() };
    assert_eq!(home.count(), [("gpt-6-luna".into(), luna), gpt(4000)]);
}

/// A session that starts its total over goes on being counted.
#[test]
fn a_codex_total_that_starts_over_is_counted_on() {
    let home = Home::new("codex-restart");
    home.add("codex/a.jsonl", &[meta("s", None), turn(1, "gpt-6.3-astra"), tokens(2, 3000, 3000), tokens(60, 500, 500)]);
    home.add("codex/a.jsonl", &[tokens(90, 1000, 500)]);
    assert_eq!(home.count(), [gpt(4000)]);
}

/// A fork's file starts with its parent's lines, stamped as it was made.
#[test]
fn a_codex_fork_counts_only_its_own_requests() {
    let home = Home::new("codex-fork");
    let parent = [turn(1, "gpt-6.3-astra"), tokens(2, 1000, 1000), tokens(9, 2000, 1000)];
    home.add("codex/a.jsonl", &[&[meta("parent", None)][..], &parent].concat());
    let copy = [turn(0, "gpt-6.3-astra"), tokens(0, 1000, 1000), tokens(0, 2000, 1000), tokens(30, 2600, 600)];
    home.add("codex/b.jsonl", &[&[meta("fork", Some("parent")), meta("parent", None)][..], &copy].concat());
    assert_eq!(home.count(), [gpt(2600)]);
}

/// One that Codex archives is the same session in another folder.
#[test]
fn a_codex_session_moved_to_the_archive_is_counted_once() {
    let home = Home::new("codex-archive");
    home.add("codex/a.jsonl", &[meta("s", None), turn(1, "gpt-6.3-astra"), tokens(2, 1000, 1000)]);
    assert_eq!(home.count(), [gpt(1000)]);
    std::fs::rename(home.dir.join("codex/a.jsonl"), home.dir.join("archived/a.jsonl")).unwrap();
    assert_eq!(home.count(), [gpt(1000)]);
}

/// A CLI that names each request is counted by those, and its counts, which
/// repeat them, are not.
#[test]
fn codex_requests_named_one_by_one_are_counted_by_name() {
    let home = Home::new("codex-named");
    let named = |at, response: &str, input: u64| {
        let usage = serde_json::json!({"input_tokens": input, "cached_input_tokens": input / 2, "output_tokens": input / 10});
        codex(at, "token_usage_record", serde_json::json!({"response_id": response, "usage": usage}))
    };
    let settings = serde_json::json!({"type": "thread_settings_applied", "thread_settings": {"service_tier": "priority"}});
    home.add(
        "codex/a.jsonl",
        &[
            meta("s", None),
            turn(1, "gpt-6.3-astra"),
            named(2, "r1", 1000),
            tokens(2, 1000, 1000),
            codex(3, "event_msg", settings),
            named(4, "r2", 1000),
            named(4, "r2", 1000),
        ],
    );
    assert_eq!(home.count(), [gpt(2000)]);
    let fast: u64 = home.scans().pop().unwrap().spent.iter().filter(|spent| spent.kind.speed == Speed::Fast).map(|spent| spent.tokens.total()).sum();
    assert_eq!(fast, 1100);
}

/// A page that asks some seconds after its last ask is told that the files are
/// being looked at, and as it asks again what they came to.
#[test]
fn new_work_is_counted_soon_after_the_last_ask() {
    let clock = ferrite_core::clock::ThreadFixture::install(chrono::Local::now());
    let home = Home::new("minute");
    home.add("claude/project/a.jsonl", &[claude("1", 0, 10)]);
    let history = History::new(&home.dir, home.roots());
    let whole = || {
        let started = Instant::now();
        loop {
            let count = history.count();
            if !count.reading {
                return count.spent.iter().map(|spent| spent.tokens.output).sum::<u64>();
            }
            assert!(started.elapsed() < Duration::from_secs(20), "never read");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    assert_eq!(whole(), 10);
    home.add("claude/project/a.jsonl", &[claude("2", 0, 10)]);
    assert_eq!(whole(), 10, "just looked at");
    clock.advance(FRESH_FOR);
    assert!(history.count().reading);
    assert_eq!(whole(), 20);
}

/// Two Servers that count the same folders say so; another's are another's.
#[test]
fn a_count_says_whose_files_it_is_of() {
    let home = Home::new("origin");
    // Two computers' folders are not made in one millisecond.
    std::thread::sleep(Duration::from_millis(5));
    let other = Home::new("origin-other");
    assert_ne!(origin(&home.roots()), 0);
    assert_eq!(origin(&home.roots()), origin(&home.roots()));
    assert_ne!(origin(&home.roots()), origin(&other.roots()));
    assert_eq!(origin(&[(Provider::Claude, home.dir.join("never-made"))]), 0);
}

/// A folder made while a Server runs changes whose files its count is of,
/// though no file in them changed.
#[test]
fn a_count_says_whose_files_it_is_of_once_a_folder_is_made() {
    let clock = ferrite_core::clock::ThreadFixture::install(chrono::Local::now());
    let home = Home::new("folder-made");
    home.add("claude/project/a.jsonl", &[claude("1", 0, 10)]);
    let later = home.dir.join("later");
    let roots = [home.roots(), vec![(Provider::Codex, later.clone())]].concat();
    let history = History::new(&home.dir, roots.clone());
    let whole = || {
        let started = Instant::now();
        while history.count().reading {
            assert!(started.elapsed() < Duration::from_secs(20), "never read");
            std::thread::sleep(Duration::from_millis(5));
        }
        history.count()
    };
    let before = whole().origin;
    assert_eq!(before, origin(&roots));
    std::fs::create_dir(&later).unwrap();
    assert_ne!(before, origin(&roots));
    clock.advance(FRESH_FOR);
    assert_eq!(whole().origin, origin(&roots));
}

/// A page asking while the first read runs gets what there is at once.
#[test]
fn a_count_is_answered_before_the_files_are_read() {
    let home = Home::new("at-once");
    home.add("claude/project/a.jsonl", &[claude("1", 0, 10)]);
    let history = History::new(&home.dir, home.roots());
    assert!(history.count().unread > 0);
    let started = Instant::now();
    loop {
        let count = history.count();
        if count.unread == 0 {
            assert_eq!(count.spent.len(), 1);
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "never read");
        std::thread::sleep(Duration::from_millis(5));
    }
}
