//! Bounded foreground waits for filesystem calls that can stall inside the kernel.

use std::io;
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::Instant;

type Work = Box<dyn FnOnce() + Send>;
type Workers = mpsc::SyncSender<Work>;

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
        let result = receive
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| elapsed())?;
        check_time(deadline)?;
        result
    }

    fn workers(&self) -> io::Result<&Workers> {
        self.workers
            .get_or_init(|| start(self.name))
            .as_ref()
            .map_err(|e| io::Error::other(format!("{} workers could not start: {e}", self.name)))
    }
}

pub(crate) fn check_time(deadline: Instant) -> io::Result<()> {
    if Instant::now() >= deadline {
        Err(elapsed())
    } else {
        Ok(())
    }
}

fn elapsed() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "filesystem deadline elapsed")
}

fn start(name: &str) -> io::Result<Workers> {
    let (send, receive) = mpsc::sync_channel::<Work>(32);
    let receive = Arc::new(Mutex::new(receive));
    for _ in 0..2 {
        let receive = Arc::clone(&receive);
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                loop {
                    let next = receive.lock().ok().and_then(|rx| rx.recv().ok());
                    let Some(job) = next else { return };
                    job();
                }
            })?;
    }
    Ok(send)
}
