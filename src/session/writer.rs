//! One background thread for the database writes that must land in order (cache snapshot,
//! search archive, purges, removing a server): jobs run one after another, in the order they were
//! queued, so an older write can never land after a newer one or after a purge.

use std::sync::mpsc;
use std::time::Duration;

pub type Job = Box<dyn FnOnce() + Send + 'static>;

#[derive(Clone)]
pub struct Writer {
    tx: mpsc::Sender<Job>,
}

impl Writer {
    pub fn new() -> Self {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("db-writer".into())
            .spawn(move || {
                for job in rx {
                    // One failing write must not end all later ones.
                    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).is_err() {
                        log::error!("db writer: a write panicked");
                    }
                }
            })
            .expect("db writer thread");
        Writer { tx }
    }

    /// Queues `job` behind the writes already queued.
    pub fn submit(&self, job: Job) {
        if self.tx.send(job).is_err() {
            log::warn!("db writer stopped; a write was dropped");
        }
    }

    /// Queues `job` and waits (at most `timeout`) until it and everything before it ran: used
    /// when quitting or signing out.
    pub fn submit_and_wait(&self, job: Job, timeout: Duration) {
        let (done_tx, done_rx) = mpsc::channel::<()>();
        self.submit(Box::new(move || {
            job();
            let _ = done_tx.send(());
        }));
        if done_rx.recv_timeout(timeout).is_err() {
            log::warn!("db writer: a write didn't finish within {} ms", timeout.as_millis());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn jobs_run_in_order_and_wait_covers_earlier_ones() {
        let w = Writer::new();
        let log = Arc::new(Mutex::new(Vec::new()));
        for i in 0..20 {
            let log = log.clone();
            w.submit(Box::new(move || {
                // Earlier jobs being slower must not let later ones overtake them.
                std::thread::sleep(Duration::from_millis((20 - i) as u64 / 4));
                log.lock().unwrap().push(i);
            }));
        }
        let l2 = log.clone();
        w.submit_and_wait(Box::new(move || l2.lock().unwrap().push(99)), Duration::from_secs(5));
        let got = log.lock().unwrap().clone();
        let mut want: Vec<i32> = (0..20).collect();
        want.push(99);
        assert_eq!(got, want);
    }
}
