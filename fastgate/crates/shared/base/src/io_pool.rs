//! Bounded foreground waits for filesystem calls that can stall inside the kernel.

use std::io;
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, mpsc};
use std::time::Instant;

pub type Work = Box<dyn FnOnce() + Send>;
type Workers = mpsc::SyncSender<Work>;
pub const WORKER_THREADS: usize = 2;
pub const WORKER_BACKLOG: usize = 32;
/// How often [`IoPool::run_unless`] looks whether its caller stopped, while an answer is late.
pub const STOP_LOOK: std::time::Duration = std::time::Duration::from_millis(50);

/// Each pool limits the work and blocked threads it can leave outstanding. A caller that finds no
/// room waits for it until its deadline, because many short calls at once are no fault. A call
/// already in the kernel may finish after its caller leaves. Expired queued work is discarded.
pub struct IoPool {
    name: &'static str,
    workers: OnceLock<io::Result<Pool>>,
}

struct Pool {
    send: Workers,
    room: Arc<Room>,
}

/// Tells a caller that a worker took a piece of work, so the next one fits.
#[derive(Default)]
struct Room {
    lock: Mutex<()>,
    freed: Condvar,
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
        let receive = self.submit(deadline, None, work)?;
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
        let receive = self.submit(deadline, Some(stopped), work)?;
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

    /// Puts `work` on a worker if there is room now, and says whether there was. It never waits.
    pub fn offer(&self, work: Work) -> io::Result<bool> {
        Ok(self.workers()?.send.try_send(work).is_ok())
    }

    /// Puts `work` on a worker, which runs it only while `deadline` has not passed, and gives the
    /// channel its answer comes on.
    fn submit<T: Send + 'static>(
        &self,
        deadline: Instant,
        stopped: Option<&dyn Fn() -> bool>,
        work: impl FnOnce() -> io::Result<T> + Send + 'static,
    ) -> io::Result<mpsc::Receiver<io::Result<T>>> {
        check_time(deadline)?;
        let (send, receive) = mpsc::sync_channel(1);
        let task = Box::new(move || {
            if Instant::now() < deadline {
                let _ = send.send(work());
            }
        });
        self.hand_over(deadline, stopped, task)?;
        Ok(receive)
    }

    /// Gives `task` to the workers as soon as there is room. A worker tells of room under the same
    /// lock that is held while the room is tried, so no word of it is missed.
    fn hand_over(
        &self,
        deadline: Instant,
        stopped: Option<&dyn Fn() -> bool>,
        mut task: Work,
    ) -> io::Result<()> {
        let Pool { send, room } = self.workers()?;
        let mut held = room.lock.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            task = match send.try_send(task) {
                Ok(()) => return Ok(()),
                Err(mpsc::TrySendError::Full(task)) => task,
                Err(gone) => {
                    let why = format!("{} workers unavailable: {gone}", self.name);
                    return Err(io::Error::other(why));
                }
            };
            check_time(deadline)?;
            let left = deadline.saturating_duration_since(Instant::now());
            let wait = match stopped {
                Some(stopped) if stopped() => return Err(io::ErrorKind::Interrupted.into()),
                Some(_) => left.min(STOP_LOOK),
                None => left,
            };
            let woken = room.freed.wait_timeout(held, wait);
            held = woken.unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn workers(&self) -> io::Result<&Pool> {
        self.workers
            .get_or_init(|| {
                let room = Arc::new(Room::default());
                let freed = Arc::clone(&room);
                let send = start_workers(self.name, move || {
                    let _held = freed.lock.lock().unwrap_or_else(PoisonError::into_inner);
                    freed.freed.notify_one();
                })?;
                Ok(Pool { send, room })
            })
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

    /// More callers at once than the pool holds all get their answer, and one whose time is over
    /// while there is no room is told so.
    #[test]
    fn a_full_pool_makes_a_caller_wait() {
        static POOL: IoPool = IoPool::new("fastgate-test-full");
        let deadline = Instant::now() + Duration::from_secs(60);
        let (release, held) = mpsc::channel::<()>();
        let held = Arc::new(Mutex::new(held));
        std::thread::scope(|scope| {
            let calls: Vec<_> = (0..4 * (WORKER_BACKLOG + WORKER_THREADS))
                .map(|n| {
                    let held = Arc::clone(&held);
                    scope.spawn(move || {
                        POOL.run(deadline, move || {
                            let _ = held.lock().unwrap().recv();
                            Ok(n)
                        })
                    })
                })
                .collect();
            let late = loop {
                let soon = Instant::now() + Duration::from_millis(20);
                let late = POOL.run(soon, || Ok(0)).unwrap_err();
                let waiting = calls.iter().all(|call| !call.is_finished());
                assert!(waiting, "a call that found no room failed");
                if late.kind() == io::ErrorKind::TimedOut {
                    break late;
                }
            };
            assert_eq!(late.kind(), io::ErrorKind::TimedOut);
            drop(release);
            for (n, call) in calls.into_iter().enumerate() {
                assert_eq!(call.join().unwrap().unwrap(), n);
            }
        });
    }
}
