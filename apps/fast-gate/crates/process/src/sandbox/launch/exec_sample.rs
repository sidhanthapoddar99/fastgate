//! Check the kernel-supplied auxiliary vector on the actual payload image.

use super::ambient::auxv;
use crate::{deadline::MonotonicDeadline, io_pool::IoPool};
use rustix::{
    fd::OwnedFd,
    fs::{self, AtFlags, Mode, OFlags, Stat},
};
use std::{
    fs::File,
    io::{self, Read},
    path::PathBuf,
    time::Duration,
};

static IO: IoPool = IoPool::new("fast-gate exec proof");

pub(super) fn verify(
    task: OwnedFd,
    root: &OwnedFd,
    program: PathBuf,
    expected: [u8; 32],
    cutoff: MonotonicDeadline,
) -> io::Result<()> {
    let root = rustix::io::fcntl_dupfd_cloexec(root, 0)?;
    let deadline = cutoff.advisory(|| {}).ok_or(io::ErrorKind::InvalidInput)?;
    IO.run(deadline, move || {
        let wanted = identity(&fs::statat(&root, program, AtFlags::SYMLINK_NOFOLLOW)?);
        loop {
            cutoff.time_left()?;
            if identity(&fs::statat(&task, "exe", AtFlags::empty())?) == wanted
                && verify_vector(&task, wanted, expected)?
            {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(1).min(cutoff.time_left()?));
        }
    })
}

fn verify_vector(task: &OwnedFd, wanted: (u64, u64), expected: [u8; 32]) -> io::Result<bool> {
    let fd = fs::openat(
        task,
        "auxv",
        OFlags::RDONLY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let mut vector = Vec::new();
    File::from(fd).take(4096).read_to_end(&mut vector)?;
    if !matches_vector(&vector, expected)? {
        return Ok(false);
    }
    if identity(&fs::statat(task, "exe", AtFlags::empty())?) != wanted {
        return Err(io::Error::other(
            "the executed image changed during the kernel sample",
        ));
    }
    Ok(true)
}

fn matches_vector(vector: &[u8], expected: [u8; 32]) -> io::Result<bool> {
    // The kernel exposes the new exe before it initializes its auxiliary vector.
    if vector.is_empty() || vector == [0; 16] {
        return Ok(false);
    }
    if auxv::fingerprint(vector)? != expected {
        return Err(io::Error::other(
            "the executed image has different native launch facts",
        ));
    }
    Ok(true)
}

fn identity(stat: &Stat) -> (u64, u64) {
    (stat.st_dev, stat.st_ino)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_image_without_its_kernel_vector_is_not_ready() {
        assert!(!matches_vector(&[0; 16], [0; 32]).unwrap());
        assert!(!matches_vector(&[], [0; 32]).unwrap());
    }

    #[test]
    fn startup_proof_requires_the_actual_images_kernel_facts() {
        let task = File::open("/proc/self").unwrap().into();
        let exe = fs::statat(&task, "exe", AtFlags::empty()).unwrap();
        let expected = auxv::bound(rustix::thread::gettid()).unwrap();
        assert!(verify_vector(&task, identity(&exe), expected).unwrap());
        assert!(verify_vector(&task, identity(&exe), [0; 32]).is_err());
        assert!(verify_vector(&task, (0, 0), expected).is_err());
    }
}
