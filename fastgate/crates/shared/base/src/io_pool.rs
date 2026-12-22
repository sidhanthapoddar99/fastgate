//! Bounded foreground waits for filesystem calls that can stall inside the kernel.

use std::io;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Instant;

pub type Work = Box<dyn FnOnce() + Send>;
type Workers = mpsc::SyncSender<Work>;
pub const WORKER_THREADS: usize = 2;
pub const WORKER_BACKLOG: usize = 32;
/// How often [`IoPool::run_unless`] looks whether its caller stopped, while an answer is late.
pub const STOP_LOOK: std::time::Duration = std::time::Duration::from_millis(50);

/// Each pool limits the work and blocked threads it can leave outstanding. A call already in
/// the kernel may finish after its caller leaves. Expired queued work is discarded.
pub struct IoPool {
    name: &'static str,
    workers: OnceLock<io::Result<Workers>>,
}

impl IoPool {
    pub const fn new(name: &'static str) -> Self {
        Self {
            name,
            workers: OnceLock::new(),
        }
    }

    pub fn run<T: Send + 'static>(
        &self,
        deadline: Instant,
        work: impl FnOnce() -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let receive = self.submit(deadline, work)?;
        let result = receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| elapsed())?;
        check_time(deadline)?;
        result
    }

    /// Like [`Self::run`], but the wait ends with `Interrupted` soon after `stopped` says so, so a
    /// slow call never holds up a stop of the program. A flag has no event to wait for, so it is
    /// looked at every [`STOP_LOOK`] while the answer has not come.
    pub fn run_unless<T: Send + 'static>(
        &self,
        deadline: Instant,
        stopped: &dyn Fn() -> bool,
        work: impl FnOnce() -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        if stopped() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let receive = self.submit(deadline, work)?;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match receive.recv_timeout(left.min(STOP_LOOK)) {
                Ok(result) => {
                    check_time(deadline)?;
                    return result;
                }
                Err(mpsc::RecvTimeoutError::Timeout) if stopped() => {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Err(mpsc::RecvTimeoutError::Timeout) if !left.is_zero() => {}
                Err(_) => return Err(elapsed()),
            }
        }
    }

    /// Puts `work` on a worker, which runs it only while `deadline` has not passed, and gives the
    /// channel its answer comes on.
    fn submit<T: Send + 'static>(
        &self,
        deadline: Instant,
        work: impl FnOnce() -> io::Result<T> + Send + 'static,
    ) -> io::Result<mpsc::Receiver<io::Result<T>>> {
        check_time(deadline)?;
        let (send, receive) = mpsc::sync_channel(1);
        let task = Box::new(move || {
            if Instant::now() < deadline {
                let _ = send.send(work());
            }
        });
        self.workers()?
            .try_send(task)
            .map_err(|e| io::Error::other(format!("{} workers unavailable: {e}", self.name)))?;
        Ok(receive)
    }

    fn workers(&self) -> io::Result<&Workers> {
        self.workers
            .get_or_init(|| start_workers(self.name, || {}))
            .as_ref()
            .map_err(|e| io::Error::other(format!("{} workers could not start: {e}", self.name)))
    }
}

pub fn check_time(deadline: Instant) -> io::Result<()> {
    if Instant::now() >= deadline {
        Err(elapsed())
    } else {
        Ok(())
    }
}

fn elapsed() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "filesystem deadline elapsed")
}

/// Start a bounded worker channel. Notify the submitter when a worker frees a slot.
pub fn start_workers(
    name: &str,
    on_dequeue: impl Fn() + Send + Sync + 'static,
) -> io::Result<mpsc::SyncSender<Work>> {
    let (send, receive) = mpsc::sync_channel::<Work>(WORKER_BACKLOG);
    let receive = Arc::new(Mutex::new(receive));
    let on_dequeue = Arc::new(on_dequeue);
    for _ in 0..WORKER_THREADS {
        let receive = Arc::clone(&receive);
        let on_dequeue = Arc::clone(&on_dequeue);
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                loop {
                    let next = receive.lock().ok().and_then(|rx| rx.recv().ok());
                    let Some(job) = next else { return };
                    on_dequeue();
                    job();
                }
            })?;
    }
    Ok(send)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    /// A stop ends the wait for a call that never answers, and a call that answers is not stopped.
    #[test]
    fn a_stop_ends_the_wait_for_a_late_answer() {
        static POOL: IoPool = IoPool::new("fastgate-test-stop");
        static STOPPED: AtomicBool = AtomicBool::new(false);
        let (entered, inside) = mpsc::channel();
        let (release, held) = mpsc::channel::<()>();
        let stopper = std::thread::spawn(move || {
            inside.recv().unwrap();
            STOPPED.store(true, Ordering::SeqCst);
        });
        let deadline = Instant::now() + Duration::from_secs(60);
        let held = Mutex::new(held);
        let answer = POOL.run_unless(deadline, &|| STOPPED.load(Ordering::SeqCst), move || {
            entered.send(()).unwrap();
            held.lock().unwrap().recv().unwrap();
            Ok(())
        });
        assert_eq!(answer.unwrap_err().kind(), io::ErrorKind::Interrupted);
        release.send(()).unwrap();
        stopper.join().unwrap();
        let answer = POOL.run_unless(deadline, &|| false, || Ok(5));
        assert_eq!(answer.unwrap(), 5);
        let stopped = POOL.run_unless(deadline, &|| true, || Ok(5));
        assert_eq!(stopped.unwrap_err().kind(), io::ErrorKind::Interrupted);
    }
}
