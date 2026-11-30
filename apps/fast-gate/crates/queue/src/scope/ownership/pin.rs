//! Keep queue cgroup lookup and stat inside the caller's filesystem budget.

use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags};
use std::io;
use std::path::Path;

pub(super) fn inspect<T: Send + 'static>(
    dir: &Path,
    check: impl FnOnce(OwnedFd) -> io::Result<T> + Send + 'static,
) -> io::Result<Option<T>> {
    let path = dir.to_path_buf();
    #[cfg(test)]
    let stall = test_hook::take();
    crate::bounded_io::with_deadline(move || {
        #[cfg(test)]
        if let Some((entered, released)) = stall {
            entered.send(()).expect("report a blocked probe");
            let _ = released.recv_timeout(std::time::Duration::from_secs(3));
        }
        let fd = match rustix::fs::open(
            path,
            OFlags::DIRECTORY | OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(rustix::io::Errno::NOENT) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        check(fd).map(Some)
    })
    .map_err(|e| io::Error::new(e.kind(), format!("could not pin {}: {e}", dir.display())))
}

#[cfg(test)]
pub(crate) use test_hook::with_stalled_pin;

#[cfg(test)]
mod test_hook {
    use std::cell::RefCell;
    use std::sync::mpsc::{self, Receiver, Sender};

    type Stall = (Sender<()>, Receiver<()>);

    thread_local! {
        static PAUSE: RefCell<Option<Stall>> = const { RefCell::new(None) };
    }

    pub(super) fn take() -> Option<Stall> {
        PAUSE.take()
    }

    pub(crate) fn with_stalled_pin<T>(work: impl FnOnce() -> T) -> T {
        let (entered, seen) = mpsc::channel();
        let (release, released) = mpsc::channel();
        PAUSE.replace(Some((entered, released)));
        let result = work();
        assert!(
            PAUSE.take().is_none(),
            "the retirement path attempted a pin"
        );
        seen.try_recv().expect("the worker entered the pin");
        release.send(()).expect("the worker is still blocked");
        result
    }
}
