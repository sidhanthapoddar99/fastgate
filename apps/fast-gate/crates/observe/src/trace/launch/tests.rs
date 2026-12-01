use super::*;
use crate::{Unkeyable, trace::decode};
use std::{io::Cursor, path::Path};

fn decoded_call(name: &str, args: &str, result: &str) -> crate::trace::Parsed {
    let text = format!(
        "1 execve(\"/helper\", [], 0) = 0\n1 execve(\"/p/binary\", [], 0) = 0\n1 {name}({args}) = {result}\n1 +++ exited with 0 +++\n",
    );
    decode(
        Cursor::new(text),
        Path::new("/p"),
        None,
        Some(("/helper".into(), "/p/binary".into())),
        false,
        None,
    )
}

macro_rules! ordinary_observations {
    ($($test:ident: [$(($call:literal, $args:literal)),+];)+) => {
        $(
            #[test]
            fn $test() {
                for (name, args) in [$(($call, $args)),+] {
                    let parsed = decoded_call(name, args, "0");
                    assert!(
                        parsed.faults.contains(&Unkeyable::ObservedSandbox),
                        "{name}({args})"
                    );
                }
            }
        )+
    };
}

ordinary_observations! {
    supplementary_group_queries_take_the_ordinary_route: [
        ("getgroups", "0, NULL"),
        ("getgroups32", "0, NULL")
    ];
    mount_flags_and_source_write_probes_take_the_ordinary_route: [
        ("statfs", "\"/p\", {}"),
        ("fstatfs", "1<pipe:[4]>, {}"),
        ("access", "\"/p/file\", W_OK"),
        ("openat", "AT_FDCWD</p>, \"file\", O_WRONLY")
    ];
    namespace_observations_take_the_ordinary_route: [
        ("openat", "AT_FDCWD</p>, \"/proc/self/uid_map\", O_RDONLY"),
        ("openat", "AT_FDCWD</p>, \"/proc/self/gid_map\", O_RDONLY"),
        ("openat", "AT_FDCWD</p>, \"/proc/self/mountinfo\", O_RDONLY"),
        ("readlink", "\"/proc/self/ns/user\", 0, 64"),
        ("socket", "AF_UNIX, SOCK_STREAM, 0"),
        ("shmget", "IPC_PRIVATE, 1, 0"),
        ("uname", "{}")
    ];
    proc_self_queries_take_the_ordinary_route: [
        ("readlink", "\"/proc/self/cwd\", 0, 64"),
        ("open", "\"/proc/self/status\", O_RDONLY")
    ];
    cgroup_queries_take_the_ordinary_route: [
        ("open", "\"/sys/fs/cgroup/cpu.max\", O_RDONLY")
    ];
    umask_queries_take_the_ordinary_route: [("umask", "022")];
    resource_limit_queries_take_the_ordinary_route: [("getrlimit", "RLIMIT_NOFILE, {}")];
    signal_queries_take_the_ordinary_route: [
        ("rt_sigprocmask", "SIG_SETMASK, NULL, [], 8"),
        ("rt_sigaction", "SIGPIPE, NULL, {}, 8")
    ];
    capability_queries_take_the_ordinary_route: [("capget", "{}, {}")];
    process_group_queries_take_the_ordinary_route: [("getpgrp", "")];
    session_queries_take_the_ordinary_route: [("getsid", "0")];
    a_later_exec_has_no_native_launch_sample: [("execve", "\"/p/binary\", [], 0")];
    tty_queries_take_the_ordinary_route: [("ioctl", "0, TIOCGWINSZ, {}")];
    controlling_terminal_reads_take_the_ordinary_route: [
        ("openat", "AT_FDCWD</p>, \"/dev/tty\", O_RDONLY")
    ];
    personality_queries_take_the_ordinary_route: [("personality", "0xffffffff")];
}

#[test]
fn refused_payload_reads_take_the_ordinary_route() {
    for errno in ["EACCES", "EPERM", "EROFS"] {
        let result = format!("-1 {errno} (refused)");
        let parsed = decoded_call("openat", "AT_FDCWD</p>, \"file\", O_RDONLY", &result);
        assert!(parsed.faults.contains(&Unkeyable::SandboxDenied), "{errno}");
    }
}

#[test]
fn a_verified_output_pipe_can_change_its_own_flags() {
    assert!(ordinary_output(
        "fcntl",
        &["1<pipe:[52]>", "F_SETFL", "O_WRONLY|O_NONBLOCK"]
    ));
    assert!(!ordinary_output(
        "fcntl",
        &["1</p/file>", "F_SETFL", "O_NONBLOCK"]
    ));
}
