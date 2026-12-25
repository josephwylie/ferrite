//! How many files this Server may hold open: macOS allows a process 256
//! unless it asks for more, and each Thread at work uses several.

/// `OPEN_MAX` of macOS, the most its `setrlimit` says to ask for.
const ENOUGH: libc::rlim_t = 10_240;

/// Ask for as many as the system lets this process have, up to [`ENOUGH`].
/// What it starts may have as many.
pub(super) fn raise() {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: it writes to `limit`, which outlives the call.
    let mut done = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) } == 0;
    let wanted = limit.rlim_max.min(ENOUGH);
    if done && limit.rlim_cur < wanted {
        limit.rlim_cur = wanted;
        // SAFETY: it reads `limit`, which outlives the call.
        done = unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) } == 0;
    }
    if !done {
        let error = std::io::Error::last_os_error();
        ferrite_core::log!("server: it may hold only as many files open as it was started with: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limit() -> libc::rlimit {
        let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        // SAFETY: it writes to `limit`, which outlives the call.
        assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) }, 0);
        limit
    }

    #[test]
    fn a_server_may_hold_more_files_open_than_it_was_started_with() {
        let few = libc::rlimit { rlim_cur: 256, ..limit() };
        // SAFETY: it reads `few`, which outlives the call.
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &few) }, 0);
        raise();
        assert_eq!(limit().rlim_cur, few.rlim_max.min(ENOUGH));
        raise();
        assert_eq!(limit().rlim_max, few.rlim_max);
    }
}
