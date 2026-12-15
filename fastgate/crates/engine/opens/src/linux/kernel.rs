//! The kernel calls of the recorder, each behind a safe function. This is the only file of the
//! workspace that holds `unsafe`.
#![allow(unsafe_code)]

use libc::{sock_filter, sock_fprog};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

/// A call that a process waits in until [`let_go`] answers it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Call {
    id: u64,
    /// The thread that made it.
    pub(super) thread: u32,
    /// The processor that it is numbered for.
    pub(super) arch: u32,
    pub(super) number: i64,
    pub(super) args: [u64; 6],
}

/// Sets `filter` on the calling thread and on all that it starts from now on, and gives the handle
/// on which the calls that the filter names arrive. The thread and all that it starts lose the way
/// to more rights, such as `sudo`, because the kernel asks for that.
pub(super) fn install(filter: &[sock_filter]) -> io::Result<OwnedFd> {
    let program = sock_fprog {
        len: u16::try_from(filter.len()).map_err(io::Error::other)?,
        filter: filter.as_ptr().cast_mut(),
    };
    // SAFETY: this call takes plain numbers and changes the calling thread alone.
    if unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let listen = libc::SECCOMP_FILTER_FLAG_NEW_LISTENER;
    let set = |flags: libc::c_ulong| {
        // SAFETY: `program` points at `filter`, which outlives the call, and the kernel copies it.
        let fd = unsafe {
            libc::syscall(
                libc::SYS_seccomp,
                libc::SECCOMP_SET_MODE_FILTER,
                flags,
                &raw const program,
            )
        };
        (fd >= 0).then_some(fd).ok_or_else(io::Error::last_os_error)
    };
    // Without the second flag, which Linux 5.19 brought, a signal can make a process ask twice.
    let fd = set(listen | libc::SECCOMP_FILTER_FLAG_WAIT_KILLABLE_RECV).or_else(|_| set(listen))?;
    let fd = i32::try_from(fd).map_err(io::Error::other)?;
    // SAFETY: the kernel made this descriptor for this call, and nothing else owns it.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Waits for the next call. `None` once no process is left that could make one.
pub(super) fn next(listener: &OwnedFd) -> io::Result<Option<Call>> {
    loop {
        // SAFETY: this type holds only integers, for which zeros are a value. The kernel asks for
        // zeros here.
        let mut asked: libc::seccomp_notif = unsafe { std::mem::zeroed() };
        // SAFETY: the kernel writes one `seccomp_notif` to the place it is given.
        let done = unsafe {
            libc::ioctl(
                listener.as_raw_fd(),
                libc::SECCOMP_IOCTL_NOTIF_RECV,
                &raw mut asked,
            )
        };
        if done == 0 {
            return Ok(Some(Call {
                id: asked.id,
                thread: asked.pid,
                arch: asked.data.arch,
                number: asked.data.nr.into(),
                args: asked.data.args,
            }));
        }
        let why = io::Error::last_os_error();
        match why.raw_os_error() {
            Some(libc::EINTR) => {}
            // The process was killed while it waited, or nobody is left to wait.
            Some(libc::ENOENT) if over(listener) => return Ok(None),
            Some(libc::ENOENT) => {}
            _ => return Err(why),
        }
    }
}

/// Whether the last process under the filter has ended.
fn over(listener: &OwnedFd) -> bool {
    let mut poll = libc::pollfd {
        fd: listener.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: `poll` is one entry, and the kernel writes only its `revents`.
    let ready = unsafe { libc::poll(&raw mut poll, 1, 0) };
    ready == 1 && poll.revents & libc::POLLHUP != 0
}

/// Whether the caller still waits. What was read from its memory counts only then, because its
/// number can belong to another process after its end.
pub(super) fn waits(listener: &OwnedFd, call: &Call) -> bool {
    // SAFETY: the kernel reads one `u64` from the place it is given.
    let done = unsafe {
        libc::ioctl(
            listener.as_raw_fd(),
            libc::SECCOMP_IOCTL_NOTIF_ID_VALID,
            &raw const call.id,
        )
    };
    done == 0
}

/// Lets the kernel make the call, as if nobody had asked.
pub(super) fn let_go(listener: &OwnedFd, call: &Call) -> io::Result<()> {
    let answer = libc::seccomp_notif_resp {
        id: call.id,
        val: 0,
        error: 0,
        flags: u32::try_from(libc::SECCOMP_USER_NOTIF_FLAG_CONTINUE).map_err(io::Error::other)?,
    };
    // SAFETY: the kernel reads one `seccomp_notif_resp` from the place it is given.
    let done = unsafe {
        libc::ioctl(
            listener.as_raw_fd(),
            libc::SECCOMP_IOCTL_NOTIF_SEND,
            &raw const answer,
        )
    };
    let why = io::Error::last_os_error();
    // A process that was killed waits for no answer.
    (done == 0 || why.raw_os_error() == Some(libc::ENOENT))
        .then_some(())
        .ok_or(why)
}

/// Copies what lies at `address` in the memory of `thread` into `into`, and gives how many bytes
/// there were to read.
pub(super) fn memory(thread: u32, address: u64, into: &mut [u8]) -> io::Result<usize> {
    let here = libc::iovec {
        iov_base: into.as_mut_ptr().cast(),
        iov_len: into.len(),
    };
    let there = libc::iovec {
        iov_base: std::ptr::with_exposed_provenance_mut(
            usize::try_from(address).map_err(io::Error::other)?,
        ),
        iov_len: into.len(),
    };
    let thread = libc::pid_t::try_from(thread).map_err(io::Error::other)?;
    // SAFETY: `here` is the whole of `into`, which this call alone may write. `there` is a place in
    // another process, which the kernel checks.
    let read =
        unsafe { libc::process_vm_readv(thread, &raw const here, 1, &raw const there, 1, 0) };
    usize::try_from(read).map_err(|_| io::Error::last_os_error())
}

/// Asks for a ring, through which a program opens files without a call for each.
#[cfg(test)]
pub(super) fn ring() {
    let mut params = [0_u8; 256];
    // SAFETY: the kernel writes at most the 120 bytes of its parameters, and the ring it may open
    // ends with this process.
    unsafe { libc::syscall(libc::SYS_io_uring_setup, 1, params.as_mut_ptr()) };
}
