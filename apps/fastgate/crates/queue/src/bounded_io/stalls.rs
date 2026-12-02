use std::cell::RefCell;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Point {
    CapProbe,
    AckCreate,
    AckOwnerWrite,
    AdmissionIdentity,
    AdmissionCheck,
    SubmissionCheck,
    ConfirmCheck,
    StageWrite,
    ScopeFlush,
    StartupAck,
    OutputProbe,
    ProducerProbe,
    StageFlush,
    GrantFlush,
    GrantDirFlush,
    StartupAckRead,
}

pub(crate) struct Stall {
    point: Point,
    entered: Sender<()>,
    release: Receiver<()>,
}

thread_local! {
    static STALL: RefCell<Option<Stall>> = const { RefCell::new(None) };
}

pub(crate) fn take(point: Point) -> Option<Stall> {
    STALL.with_borrow_mut(|armed| {
        if armed.as_ref().is_some_and(|stall| stall.point == point) {
            armed.take()
        } else {
            None
        }
    })
}

pub(crate) fn hold(stall: Option<Stall>) {
    if let Some(stall) = stall {
        stall.entered.send(()).expect("report the blocked write");
        let fixture_limit = match stall.point {
            Point::StageFlush | Point::GrantFlush | Point::GrantDirFlush => Duration::from_secs(10),
            _ => Duration::from_secs(3),
        };
        stall
            .release
            .recv_timeout(fixture_limit)
            .expect("release the write");
    }
}

/// The production reader pool is shared by these tests. Stall only one of its workers at a time.
pub(crate) fn serial() -> MutexGuard<'static, ()> {
    static TEST: Mutex<()> = Mutex::new(());
    TEST.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub(crate) struct Resume(Sender<()>, MutexGuard<'static, ()>);

impl Resume {
    pub(crate) fn release(self) {
        let Self(sender, _guard) = self;
        sender.send(()).expect("release the blocked worker");
    }
}

fn arm(point: Point) -> (Receiver<()>, Sender<()>) {
    let (entered, seen) = mpsc::channel();
    let (resume, release) = mpsc::channel();
    assert!(
        STALL
            .replace(Some(Stall {
                point,
                entered,
                release
            }))
            .is_none()
    );
    (seen, resume)
}

pub(crate) fn with<T>(point: Point, operation: impl FnOnce() -> T) -> (T, Resume) {
    let serial = serial();
    let (seen, resume) = arm(point);
    let result = operation();
    assert!(STALL.take().is_none(), "the operation attempted the write");
    seen.try_recv().expect("the worker entered the write");
    (result, Resume(resume, serial))
}

pub(crate) fn release_after<T>(
    point: Point,
    elapsed: Duration,
    operation: impl FnOnce() -> T,
) -> T {
    let _serial = serial();
    let (seen, resume) = arm(point);
    let release = std::thread::spawn(move || {
        seen.recv_timeout(Duration::from_secs(3))
            .expect("the worker entered the write");
        std::thread::sleep(elapsed);
        resume.send(()).expect("release the write");
    });
    let result = operation();
    assert!(STALL.take().is_none(), "the operation attempted the write");
    release.join().expect("timer joined");
    result
}
