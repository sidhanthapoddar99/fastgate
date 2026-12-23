//! Keep the service under the same capture supervisor until its borrower retires.
use super::fault::{self, ResourceFault, Stream};
use crate::machine::WorkCheck;
use crate::process::redact::Redactor;
use fastgate_base::process::{ExitWaiter, Identity};
use fastgate_exec::isolation::killed_for_memory;
use fastgate_exec::process::capture::{Failed, ObservedExit, ObservedRun, Retired, Session};
use std::{
    process::Command,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::Instant,
};

pub(super) struct Server {
    pub(super) ended: Arc<AtomicBool>,
    stopping: Arc<AtomicBool>,
    uncertain: Arc<AtomicBool>,
    exit: Option<ExitWaiter>,
    until: Instant,
    thread: Option<JoinHandle<ObservedRun>>,
    /// Where its command stands, what it prints, and the secrets among that.
    source: String,
    /// The reason when the kernel killed it for memory.
    kill: Arc<OnceLock<String>>,
    output: Stream,
    secrets: Redactor,
}

impl Server {
    pub(super) fn start(
        capture: Arc<Session>,
        command: Command,
        check: WorkCheck,
        until: Instant,
        uncertain: Arc<AtomicBool>,
        shared: bool,
        (name, source): (&str, String),
    ) -> Result<Self, ResourceFault> {
        let secrets = fault::secrets(&command);
        let (output, sink) = Stream::open()?;
        let stopping = Arc::new(AtomicBool::new(false));
        let requested = stopping.clone();
        let ended = Arc::new(AtomicBool::new(false));
        let done = ended.clone();
        let kill = Arc::new(OnceLock::new());
        let (found, reason) = (kill.clone(), fault::killed(name, &command));
        let (notify, started) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("resource-server".into())
            .spawn(move || {
                let mut notify = Some(notify);
                let mut retained = None;
                let result = capture.run_redirected_observed(
                    &command,
                    until.saturating_duration_since(Instant::now()),
                    sink,
                    &*check,
                    &mut |pid| {
                        if let Some(pid) = pid
                            && let Some(sender) = notify.take()
                        {
                            let wait = Identity::of(pid).ok().flatten().and_then(|id| {
                                if shared {
                                    retained = Some(capture.retain_server(&id)?);
                                }
                                ExitWaiter::new(&id).ok()
                            });
                            let _ = sender.send(wait);
                        }
                        requested.load(Ordering::Acquire) || Instant::now() >= until
                    },
                );
                if let Err(Failed::Incomplete(why)) = &result.exit
                    && killed_for_memory(why)
                {
                    let _ = found.set(reason);
                }
                done.store(true, Ordering::Release);
                result
            })
            .map_err(|_| "cannot supervise background resource")?;
        let mut server = Self {
            ended,
            stopping,
            uncertain,
            exit: None,
            until,
            thread: Some(thread),
            source,
            kill,
            output,
            secrets,
        };
        server.exit = started
            .recv_timeout(until.saturating_duration_since(Instant::now()))
            .ok()
            .flatten();
        if server.exit.is_none() {
            let live = server.request_stop();
            server.join(Instant::now(), live)?;
        }
        Ok(server)
    }

    /// Why nothing is served any more: the server ended by itself. Its supervisor holds the output
    /// open until the whole tree is gone, so ask only once that has ended.
    pub(super) fn fault(&self) -> ResourceFault {
        let early = || format!("the background resource at {} exited early", self.source);
        let why = self.kill.get().cloned().unwrap_or_else(early);
        ResourceFault::new(why, self.output.last(&self.secrets))
    }

    pub(super) fn ended(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    pub(super) fn request_stop(&self) -> bool {
        // A pending exit notification can race the stop request. Check
        // the pinned workload itself before crediting an owner stop.
        let live = self
            .exit
            .as_ref()
            .is_some_and(|exit| matches!(exit.wait(Instant::now()), Ok(false)));
        self.stopping.store(true, Ordering::Release);
        live
    }

    /// Waits for the server's end, which is a fault unless the owner's stop found it `live`.
    pub(super) fn join(&mut self, retired_at: Instant, live: bool) -> Result<(), ResourceFault> {
        let expired = retired_at >= self.until;
        let Some(thread) = self.thread.take() else {
            return Ok(());
        };
        let joined = thread.join();
        if !matches!(&joined, Ok(result) if result.retired == Retired::Proved) {
            self.uncertain.store(true, Ordering::Release);
        }
        let result = joined.map_err(|_| "resource supervisor failed")?;
        if result.retired != Retired::Proved {
            let why = format!(
                "the background resource at {} could not retire",
                self.source
            );
            return Err(ResourceFault::new(why, self.output.last(&self.secrets)));
        }
        if expired {
            return Err("resource deadline expired before the test retired".into());
        }
        if !live || !matches!(result.exit, Ok(ObservedExit::Stopped)) {
            return Err(self.fault());
        }
        Ok(())
    }
}

impl super::Workers {
    pub(super) fn stop_servers(&mut self) -> Vec<ResourceFault> {
        let retired_at = Instant::now();
        // Every server is asked before the first is waited for.
        let live: Vec<bool> = self.servers.iter().map(Server::request_stop).collect();
        self.servers
            .iter_mut()
            .zip(live)
            .rev()
            .filter_map(|(server, live)| server.join(retired_at, live).err())
            .collect()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let live = self.request_stop();
        let _ = self.join(Instant::now(), live);
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn expiry_before_borrower_retirement_is_not_an_owner_stop() {
        if crate::test_process::reran() {
            return;
        }
        use std::time::Duration;
        let capture = Arc::new(Session::new().unwrap());
        let mut child = Command::new("python3");
        child.args(["-c", "import signal; signal.pause()"]);
        let until = Instant::now() + Duration::from_secs(1);
        let mut server = Server::start(
            capture,
            child,
            Arc::new(|_, _, go| go().map(|()| None)),
            until,
            Default::default(),
            false,
            ("web", "web.yaml:1:1".into()),
        )
        .unwrap();
        let (_send, wait) = mpsc::channel::<()>();
        let _ = wait.recv_timeout(until.saturating_duration_since(Instant::now()));
        let live = server.request_stop();
        assert!(server.join(Instant::now(), live).is_err());
    }

    #[test]
    fn panicking_supervisor_does_not_prove_resource_retirement() {
        if crate::test_process::reran() {
            return;
        }
        let until = Instant::now() + std::time::Duration::from_secs(5);
        let mut workers = super::super::Workers::new(Session::new().unwrap(), until);
        workers
            .held
            .push(fastgate_resources::Owner::new("fixture", "service", "run", 1).intent("mail", 1));
        workers.servers.push(Server {
            uncertain: workers.uncertain.clone(),
            ended: Default::default(),
            stopping: Default::default(),
            exit: None,
            until,
            thread: Some(thread::spawn(|| panic!("supervisor lost"))),
            kill: Default::default(),
            source: String::new(),
            output: Stream::open().unwrap().0,
            secrets: Redactor::default(),
        });
        let uncertain = workers.uncertain.clone();
        let _ = workers.finish(None, true, true);
        assert!(uncertain.load(Ordering::Acquire));
    }

    /// Workers whose one server printed `text`, ended by itself, and took `held` to retire.
    fn ended_after(text: &'static str, held: std::time::Duration) -> super::super::Workers {
        use std::io::Write;
        let until = Instant::now() + std::time::Duration::from_secs(60);
        let mut workers = super::super::Workers::new(Session::new().unwrap(), until);
        let (output, sink) = Stream::open().unwrap();
        let fastgate_exec::process::capture::Sink::Piped(mut pipe) = sink else {
            panic!("a server writes to a pipe");
        };
        workers.servers.push(Server {
            uncertain: workers.uncertain.clone(),
            ended: Default::default(),
            stopping: Default::default(),
            exit: None,
            until,
            thread: Some(thread::spawn(move || {
                pipe.write_all(text.as_bytes()).unwrap();
                let (_send, wait) = mpsc::channel::<()>();
                let _ = wait.recv_timeout(held);
                ObservedRun {
                    retired: Retired::Proved,
                    exit: Ok(ObservedExit::Exited(Some(3))),
                    wall: None,
                }
            })),
            kill: Default::default(),
            source: "web.yaml:3:5".into(),
            output,
            secrets: Redactor::default(),
        });
        workers
    }

    #[test]
    fn a_server_that_ended_and_retires_slowly_is_one_fault_with_its_lines() {
        if crate::test_process::reran() {
            return;
        }
        let workers = ended_after("the cause\n", std::time::Duration::from_millis(1500));
        let expected = ResourceFault::new(
            "the background resource at web.yaml:3:5 exited early",
            vec!["the cause".into()],
        );
        assert_eq!(workers.finish(None, true, true), [expected]);
    }

    #[test]
    fn a_lost_server_never_shows_a_secret_the_resource_published() {
        let workers = ended_after("got published-value\n", std::time::Duration::ZERO);
        workers.remember([("API_TOKEN", "published-value")]);
        while !workers.servers[0].ended() {
            thread::yield_now();
        }
        for asked in ["first", "again"] {
            let shown = format!("{:?}", workers.lost());
            assert!(shown.contains("got [redacted]"), "{asked}: {shown}");
        }
    }

    #[test]
    fn resource_stops_are_requested_before_either_join() {
        if crate::test_process::reran() {
            return;
        }
        use std::time::Duration;
        let capture = Arc::new(Session::new().unwrap());
        let until = Instant::now() + Duration::from_secs(1);
        let first = Arc::new(AtomicBool::new(false));
        let slow = first.clone();
        let fake = |wait: bool, stopping: Arc<AtomicBool>| {
            let signal = slow.clone();
            Server {
                ended: Default::default(),
                stopping,
                uncertain: Default::default(),
                exit: Some(ExitWaiter::new(&Identity::this().unwrap()).unwrap()),
                until,
                kill: Default::default(),
                source: String::new(),
                output: Stream::open().unwrap().0,
                secrets: Redactor::default(),
                thread: Some(thread::spawn(move || {
                    if wait {
                        let (_tx, rx) = mpsc::channel::<()>();
                        let _ = rx.recv_timeout(until.saturating_duration_since(Instant::now()));
                        assert!(signal.load(Ordering::Acquire));
                    }
                    ObservedRun {
                        retired: Retired::Proved,
                        exit: Ok(ObservedExit::Stopped),
                        wall: None,
                    }
                })),
            }
        };
        let workers = super::super::Workers {
            deferred: Default::default(),
            retirement: Default::default(),
            pool: None,
            uncertain: Default::default(),
            loss: Vec::new(),
            held: Vec::new(),
            servers: vec![fake(false, first), fake(true, Arc::default())],
            folders: vec![],
            secrets: Vec::new(),
            published: Default::default(),
            generations: Default::default(),
            exports: Default::default(),
            until,
            capture,
        };
        assert!(workers.finish(None, true, true).is_empty());
    }
}
