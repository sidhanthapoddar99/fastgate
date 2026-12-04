//! The tracer's words for each mode. The filters of the modes before the narrow one are pinned
//! here as text, so moving them cannot change what an audit, an ordinary trace, a protected run
//! or a write audit records.

use super::*;

const SYSCALLS: &str = concat!(
    "%file,%process,mmap,mmap2,getdents,getdents64,pipe,pipe2,read,readv,pread64,preadv,preadv2,",
    "%network,%ipc,mq_open,mq_unlink,mq_timedsend,mq_timedreceive,mq_notify,mq_getsetattr,",
    "sendfile,splice,copy_file_range,io_uring_setup,io_uring_enter,io_uring_register,",
    "open_by_handle_at,pidfd_getfd,unshare,setns,seccomp,prctl,fstat,ioctl,",
    "ptrace,process_vm_readv,process_vm_writev,fanotify_init,inotify_add_watch,io_setup,io_submit,bpf,",
    "sched_getaffinity,sched_setaffinity"
);
const PROTECTED: &str = concat!(
    "perf_event_open,keyctl,add_key,request_key,mount,umount2,",
    "open_tree,move_mount,fsopen,fsconfig,fsmount,mount_setattr,",
    "%creds,getgroups,getgroups32,getpid,getppid,gettid,getpgrp,getpgid,getsid,",
    "uname,sethostname,setdomainname,sysinfo,personality,",
    "capget,capset,umask,getrlimit,ugetrlimit,setrlimit,prlimit64,",
    "rt_sigaction,rt_sigprocmask,rt_sigpending,sigaltstack,statfs,fstatfs,",
    "write,writev,fcntl,fcntl64"
);
const WRITES: &str = concat!(
    "fchdir,fchmod,fchown,fsetxattr,fremovexattr,ftruncate,fallocate,",
    "write,writev,pwrite64,pwritev,pwritev2,mount,move_mount"
);

fn words(head: &[&str], filter: &str) -> Vec<String> {
    let tail = [
        "--kill-on-exit",
        "-q",
        "-s",
        "0",
        "-yy",
        "-e",
        filter,
        "-o",
        "OUT",
        "--",
    ];
    head.iter()
        .chain(tail.iter())
        .map(|word| (*word).to_owned())
        .collect()
}

#[test]
fn the_earlier_modes_keep_their_tracer_words() {
    let seccomp = ["/usr/bin/strace", "-f", "-D", "--seccomp-bpf"];
    let abbreviated = [&seccomp[..], &["-e", "abbrev=!pipe,pipe2"]].concat();
    let cases = [
        (Mode::Audit, words(&seccomp, &format!("trace={SYSCALLS}"))),
        (
            Mode::Ordinary,
            words(&abbreviated, &format!("trace={SYSCALLS}")),
        ),
        (
            Mode::Writes,
            words(&seccomp, &format!("trace={SYSCALLS},{WRITES}")),
        ),
        (
            Mode::Protected,
            words(
                &["/usr/bin/strace", "-f"],
                &format!("trace={SYSCALLS},{PROTECTED},exit,exit_group"),
            ),
        ),
    ];
    for (mode, expected) in cases {
        assert_eq!(mode.argv(STRACE, "OUT"), expected, "{mode:?}");
    }
}

#[test]
fn the_narrow_filter_leaves_out_reads_and_keeps_fchdir() {
    let argv = Mode::Narrow.argv(STRACE, "OUT");
    assert!(!argv.iter().any(|word| word == "-D"));
    let filter = argv
        .iter()
        .find_map(|word| word.strip_prefix("trace="))
        .expect("a narrow filter");
    let calls: Vec<&str> = filter.split(',').collect();
    for dropped in [
        "read",
        "readv",
        "pread64",
        "preadv",
        "preadv2",
        "mmap",
        "mmap2",
        "sendfile",
        "splice",
        "copy_file_range",
    ] {
        assert!(!calls.contains(&dropped), "{dropped} is traced");
    }
    for kept in [
        "%file",
        "%process",
        "%network",
        "%ipc",
        "fchdir",
        "?fstat",
        "?fstat64",
        "?fstatfs",
        "?fstatfs64",
        "getdents64",
        "pipe2",
        "mq_open",
        "io_uring_setup",
        "io_submit",
        "open_by_handle_at",
        "pidfd_getfd",
        "unshare",
        "setns",
        "seccomp",
        "prctl",
        "ptrace",
        "process_vm_readv",
        "fanotify_init",
        "bpf",
        "ftruncate",
        "?ftruncate64",
        "fallocate",
        "fchmod",
        "fchown",
        "?fchown32",
        "fsetxattr",
        "fremovexattr",
        "ioctl",
    ] {
        assert!(calls.contains(&kept), "{kept} is not traced");
    }
    for word in [
        "--seccomp-bpf",
        "-yy",
        "--kill-on-exit",
        "abbrev=!pipe,pipe2",
    ] {
        assert!(argv.iter().any(|arg| arg == word), "{word} is missing");
    }
    assert!(argv.windows(2).any(|pair| pair == ["-s", "0"]));
}

#[test]
fn an_optional_case_tracer_keeps_the_narrow_filter_without_owning_the_payload() {
    let trace = Trace::start(
        "/fixture".into(),
        None,
        super::super::mode::Setup::Case {
            root: "/fixture".into(),
            helper: "/fixture/fastgate".into(),
            program: "/fixture/test".into(),
        },
    )
    .unwrap();
    let general = trace.prefix();
    let mut expected = general.clone();
    expected.insert(2, "-D".to_owned());
    expected.retain(|word| word != "--kill-on-exit" && word != "--seccomp-bpf");
    assert_eq!(trace.detached_prefix(), expected);
    assert!(general.iter().any(|word| word == "--kill-on-exit"));
    assert!(general.iter().any(|word| word == "--seccomp-bpf"));
}

#[test]
fn a_narrow_recorder_refuses_a_launch_that_is_not_closed() {
    let mut recorder = Recorder::new(
        Policy::project("/fixture".into()),
        RunIdentity {
            run_id: "run".into(),
            target: "target".into(),
            lane: "whole".into(),
        },
    );
    recorder.narrow();
    // A host without the pinned tracer refuses for that reason before the launch is checked.
    let tracer = tracer_supported().unwrap_or(false);
    assert!(recorder.begin(None).expect("no probe timeout").is_none());
    let evidence = recorder.finish();
    let expected = if tracer {
        Unkeyable::UnsupportedOperation("a narrow trace without a closed launch".into())
    } else {
        Unkeyable::TracerUnavailable
    };
    assert!(
        evidence.unkeyable().contains(&expected),
        "{:?}",
        evidence.unkeyable()
    );
    assert_eq!(evidence.questions(), Err(expected));
}

#[test]
fn a_recorder_in_two_modes_refuses_its_evidence() {
    let mut recorder = Recorder::new(
        Policy::project("/fixture".into()),
        RunIdentity {
            run_id: "run".into(),
            target: "target".into(),
            lane: "whole".into(),
        },
    );
    recorder.ordinary();
    recorder.narrow();
    assert!(
        recorder
            .finish()
            .unkeyable()
            .contains(&Unkeyable::UnsupportedOperation(
                "a recorder asked for two recording modes".into()
            ))
    );
}

#[test]
fn several_scratch_directories_reach_only_a_narrow_trace() {
    let mut recorder = Recorder::new(
        Policy::project("/fixture".into()),
        RunIdentity {
            run_id: "run".into(),
            target: "target".into(),
            lane: "whole".into(),
        },
    );
    recorder.scratch("/fixture/target".into());
    recorder.scratch("/home/user/.cargo".into());
    // A host without the pinned tracer refuses for that reason before the setup is read.
    let tracer = tracer_supported().unwrap_or(false);
    assert!(recorder.begin(None).expect("no probe timeout").is_none());
    let expected = if tracer {
        Unkeyable::UnsupportedOperation("several scratch directories outside a narrow trace".into())
    } else {
        Unkeyable::TracerUnavailable
    };
    assert!(recorder.finish().unkeyable().contains(&expected));
}
