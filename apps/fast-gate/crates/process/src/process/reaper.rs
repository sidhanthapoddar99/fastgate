//! Deferred group reaping retains ownership across a failed worker launch.

use super::{Retire, owned, retire};
use std::collections::VecDeque;
use std::io;
use std::process::Child;
use std::sync::{Mutex, mpsc};
use std::time::Duration;

static REAPER: Reaper = Reaper(Mutex::new(VecDeque::new()));

type Work = Child;

enum Job {
    Pending(Work),
    Running(Work),
    Reaped(Result<(), String>),
}

enum Event {
    Refused,
    Started,
    Poll { idle: bool },
}

impl Job {
    fn advance(self, event: Event) -> Self {
        match (self, event) {
            (Self::Pending(work), Event::Started) => Self::Running(work),
            (Self::Pending(work), Event::Refused) => Self::Pending(work),
            (Self::Running(child), Event::Poll { idle: true }) => Self::Reaped(owned::reap(child)),
            (job, _) => job,
        }
    }

    fn drive(mut self) -> Result<(), String> {
        self = self.advance(Event::Started);
        while let Self::Running(child) = &self {
            let (retired, _) = retire::capture_group(child.id() as i32, true);
            let idle = retired != Retire::Unknown;
            self = self.advance(Event::Poll { idle });
            if !idle {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        match self {
            Self::Reaped(result) => result,
            _ => Err("group reaping did not start".into()),
        }
    }
}

#[derive(Default)]
struct Reaper(Mutex<VecDeque<Job>>);

impl Reaper {
    fn before_launch<R>(
        &self,
        worker: impl FnOnce(mpsc::Receiver<Job>) -> io::Result<()>,
        launch: impl FnOnce() -> R,
    ) -> R {
        let job = self.0.lock().unwrap_or_else(|p| p.into_inner()).pop_front();
        if let Some(job) = job {
            self.submit(job, worker);
        }
        launch()
    }

    fn submit(&self, job: Job, worker: impl FnOnce(mpsc::Receiver<Job>) -> io::Result<()>) {
        let (send, receive) = mpsc::sync_channel(1);
        let job = if worker(receive).is_ok() {
            match send.send(job) {
                Ok(()) => return,
                Err(error) => error.0,
            }
        } else {
            job
        };
        let job = job.advance(Event::Refused);
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push_back(job);
    }
}

fn worker(receive: mpsc::Receiver<Job>) -> io::Result<()> {
    std::thread::Builder::new()
        .name("tool-group-cleanup".into())
        .spawn(move || {
            if let Ok(job) = receive.recv() {
                let _ = job.drive();
            }
        })
        .map(drop)
}

pub(in crate::process) fn before_launch<R>(launch: impl FnOnce() -> R) -> R {
    REAPER.before_launch(worker, launch)
}

pub(super) fn defer(child: Child) {
    REAPER.submit(Job::Pending(child), worker);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    #[test]
    fn refused_reaper_is_retried_before_the_next_launch_and_reaps() {
        let child =
            owned::launch(|| Command::new("true").process_group(0).spawn()).expect("fixture child");
        let pid = child.id();
        let queue = Reaper::default();
        queue.submit(Job::Pending(child), |_| {
            Err(io::Error::other("thread limit"))
        });
        assert!(
            matches!(&queue.0.lock().expect("queue")[0], Job::Pending(child) if child.id() == pid)
        );

        let mut receiver = None;
        let result: io::Result<()> = queue.before_launch(
            |handoff| {
                receiver = Some(handoff);
                Ok(())
            },
            || Err(io::Error::other("the next launcher failed")),
        );
        assert!(result.is_err());
        assert!(queue.0.lock().expect("queue").is_empty());
        let mut job = receiver
            .expect("retry starts despite the failed launch")
            .recv()
            .expect("owned job");
        assert!(matches!(job, Job::Pending(_)));
        job = job
            .advance(Event::Started)
            .advance(Event::Poll { idle: false });
        assert!(matches!(job, Job::Running(_)));
        let (result, _) = retire::capture_group(pid as i32, true);
        assert_ne!(result, Retire::Unknown);
        assert!(matches!(
            job.advance(Event::Poll { idle: true }),
            Job::Reaped(Ok(_))
        ));
        assert!(!owned::children().contains(&(pid as i32)));
    }
}
