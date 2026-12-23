//! A Thread that is still starting, and what it heard before it had its log.

use super::*;
use crate::store::compat_tests::scratch;

/// A line that could not be written is still the log's next, and so are those
/// after it.
#[test]
fn a_log_that_takes_no_line_yet_says_all_its_thread_heard_once_it_does() {
    let dir = scratch("start");
    let store = Store::open(&dir).unwrap();
    let binding = WorkspaceBinding::Main {
        checkout: "/fixture/repo".into(),
    };
    let (id, mut writer) = store.create(Provider::Claude, None, binding).unwrap();
    let mut start = Start::new(Instant::now(), store.activity_limits(), &dir.join("start"));
    let texts = ["one", "two", "three"];
    for text in texts {
        start.take(ActivityInput::Replay(Input::Prompt(text.into())));
    }

    writer.stick(true);
    assert!(start.settle(&mut writer).is_err());
    writer.stick(false);
    writer.flush().unwrap();

    let log = std::fs::read_to_string(dir.join(id.to_string()).join("log.jsonl")).unwrap();
    for text in texts {
        assert_eq!(log.matches(text).count(), 1, "{text} in {log}");
    }
    let places: Vec<_> = start.activity.applied.iter().filter_map(Heard::place).collect();
    assert_eq!(places.len(), texts.len());
    assert!(places.is_sorted(), "each is told by its line: {places:?}");
}
