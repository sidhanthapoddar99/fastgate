//! Keep the service under the same capture supervisor until its borrower retires.
use crate::machine::WorkCheck;
use fastgate_exec::process::capture::{ObservedExit, ObservedRun, Retired, Session};
use std::{
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Instant,
};

pub(super) struct Server {
    stopping: Arc<AtomicBool>,
    until: Instant,
    thread: Option<JoinHandle<ObservedRun>>,
}

impl Server {
    pub(super) fn start(
        capture: Arc<Session>,
        command: Command,
        check: WorkCheck,
        until: Instant,
    ) -> Result<Self, String> {
        let stopping = Arc::new(AtomicBool::new(false));
        let requested = stopping.clone();
        let (notify, started) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("resource-server".into())
            .spawn(move || {
                let mut notify = Some(notify);
                capture.run_redirected_observed(
                    &command,
                    until.saturating_duration_since(Instant::now()),
                    None,
                    &*check,
                    &mut |pid| {
                        if pid.is_some()
                            && let Some(sender) = notify.take()
                        {
                            let _ = sender.send(());
                        }
                        requested.load(Ordering::Acquire) || Instant::now() >= until
                    },
                )
            })
            .map_err(|_| "cannot supervise background resource")?;
        let server = Self {
            stopping,
            until,
            thread: Some(thread),
        };
        started
            .recv_timeout(until.saturating_duration_since(Instant::now()))
            .map_err(|_| "resource exited before startup")?;
        Ok(server)
    }

    pub(super) fn ended(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub(super) fn close(&mut self) -> Result<(), String> {
        let expired = Instant::now() >= self.until;
        self.stopping.store(true, Ordering::Release);
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        let result = thread.join().map_err(|_| "resource supervisor failed")?;
        if expired && result.retired == Retired::Proved {
            return Err("resource deadline expired before the test retired".into());
        }
        if result.retired != Retired::Proved || !matches!(result.exit, Ok(ObservedExit::Stopped)) {
            return Err("background resource exited early or could not retire".into());
        }
        Ok(())
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn expiry_before_borrower_retirement_is_not_an_owner_stop() {
    use std::time::Duration;
    let capture = Arc::new(Session::new().unwrap());
    let mut child = Command::new("python3");
    child.args(["-c", "import signal; signal.pause()"]);
    let until = Instant::now() + Duration::from_secs(1);
    let mut server = Server::start(capture, child, Arc::new(|_, _, go| go()), until).unwrap();
    let (_send, wait) = mpsc::channel::<()>();
    let _ = wait.recv_timeout(until.saturating_duration_since(Instant::now()));
    assert!(server.close().is_err());
}
