//! How many tasks wait for a core on Windows, over the last minute. The
//! system counts them but keeps no average, and `sysinfo` 0.31 asks for its
//! counter by a name Windows does not have, so its own is always 0.

use std::collections::VecDeque;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use windows_sys::core::w;
use windows_sys::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue,
    PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
};

const SAMPLE_EVERY: Duration = Duration::from_secs(5);
/// The samples of one minute.
const MINUTE: usize = 12;

/// The last minute's samples, taken on a thread that ends with this.
pub(super) struct Queue(Arc<Mutex<Samples>>);

#[derive(Default)]
struct Samples(VecDeque<f64>);

impl Queue {
    pub fn watch() -> Self {
        let samples = Arc::<Mutex<Samples>>::default();
        let kept = Arc::downgrade(&samples);
        std::thread::spawn(move || {
            let Some(counter) = Counter::open() else {
                ferrite_core::log!("server: Windows does not say its processor queue");
                return;
            };
            while let Some(samples) = kept.upgrade() {
                if let Some(waiting) = counter.read() {
                    samples.lock().unwrap().hear(waiting);
                }
                drop(samples);
                std::thread::sleep(SAMPLE_EVERY);
            }
        });
        Self(samples)
    }

    /// None until there is a minute of it.
    pub fn last_minute(&self) -> Option<f64> {
        self.0.lock().unwrap().mean()
    }
}

impl Samples {
    fn hear(&mut self, waiting: f64) {
        if self.0.len() == MINUTE {
            self.0.pop_front();
        }
        self.0.push_back(waiting);
    }

    fn mean(&self) -> Option<f64> {
        (self.0.len() == MINUTE).then(|| self.0.iter().sum::<f64>() / MINUTE as f64)
    }
}

struct Counter {
    query: PDH_HQUERY,
    waiting: PDH_HCOUNTER,
}

impl Counter {
    fn open() -> Option<Self> {
        let mut counter = Self {
            query: null_mut(),
            waiting: null_mut(),
        };
        // SAFETY: live handles to write to, and a NUL-terminated name.
        // `counter` closes the query if the name is refused.
        unsafe {
            if PdhOpenQueryW(null_mut(), 0, &mut counter.query) != 0 {
                return None;
            }
            let name = w!("\\System\\Processor Queue Length");
            let refused = PdhAddEnglishCounterW(counter.query, name, 0, &mut counter.waiting) != 0;
            (!refused).then_some(counter)
        }
    }

    fn read(&self) -> Option<f64> {
        let mut value = PDH_FMT_COUNTERVALUE::default();
        // SAFETY: an open query, its counter and a live value; the value is
        // a double, as asked, once both calls succeed.
        unsafe {
            (PdhCollectQueryData(self.query) == 0
                && PdhGetFormattedCounterValue(
                    self.waiting,
                    PDH_FMT_DOUBLE,
                    null_mut(),
                    &mut value,
                ) == 0)
                .then(|| value.Anonymous.doubleValue)
        }
    }
}

impl Drop for Counter {
    fn drop(&mut self) {
        if !self.query.is_null() {
            // SAFETY: opened by `open`, closed once.
            unsafe { PdhCloseQuery(self.query) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Nothing is said of a minute not yet heard; then it is that minute's.
    #[test]
    fn a_queue_is_known_once_a_minute_of_it_is_heard() {
        let mut samples = Samples::default();
        for _ in 1..MINUTE {
            samples.hear(8.);
        }
        assert_eq!(samples.mean(), None);
        samples.hear(8.);
        assert_eq!(samples.mean(), Some(8.));
        for _ in 0..MINUTE {
            samples.hear(2.);
        }
        assert_eq!(samples.mean(), Some(2.));
    }

    #[test]
    fn windows_says_its_queue() {
        let counter = Counter::open().expect("Windows has the counter");
        assert!(counter.read().is_some_and(|waiting| waiting >= 0.));
    }
}
