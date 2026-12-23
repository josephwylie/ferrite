//! What a failed check's log says, for the Thread's agent to fix it.

use std::path::Path;

/// The most of a log an agent is sent: its end, where the failure is.
const MOST: usize = 16_000;

/// The end of the log of the check whose run `url` opens, read by `gh`
/// from `checkout`.
pub fn failed_log(checkout: &Path, url: &str) -> Result<String, String> {
    let log = ferrite_reviewr::forge::failed_log(checkout, url)?;
    match log.trim() {
        "" => Err("Its log is empty.".into()),
        log => Ok(end_of(log).to_string()),
    }
}

/// The last whole lines of `log` within `MOST`.
fn end_of(log: &str) -> &str {
    if log.len() <= MOST {
        return log;
    }
    let mut from = log.len() - MOST;
    while !log.is_char_boundary(from) {
        from += 1;
    }
    let end = &log[from..];
    end.split_once('\n').map_or(end, |(_, lines)| lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_log_keeps_its_last_whole_lines() {
        assert_eq!(end_of("one\ntwo"), "one\ntwo");
        let log = format!("{}\nerror: \u{e9}", "\u{e9} line\n".repeat(4_000));
        let end = end_of(&log);
        assert!(end.len() <= MOST && end.ends_with("error: \u{e9}"));
        assert!(end.starts_with("\u{e9} line\n"));
    }
}
