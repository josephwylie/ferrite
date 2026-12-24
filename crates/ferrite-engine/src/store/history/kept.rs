//! The index kept beside a log is the one that reading the log whole makes:
//! whichever line it was saved at, and whatever became of either file.

use std::fs;

use ferrite_core::checkout::WorkspaceBinding;
use ferrite_core::clock::ThreadFixture;
use ferrite_core::provider::Provider;
use ferrite_core::ThreadId;
use serde_json::Value;

use super::saved::{hash, FOLD};
use super::tests::read;
use super::world::World;
use super::*;
use crate::store::compat_tests::{plant, scratch, FIXTURES};
use crate::store::Store;

/// All that `pages` would save.
fn saved(pages: &LogPages) -> String {
    serde_json::to_string(&pages.index.at_rest(pages.end).unwrap()).unwrap()
}

/// Pages that go on from `saved`, taken where the log ended at `end`.
fn going_on(store: &Store, id: ThreadId, cuts: Cuts, end: u64, saved: &str) -> LogPages {
    let mut pages = LogPages::of(store.log_file(id), Weak::new(), cuts);
    pages.index.log.open().unwrap();
    pages.index.go_on_from(serde_json::from_str(saved).unwrap()).unwrap();
    pages.end = end;
    pages
}

/// Where `one` first says something else than `other`.
fn differs(at: String, one: &Value, other: &Value) -> Option<String> {
    match (one, other) {
        (Value::Object(one), Value::Object(other)) if one.keys().eq(other.keys()) => {
            one.iter().find_map(|(key, one)| differs(format!("{at}.{key}"), one, &other[key]))
        }
        (Value::Array(one), Value::Array(other)) if one.len() == other.len() => {
            let mut both = one.iter().zip(other).enumerate();
            both.find_map(|(nth, (one, other))| differs(format!("{at}[{nth}]"), one, other))
        }
        (Value::Array(one), Value::Array(other)) => {
            let only = |these: &[Value], those: &[Value]| -> Vec<Value> {
                these.iter().filter(|it| !those.contains(it)).cloned().collect()
            };
            Some(format!("{at}: only here {:?}\nonly there {:?}", only(one, other), only(other, one)))
        }
        _ => (one != other).then(|| format!("{at}: {one}\ninstead of {other}")),
    }
}

fn assert_same(one: &str, other: &str, whence: impl Fn() -> String) {
    if one != other {
        let [one, other] = [one, other].map(|saved| serde_json::from_str(saved).unwrap());
        panic!("{}\n{}", whence(), differs(String::new(), &one, &other).unwrap_or_default());
    }
}

fn an_index_goes_on_from_any_line(seeds: std::ops::Range<u64>) {
    let _still = ThreadFixture::install(chrono::Local::now());
    for seed in seeds {
        let store = Store::open(scratch(&format!("kept-{seed}"))).unwrap();
        let id = World::write(&store, seed, 4 + seed as usize % 12);
        for piece in [1, 300] {
            let cuts = Cuts { page: 1, piece };
            let mut whole = LogPages::of(store.log_file(id), Weak::new(), cuts);
            let mut at = Vec::new();
            whole.read_on(Place::FIRST).unwrap();
            loop {
                at.push((whole.end, saved(&whole)));
                whole.read_on(Place::at(whole.end + 1)).unwrap();
                if at.last().unwrap().0 == whole.end {
                    break;
                }
            }
            for (nth, (end, from)) in at.iter().enumerate() {
                let mut pages = going_on(&store, id, cuts, *end, from);
                assert_same(&saved(&pages), from, || format!("seed {seed}, pieces of {piece}, line {nth} alone"));
                for on in [1, 2 + nth % 40] {
                    let (to, whole) = &at[(nth + on).min(at.len() - 1)];
                    pages.read_on(Place::at(*to)).unwrap();
                    assert_same(&saved(&pages), whole, || format!("seed {seed}, pieces of {piece}, line {nth} and {on} more"));
                }
            }
        }
    }
}

#[test]
fn an_index_that_was_saved_goes_on_as_one_built_whole() {
    an_index_goes_on_from_any_line(0..2);
}

/// The same property over more seeds, for rarer interleavings.
#[test]
#[ignore = "soak: the full seed sweep"]
fn an_index_that_was_saved_goes_on_as_one_built_whole_across_many_seeds() {
    std::thread::scope(|scope| {
        for nth in 0..16 {
            scope.spawn(move || an_index_goes_on_from_any_line(nth * 12..(nth + 1) * 12));
        }
    });
}

const CUT: Cuts = Cuts { page: 2_000, piece: 300 };

/// The log of `id` with its index beside it, saved whenever that grew.
fn kept(store: &Store, id: ThreadId) -> LogPages {
    LogPages::of(store.log_file(id), Weak::new(), CUT).kept(&store.log_path(id), 1)
}

/// Read all of the log and save its index.
fn keep(store: &Store, id: ThreadId) {
    let mut pages = kept(store, id);
    pages.read_on(END).unwrap();
    pages.save();
}

fn index_of(store: &Store, id: ThreadId) -> std::path::PathBuf {
    store.log_path(id).with_file_name("log.index")
}

fn no_difference(pages: &mut LogPages, whole: &ferrite_core::activity::Activity, whence: &str) {
    let report = pages.compare(whole, usize::MAX).unwrap();
    if let Some(first) = report.differences.first() {
        panic!("{whence}: {}\n{}", first.what, first.detail);
    }
}

#[test]
fn a_thread_opened_by_its_index_shows_what_a_whole_replay_shows() {
    let _still = ThreadFixture::install(chrono::Local::now());
    for seed in 0..4 {
        let store = Store::open(scratch(&format!("kept-shows-{seed}"))).unwrap();
        let id = World::write(&store, seed, 12);
        let whole = read(&store, id, CUT).reload().unwrap();
        let log = fs::read_to_string(store.log_path(id)).unwrap();
        let lines: Vec<_> = log.split_inclusive('\n').collect();
        for part in 1..=8 {
            let saved_at = lines.len() * part / 8;
            fs::write(store.log_path(id), lines[..saved_at].concat()).unwrap();
            keep(&store, id);
            fs::write(store.log_path(id), &log).unwrap();
            let mut pages = kept(&store, id);
            no_difference(&mut pages, &whole, &format!("seed {seed}, saved at line {saved_at}"));
            assert!(pages.from_file, "seed {seed}, saved at line {saved_at}");
        }
    }
}

/// What became of a log and of the index beside it.
type Became = fn(&mut Vec<u8>, &mut Vec<u8>);

/// How many bytes of `log` are its header.
fn header(log: &[u8]) -> usize {
    log.iter().position(|byte| *byte == b'\n').unwrap() + 1
}

/// Where half the lines of `log` end.
fn half(log: &[u8]) -> usize {
    let half = log.len() / 2;
    half + header(&log[half..])
}

fn rewrite(file: &mut Vec<u8>, from: &str, to: &str) {
    let text = String::from_utf8(std::mem::take(file)).unwrap();
    assert!(text.contains(from), "no {from}");
    *file = text.replacen(from, to, 1).into_bytes();
}

#[test]
fn an_index_is_used_only_of_the_log_it_was_made_of() {
    // Whether the index is still good, and what became of the two.
    let cases: &[(&str, bool, Became)] = &[
        ("nothing", true, |_, _| {}),
        ("a longer header", true, |log, _| rewrite(log, "\"title\":null", "\"title\":\"a name of some length\"")),
        ("a shorter header", true, |log, _| rewrite(log, "\"title\":null,", "")),
        ("no index", false, |_, index| index.clear()),
        ("a word of an index", false, |_, index| index.truncate(3)),
        ("its first line alone", false, |_, index| index.truncate(header(index))),
        ("half of it", false, |_, index| index.truncate(index.len() / 2)),
        ("all but a byte of it", false, |_, index| index.truncate(index.len() - 1)),
        ("a hole in it", false, |_, index| {
            let half = index.len() / 2;
            index[half..half + 40].fill(0);
        }),
        ("another place in it", false, |_, index| {
            let at = String::from_utf8(index.clone()).unwrap().rfind("\"last\":").unwrap() + 7;
            index[at] = if index[at] == b'9' { b'8' } else { index[at] + 1 };
        }),
        ("no word of it", false, |_, index| index.fill(0)),
        ("another fold", false, |_, index| {
            rewrite(index, &format!("\"fold\":{FOLD}"), &format!("\"fold\":{}", FOLD - 1));
        }),
        ("longer pieces", false, |_, index| rewrite(index, "\"piece\":300", "\"piece\":301")),
        ("a log cut short", false, |log, _| log.truncate(half(log))),
        ("a log a byte short", false, |log, _| log.truncate(log.len() - 1)),
        ("a log with no line", false, |log, _| log.truncate(header(log))),
        ("a log that went on otherwise after it was cut", false, |log, _| {
            let (len, half) = (log.len(), half(log));
            let again = log[header(log)..half].to_vec();
            log.truncate(half);
            while log.len() <= len {
                log.extend_from_slice(&again);
            }
        }),
        ("another word in its log", false, |log, _| rewrite(log, "\"text\":\"", "\"text\":\"X")),
    ];
    let _still = ThreadFixture::install(chrono::Local::now());
    let store = Store::open(scratch("kept-cases")).unwrap();
    let id = World::write(&store, 5, 12);
    let log = fs::read(store.log_path(id)).unwrap();
    keep(&store, id);
    let index = fs::read(index_of(&store, id)).unwrap();
    for (what, good, became) in cases {
        let (mut log, mut index) = (log.clone(), index.clone());
        became(&mut log, &mut index);
        fs::write(store.log_path(id), log).unwrap();
        fs::write(index_of(&store, id), index).unwrap();
        let mut pages = kept(&store, id);
        pages.read_on(END).unwrap();
        assert_eq!(pages.from_file, *good, "{what}");
        assert_same(&saved(&pages), &saved(&read(&store, id, CUT)), || what.to_string());
        // And it is mended for whoever comes next.
        pages.save();
        let mut next = kept(&store, id);
        next.read_on(END).unwrap();
        assert!(next.from_file || *what == "a log with no line", "{what}, and saved again");
    }
}

/// An upgrade writes the header anew and keeps the bytes after it, where every
/// place it has still stands.
#[test]
fn an_index_is_good_after_its_log_was_brought_up_to_date() {
    let _still = ThreadFixture::install(chrono::Local::now());
    for (name, log, _, _) in FIXTURES {
        let dir = scratch(&format!("kept-{name}"));
        plant(&dir, 5, log);
        let store = Store::open(&dir).unwrap();
        let id = ThreadId::new(5);
        keep(&store, id);
        drop(store.writer(id).unwrap());
        store.settle_all();
        assert_ne!(fs::read_to_string(store.log_path(id)).unwrap(), *log, "{name}");
        let mut pages = kept(&store, id);
        pages.read_on(END).unwrap();
        assert!(pages.from_file, "{name}");
        assert_same(&saved(&pages), &saved(&read(&store, id, CUT)), || name.to_string());
    }
}

/// The bytes that tell a log from others are those of its two ends. What was
/// changed between shows as it is read.
#[test]
fn a_line_damaged_in_the_middle_of_a_log_has_it_read_whole_again() {
    let _still = ThreadFixture::install(chrono::Local::now());
    let store = Store::open(scratch("kept-damaged")).unwrap();
    let binding = WorkspaceBinding::Main { checkout: "/fixture/repo".into() };
    let (id, mut writer) = store.create(Provider::Claude, None, binding).unwrap();
    for nth in 0..2_000 {
        writer.record_prompt(&format!("prompt {nth:04} of a long day of a hundred and more words"));
    }
    writer.write_fully().unwrap();
    keep(&store, id);
    let mut log = fs::read(store.log_path(id)).unwrap();
    rewrite(&mut log, "\"prompt 1000", "\0\0\0\0\0\0\0\0\0\0\0\0");
    fs::write(store.log_path(id), log).unwrap();

    let mut anew = read(&store, id, CUT);
    let whole = anew.reload().unwrap();
    let mut pages = kept(&store, id);
    pages.read_on(END).unwrap();
    assert!(pages.from_file, "nothing tells of it yet");
    pages.compare(&whole, usize::MAX).unwrap();
    assert!(!pages.from_file, "it was read again");
    assert_same(&saved(&pages), &saved(&anew), || "damaged".to_string());
}

/// What a crash leaves of an index that is written, however much that is, is
/// not taken for one, and is written over.
#[test]
fn a_crash_while_an_index_is_written_leaves_the_one_before() {
    let _still = ThreadFixture::install(chrono::Local::now());
    let store = Store::open(scratch("kept-crash")).unwrap();
    let id = World::write(&store, 6, 8);
    keep(&store, id);
    let index = fs::read(index_of(&store, id)).unwrap();
    let unnamed = index_of(&store, id).with_extension("index.tmp");
    for part in 0..=16 {
        fs::write(&unnamed, &index[..index.len() * part / 16]).unwrap();
        let mut pages = kept(&store, id);
        pages.read_on(END).unwrap();
        assert!(pages.from_file, "{part} sixteenths were written");
    }
    fs::remove_file(index_of(&store, id)).unwrap();
    keep(&store, id);
    assert!(fs::read(index_of(&store, id)).unwrap() == index);
    assert!(!unnamed.exists());
}

/// A line that waits for the disk may yet be refused, and say nothing there.
#[test]
fn an_index_covers_no_line_that_is_still_to_be_written() {
    let store = Store::open(scratch("kept-unwritten")).unwrap();
    let binding = WorkspaceBinding::Main { checkout: "/fixture/repo".into() };
    let (id, mut writer) = store.create(Provider::Claude, None, binding).unwrap();
    writer.stick(true);
    writer.record_prompt("not there yet");
    let mut pages = store.log_pages_cut(id, &writer, CUT).kept(&store.log_path(id), 1);
    pages.save_to(writer.end());
    assert!(!index_of(&store, id).exists());
    writer.stick(false);
    writer.record_prompt("there");
    writer.write_fully().unwrap();
    pages.save_to(writer.end());
    assert!(index_of(&store, id).exists());
}

/// The index of one log, cut anywhere, is the bytes it always was, or the fold
/// has another number (`FOLD`). Where this fails, the number goes up by one and
/// both are written down here: an index that an earlier Ferrite left must not
/// be taken for one of this fold.
#[test]
fn the_fold_has_its_number() {
    let at = chrono::DateTime::from_timestamp(1_800_000_000, 0).unwrap();
    let _still = ThreadFixture::install(at.into());
    // Six made-up Threads, one after another, with every kind of line.
    let log = include_str!("../../../tests/fixtures/folded.jsonl").replace('\r', "");
    let store = Store::open(scratch("kept-fold")).unwrap();
    let id = ThreadId::new(5);
    let mut indexes = Vec::new();
    for piece in [1, 2_000] {
        plant(store.dir(), 5, &log);
        let mut pages = LogPages::of(store.log_file(id), Weak::new(), Cuts { page: 1, piece });
        let ends = log.split_inclusive('\n').skip(1).scan(Place::FIRST.offset(), |end, line| {
            *end += line.len() as u64;
            Some(*end)
        });
        for end in ends.collect::<Vec<_>>().into_iter().rev().step_by(25).rev() {
            pages.read_on(Place::at(end)).unwrap();
            indexes.push(saved(&pages));
        }
    }
    let indexes: Vec<_> = indexes.iter().map(String::as_bytes).collect();
    assert_eq!((FOLD, hash(&indexes).as_str()), (1, "1c92ea027713a0bce866906d275d33cc4f1b3f970afb6dba295d5a1f7eb95f4f"));
}
