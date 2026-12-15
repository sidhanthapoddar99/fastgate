//! The calls that name a path, and the filter that makes the kernel ask about them.

use libc::{BPF_ABS, BPF_JEQ, BPF_JGE, BPF_JMP, BPF_K, BPF_LD, BPF_RET, BPF_W};
use libc::{c_long, sock_filter};
use std::mem::offset_of;

/// The number by which the kernel names the processor that this was built for.
#[cfg(target_arch = "x86_64")]
pub(super) const ARCH: u32 = 0xC000_003E;
#[cfg(target_arch = "aarch64")]
pub(super) const ARCH: u32 = 0xC000_00B7;

/// The first number that this build knows nothing of. A newer call may name a path.
const NEWER: u32 = 463;

/// From this number on, x86-64 numbers the calls of another kind of program.
pub(super) const OTHER: u32 = 0x4000_0000;

/// Where a call keeps a path: the argument that holds the folder a relative path starts from, or
/// `None` for the working folder, and the argument that holds the path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct At(pub(super) Option<usize>, pub(super) usize);

/// Where a call says how it opens a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Flags {
    Arg(usize),
    /// In an `open_how` in the program's memory.
    How(usize),
    /// `creat` has none, because it always writes.
    Creates,
}

/// What a call does with its paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Does {
    /// Asks what is there.
    Looks(At),
    Opens(At, Flags),
    /// Starts the program there.
    Starts(At),
    /// Makes something new there, or fails.
    Makes(At),
    /// Changes or removes what is there, or fails.
    Changes(At),
    Moves(At, At),
    /// Gives the first a second name.
    Links(At, At),
    /// Makes a link at the second that leads to the text of the first.
    Points(usize, At),
    /// Talks to the address in this argument.
    Reaches(usize),
    /// Answers at the address in this argument.
    Serves(usize),
    /// Does what no record can hold.
    Hides(&'static str),
}

/// When the filter asks about a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum When {
    Always,
    /// Not when this argument is one of these.
    Not(usize, [u32; 2]),
    /// Only when this argument is not zero.
    Given(usize),
}

/// The same on every processor, and not yet named by the library for each.
const FCHMODAT2: c_long = 452;

const NETWORK: &str = "it uses the network";
const SHARES: &str = "it shares memory with other programs";
const PLACES: &str = "it changes where paths lead";

const fn path(at: usize) -> At {
    At(None, at)
}

const fn from(folder: usize) -> At {
    At(Some(folder), folder + 1)
}

/// Every call that the filter asks about.
const CALLS: &[(c_long, When, Does)] = {
    use Does::*;
    use When::*;
    &[
        (libc::SYS_openat, Always, Opens(from(0), Flags::Arg(2))),
        (libc::SYS_openat2, Always, Opens(from(0), Flags::How(2))),
        (libc::SYS_newfstatat, Always, Looks(from(0))),
        (libc::SYS_statx, Always, Looks(from(0))),
        (libc::SYS_faccessat, Always, Looks(from(0))),
        (libc::SYS_faccessat2, Always, Looks(from(0))),
        (libc::SYS_readlinkat, Always, Looks(from(0))),
        (libc::SYS_chdir, Always, Looks(path(0))),
        (libc::SYS_statfs, Always, Looks(path(0))),
        (libc::SYS_open_tree, Always, Looks(from(0))),
        (libc::SYS_inotify_add_watch, Always, Looks(path(1))),
        (libc::SYS_name_to_handle_at, Always, Looks(from(0))),
        (libc::SYS_getxattr, Always, Looks(path(0))),
        (libc::SYS_lgetxattr, Always, Looks(path(0))),
        (libc::SYS_listxattr, Always, Looks(path(0))),
        (libc::SYS_llistxattr, Always, Looks(path(0))),
        (libc::SYS_execve, Always, Starts(path(0))),
        (libc::SYS_execveat, Always, Starts(from(0))),
        (libc::SYS_mkdirat, Always, Makes(from(0))),
        (libc::SYS_mknodat, Always, Makes(from(0))),
        (libc::SYS_unlinkat, Always, Changes(from(0))),
        (libc::SYS_truncate, Always, Changes(path(0))),
        (libc::SYS_fchmodat, Always, Changes(from(0))),
        (FCHMODAT2, Always, Changes(from(0))),
        (libc::SYS_fchownat, Always, Changes(from(0))),
        (libc::SYS_utimensat, Always, Changes(from(0))),
        (libc::SYS_setxattr, Always, Changes(path(0))),
        (libc::SYS_lsetxattr, Always, Changes(path(0))),
        (libc::SYS_removexattr, Always, Changes(path(0))),
        (libc::SYS_lremovexattr, Always, Changes(path(0))),
        (libc::SYS_renameat2, Always, Moves(from(0), from(2))),
        (libc::SYS_linkat, Always, Links(from(0), from(2))),
        (libc::SYS_symlinkat, Always, Points(0, from(1))),
        (libc::SYS_connect, Always, Reaches(1)),
        (libc::SYS_bind, Always, Serves(1)),
        (
            libc::SYS_socket,
            Not(0, [libc::AF_UNIX as u32, libc::AF_NETLINK as u32]),
            Hides(NETWORK),
        ),
        (libc::SYS_sendto, Given(4), Hides(NETWORK)),
        (
            libc::SYS_io_uring_setup,
            Always,
            Hides("it opens files through io_uring"),
        ),
        (
            libc::SYS_open_by_handle_at,
            Always,
            Hides("it opens a file without its path"),
        ),
        (libc::SYS_mq_open, Always, Hides(SHARES)),
        (libc::SYS_shmget, Given(0), Hides(SHARES)),
        (libc::SYS_semget, Given(0), Hides(SHARES)),
        (libc::SYS_msgget, Given(0), Hides(SHARES)),
        (libc::SYS_chroot, Always, Hides(PLACES)),
        (libc::SYS_pivot_root, Always, Hides(PLACES)),
        (libc::SYS_mount, Always, Hides(PLACES)),
        (libc::SYS_move_mount, Always, Hides(PLACES)),
        (libc::SYS_setns, Always, Hides(PLACES)),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_open, Always, Opens(path(0), Flags::Arg(1))),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_creat, Always, Opens(path(0), Flags::Creates)),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_stat, Always, Looks(path(0))),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_lstat, Always, Looks(path(0))),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_access, Always, Looks(path(0))),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_readlink, Always, Looks(path(0))),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_mkdir, Always, Makes(path(0))),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_mknod, Always, Makes(path(0))),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_unlink, Always, Changes(path(0))),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_rmdir, Always, Changes(path(0))),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_chmod, Always, Changes(path(0))),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_chown, Always, Changes(path(0))),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_lchown, Always, Changes(path(0))),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_utime, Always, Changes(path(0))),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_utimes, Always, Changes(path(0))),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_futimesat, Always, Changes(from(0))),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_rename, Always, Moves(path(0), path(1))),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_renameat, Always, Moves(from(0), from(2))),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_link, Always, Links(path(0), path(1))),
        #[cfg(target_arch = "x86_64")]
        (libc::SYS_symlink, Always, Points(0, path(1))),
    ]
};

/// What the call with this number does, when the filter asks about it.
pub(super) fn does(number: i64) -> Option<Does> {
    let number = c_long::try_from(number).ok()?;
    let found = CALLS.iter().find(|(known, ..)| *known == number);
    found.map(|(_, _, does)| *does)
}

/// The filter: it lets every call through but those in the table, and those of a program that
/// numbers its calls another way.
pub(super) fn filter() -> Vec<sock_filter> {
    let number = offset_of!(libc::seccomp_data, nr);
    let mut steps = vec![
        load(offset_of!(libc::seccomp_data, arch)),
        jump(BPF_JEQ, ARCH, 1, 0),
        answer(libc::SECCOMP_RET_USER_NOTIF),
        load(number),
        jump(BPF_JGE, NEWER, 0, 1),
        answer(libc::SECCOMP_RET_USER_NOTIF),
    ];
    for (call, when, _) in CALLS {
        let test = test(*when);
        // A call with another number goes on at the next entry.
        let over = u8::try_from(test.len()).expect("a test is a few steps");
        let call = u32::try_from(*call).expect("a call has a small number");
        steps.push(jump(BPF_JEQ, call, 0, over));
        steps.extend(test);
    }
    steps.push(answer(libc::SECCOMP_RET_ALLOW));
    steps
}

/// The steps that end the filter for a call that it knows.
fn test(when: When) -> Vec<sock_filter> {
    let ask = answer(libc::SECCOMP_RET_USER_NOTIF);
    let pass = answer(libc::SECCOMP_RET_ALLOW);
    match when {
        When::Always => vec![ask],
        When::Not(at, [one, two]) => vec![
            low(at),
            jump(BPF_JEQ, one, 1, 0),
            jump(BPF_JEQ, two, 0, 1),
            pass,
            ask,
        ],
        When::Given(at) => vec![
            low(at),
            jump(BPF_JEQ, 0, 0, 2),
            high(at),
            jump(BPF_JEQ, 0, 1, 0),
            ask,
            pass,
        ],
    }
}

/// Loads the lower half of an argument. Both processors keep it first.
fn low(at: usize) -> sock_filter {
    load(offset_of!(libc::seccomp_data, args) + 8 * at)
}

fn high(at: usize) -> sock_filter {
    load(offset_of!(libc::seccomp_data, args) + 8 * at + 4)
}

fn load(offset: usize) -> sock_filter {
    let offset = u32::try_from(offset).expect("the call's data is small");
    step(BPF_LD | BPF_W | BPF_ABS, offset, (0, 0))
}

fn jump(test: u32, value: u32, yes: u8, no: u8) -> sock_filter {
    step(BPF_JMP | test | BPF_K, value, (yes, no))
}

fn answer(value: u32) -> sock_filter {
    step(BPF_RET | BPF_K, value, (0, 0))
}

fn step(code: u32, k: u32, (jt, jf): (u8, u8)) -> sock_filter {
    let code = u16::try_from(code).expect("a filter's step has a small code");
    sock_filter { code, jt, jf, k }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs the filter as the kernel does.
    fn asks(arch: u32, number: u32, args: [u64; 6]) -> bool {
        let steps = filter();
        let mut data = number.to_le_bytes().to_vec();
        data.extend(arch.to_le_bytes());
        data.extend([0; 8]);
        data.extend(args.iter().flat_map(|arg| arg.to_le_bytes()));
        let (mut at, mut held) = (0, 0);
        loop {
            let sock_filter { code, jt, jf, k } = steps[at];
            let code = u32::from(code);
            let jumps = |yes: bool| usize::from(if yes { jt } else { jf });
            at += 1;
            match code {
                _ if code == BPF_LD | BPF_W | BPF_ABS => {
                    let bytes = &data[k as usize..][..4];
                    held = u32::from_le_bytes(bytes.try_into().unwrap());
                }
                _ if code == BPF_JMP | BPF_JEQ => at += jumps(held == k),
                _ if code == BPF_JMP | BPF_JGE => at += jumps(held >= k),
                _ => return k == libc::SECCOMP_RET_USER_NOTIF,
            }
        }
    }

    #[test]
    fn the_filter_asks_about_paths_and_lets_the_rest_go() {
        let asked = |call: c_long, args| asks(ARCH, call as u32, args);
        let at = |at: usize, value: u64| {
            let mut args = [0; 6];
            args[at] = value;
            args
        };
        for (call, when, _) in CALLS {
            if *when == When::Always {
                assert!(asked(*call, [0; 6]), "{call}");
            }
        }
        for call in [
            libc::SYS_read,
            libc::SYS_write,
            libc::SYS_futex,
            libc::SYS_fstat,
        ] {
            assert!(!asked(call, [0; 6]), "{call}");
        }
        assert!(asked(libc::SYS_socket, at(0, libc::AF_INET as u64)));
        assert!(!asked(libc::SYS_socket, at(0, libc::AF_UNIX as u64)));
        assert!(!asked(libc::SYS_socket, at(0, libc::AF_NETLINK as u64)));
        assert!(!asked(libc::SYS_sendto, [3, 4, 5, 6, 0, 0]));
        assert!(asked(libc::SYS_sendto, at(4, 8)));
        assert!(asked(libc::SYS_sendto, at(4, 1 << 40)));
        assert!(asks(ARCH + 1, libc::SYS_read as u32, [0; 6]));
        assert!(asks(ARCH, OTHER, [0; 6]) && asks(ARCH, NEWER, [0; 6]));
        assert!(!asks(ARCH, NEWER - 1, [0; 6]));
    }
}
