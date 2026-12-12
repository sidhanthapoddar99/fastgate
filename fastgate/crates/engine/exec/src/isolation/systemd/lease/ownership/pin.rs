//! Keep a lease slice's cgroup lookup and stat inside the caller's filesystem budget.

use rustix::fd::OwnedFd;
use rustix::fs::{Mode, OFlags};
use std::io;
use std::path::Path;

pub(super) fn inspect<T: Send + 'static>(
    dir: &Path,
    check: impl FnOnce(OwnedFd) -> io::Result<T> + Send + 'static,
) -> io::Result<Option<T>> {
    let path = dir.to_path_buf();
    #[cfg(any(test, feature = "test-lease"))]
    let stall = super::super::testing::take_pin_stall();
    fastgate_base::bounded_io::with_deadline(move || {
        #[cfg(any(test, feature = "test-lease"))]
        super::super::testing::stall_probe(stall);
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
