//! Keeps read-only probes off their caller's thread, on a few workers of their own.

use std::{
    io,
    sync::{Arc, Mutex, OnceLock, mpsc},
    thread,
    time::{Duration, Instant},
};

type Job = Box<dyn FnOnce() + Send>;

/// The workers, and when one of them last had an answer from the file system.
struct Pool {
    jobs: mpsc::Sender<Job>,
    answered: Arc<Mutex<Instant>>,
}

/// Why [`each`] ended before every item had passed.
#[derive(Debug)]
pub(crate) enum Ended {
    /// What the look at an item refused it for.
    Refused(String),
    /// The look at this item had no answer in its time. `None` when no worker came to the first.
    Silent(Option<usize>),
    /// The workers could not take the work.
    Unavailable(io::Error),
}

enum Step {
    Look(usize),
    Done(Result<(), String>),
}

pub(crate) fn remaining(until: Instant) -> io::Result<Duration> {
    let remaining = until.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err(io::ErrorKind::TimedOut.into())
    } else {
        Ok(remaining)
    }
}

/// Looks at each of `items` in turn on a worker, until one is refused. A look may take `limit`,
/// and the list as long as its looks have answers: only a file system that does not answer ends
/// the wait, never a long list or a busy machine. Work behind others' looks waits while those have
/// answers.
pub(crate) fn each<T: Send + Sync + 'static>(
    items: &Arc<Vec<T>>,
    limit: Duration,
    look: impl Fn(&T, Instant) -> Result<(), String> + Send + 'static,
) -> Result<(), Ended> {
    pool().map_err(Ended::Unavailable)?.each(items, limit, look)
}

impl Pool {
    fn start() -> io::Result<Self> {
        let (jobs, receive) = mpsc::channel::<Job>();
        let receive = Arc::new(Mutex::new(receive));
        for _ in 0..4 {
            let receive = Arc::clone(&receive);
            thread::Builder::new()
                .name("fastgate read probe".into())
                .spawn(move || {
                    while let Some(read) = next(&receive) {
                        read();
                    }
                })?;
        }
        Ok(Self {
            jobs,
            answered: Arc::new(Mutex::new(Instant::now())),
        })
    }

    fn each<T: Send + Sync + 'static>(
        &self,
        items: &Arc<Vec<T>>,
        limit: Duration,
        look: impl Fn(&T, Instant) -> Result<(), String> + Send + 'static,
    ) -> Result<(), Ended> {
        let (send, steps) = mpsc::channel();
        let (items, answered) = (Arc::clone(items), Arc::clone(&self.answered));
        let job = Box::new(move || {
            for (index, item) in items.iter().enumerate() {
                // A caller that left wants no more looks.
                if send.send(Step::Look(index)).is_err() {
                    return;
                }
                let seen = look(item, Instant::now() + limit);
                *lock(&answered) = Instant::now();
                if seen.is_err() {
                    let _ = send.send(Step::Done(seen));
                    return;
                }
            }
            let _ = send.send(Step::Done(Ok(())));
        });
        let stopped = || Ended::Unavailable(io::Error::other("read probe worker stopped"));
        self.jobs.send(job).map_err(|_| stopped())?;
        let mut at = None;
        let mut until = Instant::now() + limit;
        loop {
            match steps.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(Step::Look(index)) => {
                    at = Some(index);
                    until = Instant::now() + limit;
                }
                Ok(Step::Done(seen)) => return seen.map_err(Ended::Refused),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(stopped()),
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // No worker took this list yet. It waits on while the looks before it answer.
                    let others = *lock(&self.answered) + limit;
                    if at.is_some() || others <= Instant::now() {
                        return Err(Ended::Silent(at));
                    }
                    until = others;
                }
            }
        }
    }
}

fn lock<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn pool() -> io::Result<&'static Pool> {
    static POOL: OnceLock<io::Result<Pool>> = OnceLock::new();
    POOL.get_or_init(Pool::start)
        .as_ref()
        .map_err(|e| io::Error::other(format!("could not start read probe workers: {e}")))
}

fn next(receive: &Mutex<mpsc::Receiver<Job>>) -> Option<Job> {
    receive.lock().ok()?.recv().ok()
}

#[cfg(test)]
mod tests;
