//! Keeps read-only audit probes off their caller's deadline, with a bounded worker pool.

use std::{
    io,
    sync::{Arc, Mutex, OnceLock, mpsc},
    thread,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(2);
type Job = Box<dyn FnOnce() + Send>;
type Pool = mpsc::SyncSender<Job>;

pub fn deadline(caller: Option<Instant>) -> Instant {
    let limit = Instant::now() + LIMIT;
    caller.map_or(limit, |caller| caller.min(limit))
}

pub fn remaining(until: Instant) -> io::Result<Duration> {
    let remaining = until.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err(io::ErrorKind::TimedOut.into())
    } else {
        Ok(remaining)
    }
}

pub fn within<T: Send + 'static>(
    until: Instant,
    read: impl FnOnce() -> T + Send + 'static,
) -> io::Result<T> {
    remaining(until)?;
    let (send, receive) = mpsc::sync_channel(1);
    let job = Box::new(move || {
        if Instant::now() < until {
            let _ = send.send(read());
        }
    });
    pool()?
        .try_send(job)
        .map_err(|_| io::Error::other("audit probe workers are busy"))?;
    let value = receive
        .recv_timeout(remaining(until)?)
        .map_err(|error| match error {
            mpsc::RecvTimeoutError::Timeout => io::Error::from(io::ErrorKind::TimedOut),
            mpsc::RecvTimeoutError::Disconnected if Instant::now() >= until => {
                io::ErrorKind::TimedOut.into()
            }
            mpsc::RecvTimeoutError::Disconnected => io::Error::other("audit probe worker stopped"),
        })?;
    remaining(until)?;
    Ok(value)
}

fn pool() -> io::Result<&'static Pool> {
    static POOL: OnceLock<io::Result<Pool>> = OnceLock::new();
    POOL.get_or_init(|| {
        let (send, receive) = mpsc::sync_channel::<Job>(16);
        let receive = Arc::new(Mutex::new(receive));
        for _ in 0..4 {
            let receive = Arc::clone(&receive);
            thread::Builder::new()
                .name("fast-gate audit probe".into())
                .spawn(move || {
                    while let Some(read) = next(&receive) {
                        read();
                    }
                })?;
        }
        Ok(send)
    })
    .as_ref()
    .map_err(|e| io::Error::other(format!("could not start audit probe workers: {e}")))
}

fn next(receive: &Mutex<mpsc::Receiver<Job>>) -> Option<Job> {
    receive.lock().ok()?.recv().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stalled_provider_leaves_other_views_available() {
        let (ready, started) = mpsc::sync_channel(1);
        let (release, blocked) = mpsc::sync_channel(0);
        let caller = thread::spawn(move || {
            within(Instant::now() + Duration::from_secs(1), move || {
                let _ = ready.send(());
                let _ = blocked.recv();
            })
        });
        started.recv_timeout(Duration::from_secs(5)).unwrap();
        let healthy = within(Instant::now() + Duration::from_secs(5), || "healthy grant");
        assert_eq!(healthy.unwrap(), "healthy grant");
        assert_eq!(
            caller.join().unwrap().unwrap_err().kind(),
            io::ErrorKind::TimedOut
        );
        release.send(()).unwrap();
    }
}
