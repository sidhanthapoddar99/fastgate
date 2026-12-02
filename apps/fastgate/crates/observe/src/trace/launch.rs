//! Observations that can distinguish a restricted launch from the ordinary one.

/// This supplements the path recorder. Older or unknown forms cannot prove equivalence.
pub(super) fn observed_sandbox(name: &str, args: &[&str]) -> bool {
    if args.iter().any(|part| {
        part.contains("/proc/") || part.contains("/sys/fs/cgroup/") || part.contains("/dev/tty")
    }) {
        return true;
    }
    match name {
        "statfs" | "statfs64" | "fstatfs" | "fstatfs64" => true,
        "socket" | "socketpair" | "bind" | "listen" | "connect" | "accept" | "accept4"
        | "sendto" | "recvfrom" | "sendmsg" | "recvmsg" | "sendmmsg" | "recvmmsg" | "shutdown"
        | "getsockname" | "getpeername" | "setsockopt" | "getsockopt" => true,
        "shmget" | "shmat" | "shmdt" | "shmctl" | "semget" | "semop" | "semtimedop" | "semctl"
        | "msgget" | "msgsnd" | "msgrcv" | "msgctl" | "ipc" => true,
        "getgroups" | "getgroups32" | "getppid" | "getpgrp" | "getpgid" | "getsid" | "getpid"
        | "gettid" | "capget" | "capset" | "prctl" | "seccomp" | "uname" | "sethostname"
        | "setdomainname" | "sysinfo" | "personality" => true,
        "umask" | "getrlimit" | "ugetrlimit" | "setrlimit" | "prlimit64" | "rt_sigaction"
        | "rt_sigprocmask" | "sigaltstack" | "rt_sigpending" => true,
        "ioctl" => true,
        "access" | "faccessat" | "faccessat2" => args.iter().any(|part| part.contains("W_OK")),
        "open" | "openat" | "openat2" => args.iter().any(|part| {
            ["O_WRONLY", "O_RDWR", "O_CREAT", "O_TRUNC", "O_TMPFILE"]
                .iter()
                .any(|flag| part.contains(flag))
        }),
        "write" | "writev" | "fcntl" | "fcntl64" => !ordinary_output(name, args),
        _ => name.starts_with("mq_"),
    }
}

pub(super) fn ordinary_output(name: &str, args: &[&str]) -> bool {
    let Some((fd, identity)) = args.first().and_then(|part| part.split_once('<')) else {
        return false;
    };
    if !matches!(fd, "1" | "2") || !identity.starts_with("pipe:[") {
        return false;
    }
    if name == "write" || name == "writev" {
        return true;
    }
    match args.get(1) {
        Some(&"F_GETFD" | &"F_GETFL") => true,
        Some(&"F_SETFL") => args.get(2).is_some_and(|flags| {
            flags
                .split('|')
                .all(|flag| matches!(flag, "0" | "O_WRONLY" | "O_NONBLOCK"))
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
