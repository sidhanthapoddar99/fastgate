//! The narrow log's rules for calls that are not plain path questions: fanotify, sockets,
//! namespaces and a process's own `/proc` links.

use super::narrow::{END, START, asked, log, narrow, refusal, unsupported};
use super::*;

#[test]
fn launch_attribute_syscalls_cannot_read_another_tasks_state() {
    for call in [
        "prlimit64(5000, RLIMIT_FSIZE, NULL, {rlim_cur=2048, rlim_max=4096}) = 0",
        "capget({version=_LINUX_CAPABILITY_VERSION_3, pid=5000}, NULL) = 0",
    ] {
        let why = refusal(&format!("1 {call}\n"));
        assert_eq!(why, unsupported("a launch-attribute call for another task"));
    }
    log("1 prlimit64(0, RLIMIT_FSIZE, NULL, {rlim_cur=2048, rlim_max=4096}) = 0\n");
}

#[test]
fn an_own_fd_alias_cannot_reopen_an_unlinked_input() {
    let why = refusal(concat!(
        "1 openat(AT_FDCWD</p>, \"config\", O_RDONLY) = 7</p/config>\n",
        "1 unlink(\"/p/config\") = 0\n",
        "1 openat(AT_FDCWD</p>, \"/proc/self/fd/7\", O_RDONLY) = 8</p/config>(deleted)\n",
    ));
    assert_eq!(why, unsupported("a /proc link the log cannot place"));
}

#[test]
fn a_successful_fanotify_init_keeps_the_log() {
    let log = narrow(
        "1 fanotify_init(FAN_CLASS_NOTIF|FAN_REPORT_FID, O_RDONLY) = 3<anon_inode:[fanotify]>\n",
    )
    .into_questions(Some(0));
    assert!(log.is_ok(), "{log:?}");
    assert_eq!(log.unwrap().unmarked_groups(), 1);
}

#[test]
fn a_fanotify_mark_refuses_the_log_and_a_failed_init_does_not() {
    let failed =
        log("1 fanotify_init(FAN_CLASS_CONTENT, O_RDONLY) = -1 EPERM (Operation not permitted)\n");
    assert_eq!(failed.unmarked_groups(), 0);
    for result in ["0", "-1 ENOENT (No such file or directory)"] {
        let events = format!(
            "1 fanotify_init(FAN_CLASS_NOTIF|FAN_REPORT_FID, O_RDONLY) = 3<anon_inode:[fanotify]>\n\
             1 fanotify_mark(3<anon_inode:[fanotify]>, FAN_MARK_ADD, FAN_ACCESS, AT_FDCWD</p>, \"/tmp\") = {result}\n"
        );
        assert_eq!(refusal(&events), unsupported("fanotify_mark"), "{result}");
    }
}

#[test]
fn clone3_with_a_new_mount_namespace_is_refused() {
    let child = "2 exit_group(0) = ?\n2 +++ exited with 0 +++\n";
    let why = refusal(&format!(
        "1 clone3({{flags=CLONE_NEWNS|CLONE_NEWUSER, exit_signal=SIGCHLD, stack=NULL, stack_size=0}}, 88) = 2\n{child}"
    ));
    assert_eq!(why, unsupported("clone3 with a namespace flag"));
    assert_eq!(
        refusal(
            "1 clone(child_stack=NULL, flags=CLONE_NEWNET|SIGCHLD) = -1 EPERM (Operation not permitted)\n"
        ),
        unsupported("clone with a namespace flag"),
    );
    assert_eq!(
        refusal("1 clone(child_stack=NULL, flags=CLONE_UNTRACED|SIGCHLD) = 2\n"),
        unsupported("clone with CLONE_UNTRACED"),
    );
    // A plain child keeps the log.
    log(&format!(
        "1 clone(child_stack=NULL, flags=CLONE_CHILD_CLEARTID|CLONE_CHILD_SETTID|SIGCHLD, child_tidptr=0x1) = 2\n{child}"
    ));
}

#[test]
fn a_connect_reaches_only_a_socket_the_run_bound() {
    let bound = concat!(
        "1 bind(3<UNIX-STREAM:[11]>, {sa_family=AF_UNIX, sun_path=\"srv.sock\"}, 11) = 0\n",
        "1 listen(3<UNIX-STREAM:[11,\"srv.sock\"]>, 1) = 0\n",
    );
    let log = log(&format!(
        "{bound}1 connect(4<UNIX-STREAM:[12]>, {{sa_family=AF_UNIX, sun_path=\"/p/srv.sock\"}}, 14) = 0\n\
         1 accept4(3<UNIX-STREAM:[11,\"srv.sock\"]>, {{sa_family=AF_UNIX}}, [110 => 2], SOCK_CLOEXEC) = 5<UNIX-STREAM:[13->12]>\n"
    ));
    let bind = &log.questions()[1];
    assert_eq!((bind.call, bind.act), ("bind", Act::Change));
    assert_eq!(bind.base, Base::Cwd("/p".into()));
    assert_eq!(bind.follow, Follow::NoFollow);
    for unbound in [
        "{sa_family=AF_UNIX, sun_path=\"/run/user/1000/bus\"}, 20) = 0",
        "{sa_family=AF_UNIX, sun_path=\"/var/run/nscd/socket\"}, 20) = -1 ENOENT (No such file or directory)",
        "{sa_family=AF_UNIX, sun_path=@\"other\"}, 8) = -1 ECONNREFUSED (Connection refused)",
    ] {
        let events = format!("{bound}1 connect(4<UNIX-STREAM:[12]>, {unbound}\n");
        assert_eq!(refusal(&events), Unkeyable::Network, "{unbound}");
    }
}

#[test]
fn an_ip_socket_is_reached_at_the_port_it_took() {
    let listener = concat!(
        "1 bind(3<TCP:[7]>, {sa_family=AF_INET, sin_port=htons(0), sin_addr=inet_addr(\"127.0.0.1\")}, 16) = 0\n",
        "1 getsockname(3<TCP:[127.0.0.1:45861]>, {sa_family=AF_INET, sin_port=htons(45861), sin_addr=inet_addr(\"127.0.0.1\")}, [16]) = 0\n",
        "1 bind(5<UDPv6:[9]>, {sa_family=AF_INET6, sin6_port=htons(5353), sin6_flowinfo=htonl(0), inet_pton(AF_INET6, \"::\", &sin6_addr), sin6_scope_id=0}, 28) = 0\n",
    );
    let to = |address: &str| format!("{listener}1 connect(4<TCP:[8]>, {address}, 16) = 0\n");
    log(&to(
        "{sa_family=AF_INET, sin_port=htons(45861), sin_addr=inet_addr(\"127.0.0.1\")}",
    ));
    log(&format!(
        "{listener}1 sendto(6<UDPv6:[10]>, \"\"..., 1, 0, {{sa_family=AF_INET6, sin6_port=htons(5353), sin6_flowinfo=htonl(0), inet_pton(AF_INET6, \"::1\", &sin6_addr), sin6_scope_id=0}}, 28) = 1\n\
         1 sendto(4<TCP:[127.0.0.1:33774->127.0.0.1:45861]>, \"\"..., 1, 0, NULL, 0) = 1\n"
    ));
    for unbound in [
        "{sa_family=AF_INET, sin_port=htons(45862), sin_addr=inet_addr(\"127.0.0.1\")}",
        "{sa_family=AF_INET, sin_port=htons(45861), sin_addr=inet_addr(\"10.0.0.2\")}",
        "{sa_family=AF_INET, sin_port=htons(5353), sin_addr=inet_addr(\"127.0.0.1\")}",
        "{sa_family=AF_UNSPEC}",
    ] {
        assert_eq!(refusal(&to(unbound)), Unkeyable::Network, "{unbound}");
    }
}

#[test]
fn messages_to_the_kernel_or_unseen_addresses_are_refused() {
    let netlink = "{nl_family=AF_NETLINK, nl_pid=0, nl_groups=00000000}";
    for events in [
        format!("1 sendto(3<NETLINK:[1]>, \"\"..., 20, 0, {netlink}, 12) = 20\n"),
        format!("1 bind(3<NETLINK:[1]>, {netlink}, 12) = 0\n"),
        format!(
            "1 sendmsg(3<NETLINK:[1]>, {{msg_name={netlink}, msg_namelen=12, msg_iov=[...], msg_iovlen=1, msg_controllen=0, msg_flags=0}}, 0) = 20\n"
        ),
    ] {
        assert_eq!(refusal(&events), Unkeyable::Network, "{events}");
    }
    assert_eq!(
        refusal("1 sendmmsg(3<UNIX:[1->2]>, [...], 2, 0) = 2\n"),
        unsupported("sendmmsg, whose addresses strace does not print")
    );
    log(concat!(
        "1 socketpair(AF_UNIX, SOCK_STREAM|SOCK_CLOEXEC, 0, [...]) = 0\n",
        "1 bind(3<UNIX:[1]>, {sa_family=AF_UNIX}, 2) = 0\n",
        "1 sendmsg(3<UNIX-STREAM:[1->2]>, {msg_name=NULL, msg_namelen=0, msg_iov=[...], msg_iovlen=1, msg_controllen=0, msg_flags=0}, 0) = 1\n",
        "1 recvfrom(4<UNIX-STREAM:[2->1]>, \"\"..., 8, 0, NULL, NULL) = 1\n",
    ));
}

#[test]
fn a_socket_whose_default_peer_is_the_kernel_refuses_the_log() {
    for events in [
        concat!(
            "1 socket(AF_NETLINK, SOCK_RAW|SOCK_CLOEXEC, NETLINK_ROUTE) = 3<NETLINK:[4]>\n",
            "1 sendto(3<NETLINK:[4]>, \"\"..., 32, 0, NULL, 0) = 32\n",
            "1 recvfrom(3<NETLINK:[ROUTE:4]>, \"\"..., 65536, 0, NULL, NULL) = 3020\n",
        ),
        "1 socket(AF_NETLINK, SOCK_RAW, NETLINK_SOCK_DIAG) = 3<NETLINK:[5]>\n",
        "1 socket(AF_PACKET, SOCK_RAW, htons(ETH_P_ALL)) = 3<PACKET:[6]>\n",
        "1 socket(0x2c /* AF_??? */, SOCK_STREAM, 0) = 3<socket:[7]>\n",
        "1 socketpair(AF_TIPC, SOCK_SEQPACKET, 0, [3<TIPC:[8]>, 4<TIPC:[9]>]) = 0\n",
    ] {
        assert_eq!(refusal(events), Unkeyable::Network, "{events}");
    }
    log(concat!(
        "1 socket(AF_UNIX, SOCK_STREAM|SOCK_CLOEXEC, 0) = 3<UNIX-STREAM:[1]>\n",
        "1 socket(AF_INET6, SOCK_DGRAM, IPPROTO_IP) = 4<UDPv6:[2]>\n",
        "1 socket(AF_INET, SOCK_STREAM, IPPROTO_TCP) = 5<TCP:[3]>\n",
        "1 socketpair(AF_UNIX, SOCK_STREAM, 0, [6<UNIX-STREAM:[4->5]>, 7<UNIX-STREAM:[5->4]>]) = 0\n",
        // A family the machine does not offer made no socket.
        "1 socket(AF_NETLINK, SOCK_RAW, NETLINK_ROUTE) = -1 EAFNOSUPPORT (Address family not supported by protocol)\n",
    ));
}

#[test]
fn a_received_descriptor_refuses_the_log() {
    let header = |control: &str| {
        format!(
            "1 recvmsg(5<UNIX-STREAM:[2->1]>, {{msg_name=NULL, msg_namelen=0, msg_iov=[...], msg_iovlen=1, {control}msg_flags=0}}, 0) = 1\n"
        )
    };
    let rights = "msg_control=[{cmsg_len=20, cmsg_level=SOL_SOCKET, cmsg_type=SCM_RIGHTS, cmsg_data=[...]}], msg_controllen=24, ";
    assert_eq!(refusal(&header(rights)), unsupported("descriptor passing"));
    let hidden = unsupported("recvmsg control data strace did not print");
    assert_eq!(
        refusal(&header("msg_control=0x7ffc0, msg_controllen=24, ")),
        hidden
    );
    assert_eq!(
        refusal("1 recvmsg(5<UNIX-STREAM:[2->1]>, 0x7ffc0, 0) = 1\n"),
        hidden
    );
    assert_eq!(
        refusal("1 recvmmsg(4<UNIX:[2->1]>, [...], 2, MSG_DONTWAIT, NULL) = 2\n"),
        unsupported("recvmmsg, whose messages strace does not print")
    );
    log(&header(
        "msg_control=[{cmsg_len=28, cmsg_level=SOL_SOCKET, cmsg_type=SCM_CREDENTIALS, cmsg_data={pid=1, uid=1000, gid=1000}}], msg_controllen=32, ",
    ));
    log(&header("msg_controllen=0, "));
    log(
        "1 recvmmsg(4<UNIX:[2->1]>, [...], 2, MSG_DONTWAIT, NULL) = -1 EAGAIN (Resource temporarily unavailable)\n",
    );
}

#[test]
fn a_proc_root_or_cwd_path_starts_where_the_link_leads() {
    let questions = asked(concat!(
        "1 openat(AT_FDCWD</p>, \"/proc/self/root/etc/hosts\", O_RDONLY) = 3</etc/hosts>\n",
        "1 newfstatat(AT_FDCWD</p>, \"/proc/thread-self/root/missing\", 0x1, 0) = -1 ENOENT (No such file or directory)\n",
        "1 access(\"/proc/1/cwd/src/lib.rs\", R_OK) = 0\n",
        "1 newfstatat(AT_FDCWD</p>, \"/proc/self/cwd\", 0x1, 0) = 0\n",
        "1 readlink(\"/proc/self/root\", \"\"..., 4096) = 1\n",
    ));
    assert_eq!(questions.len(), 4, "{questions:#?}");
    assert_eq!(
        (&questions[0].base, questions[0].path.as_path()),
        (&Base::Root, Path::new("/etc/hosts"))
    );
    assert_eq!(questions[0].kernel, Some(Kernel::Path("/etc/hosts".into())));
    assert_eq!(questions[1].path, Path::new("/missing"));
    assert_eq!(questions[1].outcome, Outcome::Error("ENOENT".into()));
    assert_eq!(
        (&questions[2].base, questions[2].path.as_path()),
        (&Base::Cwd("/p".into()), Path::new("src/lib.rs"))
    );
    assert_eq!(
        (&questions[3].base, questions[3].path.as_path()),
        (&Base::Cwd("/p".into()), Path::new(""))
    );
}

#[test]
fn a_proc_descriptor_link_takes_the_kernels_name_or_is_refused() {
    let questions = asked(concat!(
        "1 openat(AT_FDCWD</p>, \"a.ts\", O_RDONLY|O_CLOEXEC) = 3</p/a.ts>\n",
        "1 readlink(\"/proc/self/fd/3\", \"\"..., 4096) = 7\n",
        "1 readlink(\"/proc/self/exe\", \"\"..., 4096) = 13\n",
        "1 openat(AT_FDCWD</p>, \"/proc/self/fd/3\", O_RDONLY) = 4</p/a.ts>\n",
        "1 openat(AT_FDCWD</p>, \"/proc/self/exe\", O_RDONLY|O_CLOEXEC) = 5</usr/bin/tool>\n",
        "1 openat(AT_FDCWD</p>, \"/proc/self/fd/1\", O_WRONLY) = 6<pipe:[9]>\n",
        "1 openat(AT_FDCWD</p>, \"/proc/self/maps\", O_RDONLY|O_CLOEXEC) = 7</proc/1/maps>\n",
    ));
    let named: Vec<_> = questions.iter().map(|q| q.path.as_path()).collect();
    assert_eq!(
        named,
        [
            Path::new("a.ts"),
            Path::new("/p/a.ts"),
            Path::new("/usr/bin/tool")
        ]
    );
    for events in [
        "1 newfstatat(AT_FDCWD</p>, \"/proc/self/fd/3\", 0x1, 0) = 0\n",
        "1 execve(\"/proc/self/exe\", [...], 0x0) = 0\n",
        "1 openat(AT_FDCWD</p>, \"/proc/self/fd/3/x\", O_RDONLY) = 4</p/d/x>\n",
        "1 openat(AT_FDCWD</p>, \"/proc/self/../self/root/x\", O_RDONLY) = 4</x>\n",
    ] {
        assert_eq!(
            refusal(events),
            unsupported("a /proc link the log cannot place"),
            "{events}"
        );
    }
}

#[test]
fn a_path_in_another_processs_proc_directory_is_refused() {
    let foreign = unsupported("a path in the /proc directory of another process");
    for events in [
        "1 openat(AT_FDCWD</p>, \"/proc/4242/root/etc/hosts\", O_RDONLY) = 3</etc/hosts>\n",
        "1 openat(4</proc/4242>, \"status\", O_RDONLY) = 3</proc/4242/status>\n",
        "1 readlink(\"/proc/self/task/4242/cwd\", \"\"..., 4096) = 2\n",
    ] {
        assert_eq!(refusal(events), foreign, "{events}");
    }
    // Machine-wide entries are no process's, and stay as asked.
    assert_eq!(
        asked("1 openat(AT_FDCWD</p>, \"/proc/cpuinfo\", O_RDONLY) = 3</proc/cpuinfo>\n")[0].path,
        Path::new("/proc/cpuinfo")
    );
}

#[test]
fn own_maps_and_memory_counters_are_not_question_paths() {
    let questions = asked(concat!(
        "1 openat(AT_FDCWD</p>, \"/proc/self/maps\", O_RDONLY) = 3</proc/1/maps>\n",
        "1 openat(AT_FDCWD</p>, \"/proc/thread-self/statm\", O_RDONLY) = 4</proc/1/task/1/statm>\n",
        "1 newfstatat(AT_FDCWD</p>, \"/proc/self/fd/\", 0x1, 0) = 0\n",
    ));
    assert!(questions.is_empty(), "{questions:#?}");
}

#[test]
fn a_forked_childs_proc_directory_is_foreign_even_inside_the_recorded_tree() {
    let events = concat!(
        "1 clone(child_stack=NULL, flags=SIGCHLD) = 2\n",
        "1 readlink(\"/proc/2/cwd\", \"\"..., 4096) = 2\n",
        "2 +++ exited with 0 +++\n",
    );
    assert_eq!(
        refusal(events),
        unsupported("a path in the /proc directory of another process")
    );
}

#[test]
fn a_thread_can_read_its_thread_groups_own_proc_directory() {
    let questions = asked(concat!(
        "1 clone(child_stack=NULL, flags=CLONE_THREAD|CLONE_VM|CLONE_SIGHAND) = 2\n",
        "2 openat(AT_FDCWD</p>, \"/proc/1/maps\", O_RDONLY) = 3</proc/1/maps>\n",
        "2 +++ exited with 0 +++\n",
    ));
    assert!(questions.is_empty(), "{questions:#?}");
}

#[test]
fn a_write_to_own_proc_state_refuses_before_the_noise_projection() {
    let events =
        "1 openat(AT_FDCWD</p>, \"/proc/self/statm\", O_WRONLY) = -1 EACCES (Permission denied)\n";
    assert_eq!(refusal(events), unsupported("a write to a pseudo-file"));
}

#[test]
fn only_the_measured_cgroups_scope_and_ancestors_are_projected() {
    let mut log = log(concat!(
        "1 openat(AT_FDCWD</p>, \"/proc/self/cgroup\", O_RDONLY) = 3</proc/1/cgroup>\n",
        "1 openat(AT_FDCWD</p>, \"/sys/fs/cgroup/unit/payload/memory.max\", O_RDONLY) = 4</sys/fs/cgroup/unit/payload/memory.max>\n",
        "1 openat(AT_FDCWD</p>, \"/sys/fs/cgroup/unit/cpu.max\", O_RDONLY) = -1 ENOENT (No such file or directory)\n",
        "1 openat(AT_FDCWD</p>, \"/sys/fs/cgroup/peer/cpu.max\", O_RDONLY) = 5</sys/fs/cgroup/peer/cpu.max>\n",
        "1 openat(AT_FDCWD</p>, \"/sys/fs/cgroup/unit/cgroup.procs\", O_RDONLY) = 6</sys/fs/cgroup/unit/cgroup.procs>\n",
    ));
    log.bind_recorded_launch(Path::new("/unit/payload"), [9; 32], None);
    assert_eq!(log.projected_openings().len(), 2);
    assert_eq!(log.recorded_launches(), Some([[9; 32]].as_slice()));
    let names: Vec<_> = log.questions()[1..]
        .iter()
        .map(|q| q.path.as_path())
        .collect();
    assert_eq!(
        names,
        [
            Path::new("/sys/fs/cgroup/peer/cpu.max"),
            Path::new("/sys/fs/cgroup/unit/cgroup.procs")
        ]
    );
}

#[test]
fn a_tool_that_changes_its_launch_state_cannot_project_its_status_read() {
    let read = "1 openat(AT_FDCWD</p>, \"/proc/self/status\", O_RDONLY) = 3</proc/1/status>\n";
    let mut unchanged = log(read);
    let mut changed = log(&format!("1 umask(077) = 022\n{read}"));
    let mut changed_after_open = log(&format!("{read}1 umask(077) = 022\n"));
    unchanged.bind_recorded_launch(Path::new("/"), [1; 32], None);
    changed.bind_recorded_launch(Path::new("/"), [1; 32], None);
    changed_after_open.bind_recorded_launch(Path::new("/"), [1; 32], None);
    assert_eq!(unchanged.questions().len(), 1);
    assert_eq!(changed.questions()[1].path, Path::new("/proc/self/status"));
    assert_eq!(
        changed_after_open.questions()[1].path,
        Path::new("/proc/self/status")
    );
}

#[test]
fn the_recipe_includes_timer_slack_measured_before_the_payload_exec() {
    let make = |slack: &str| {
        let mut questions = log(&format!(
            "{slack}1 execve(\"/bin/check\", [\"check\"], 0x1 /* 0 vars */) = 0\n"
        ));
        questions.bind_recorded_launch(Path::new("/"), [1; 32], Some(1));
        questions.recorded_launches().map(<[_]>::to_vec)
    };
    let a = make("1 prctl(PR_GET_TIMERSLACK) = 50000\n").unwrap();
    let b = make("1 prctl(PR_GET_TIMERSLACK) = 100000\n").unwrap();
    assert_ne!(a, b);
    assert!(make("").is_none());
}

#[test]
fn the_measured_payload_exec_follows_failed_path_candidates() {
    let mut questions = log(concat!(
        "1 prctl(PR_GET_TIMERSLACK) = 50000\n",
        "1 execve(\"/missing/sh\", [\"sh\"], 0x1 /* 0 vars */) = -1 ENOENT (No such file or directory)\n",
        "1 execve(\"/usr/bin/sh\", [\"sh\"], 0x1 /* 0 vars */) = 0\n",
    ));
    questions.bind_recorded_launch(Path::new("/"), [1; 32], Some(1));
    let exec = questions.recorded_payload_exec().unwrap();
    assert_eq!(exec.path, Path::new("/usr/bin/sh"));
    let missing = &questions.questions()[0];
    assert_eq!(missing.path, Path::new("/missing/sh"));
    assert_eq!(missing.outcome.errno(), Some("ENOENT"));
}

#[test]
fn ignored_create_flags_on_a_path_open_do_not_make_an_output() {
    let questions =
        log("1 openat(AT_FDCWD</p>, \"link\", O_PATH|O_CREAT|O_EXCL, 0666) = 3</p/original>\n");
    assert!(questions.outputs().is_empty());
    let open = &questions.questions()[1];
    assert_eq!(open.act, crate::Act::Open);
    assert_eq!(open.follow, crate::Follow::Follow);
}

#[test]
fn changed_dumpability_with_a_proc_metadata_read_withholds_launch_proof() {
    let mut questions = log(concat!(
        "1 prctl(PR_SET_DUMPABLE, SUID_DUMP_DISABLE) = 0\n",
        "1 openat(AT_FDCWD</p>, \"/proc/self/maps\", O_RDONLY) = 4</proc/1/maps>\n",
        "1 fstat(4</proc/1/maps>, {st_mode=S_IFREG|0444, ...}) = 0\n"
    ));
    questions.bind_recorded_launch(Path::new("/"), [1; 32], None);
    assert!(questions.recorded_launches().is_none());
}

#[test]
fn audit_and_ordinary_readings_keep_their_rules() {
    let audit = |events: &str| {
        read(
            Cursor::new(format!("{START}{events}{END}")),
            Path::new("/p"),
            None,
        )
    };
    let fanotify =
        "1 fanotify_init(FAN_CLASS_NOTIF|FAN_REPORT_FID, O_RDONLY) = 3<anon_inode:[fanotify]>\n";
    assert!(
        audit(fanotify)
            .faults
            .contains(&unsupported("fanotify_init"))
    );
    let namespace = "1 clone3({flags=CLONE_NEWNS, exit_signal=SIGCHLD, stack=NULL, stack_size=0}, 88) = 2\n2 +++ exited with 0 +++\n";
    assert!(audit(namespace).faults.is_empty());
    let connect = "1 bind(3<UNIX:[1]>, {sa_family=AF_UNIX, sun_path=\"/p/s\"}, 5) = 0\n1 connect(4<UNIX:[2]>, {sa_family=AF_UNIX, sun_path=\"/p/s\"}, 5) = 0\n";
    assert!(audit(connect).faults.contains(&Unkeyable::Network));
}

const GO_BOOT_READS: &str = concat!(
    "1 openat(AT_FDCWD</p>, \"/sys/kernel/mm/transparent_hugepage/hpage_pmd_size\", O_RDONLY) = 3</sys/kernel/mm/transparent_hugepage/hpage_pmd_size>\n",
    "1 openat(AT_FDCWD</p>, \"/proc/self/cgroup\", O_RDONLY|O_CLOEXEC) = 3</proc/1/cgroup>\n",
    "1 openat(AT_FDCWD</p>, \"/proc/self/mountinfo\", O_RDONLY|O_CLOEXEC) = 3</proc/1/mountinfo>\n",
    "1 openat(AT_FDCWD</p>, \"/sys/fs/cgroup/unit/worker/cpu.max\", O_RDONLY|O_CLOEXEC) = -1 ENOENT (No such file or directory)\n",
);

#[test]
fn the_first_go_cpu_probe_names_the_measured_cgroup() {
    let mut questions = log(GO_BOOT_READS);
    questions.bind_recorded_launch(Path::new("/unit/worker"), [1; 32], None);
    assert_eq!(questions.go_startup_probes(), [(0, 3)]);
    assert!(
        questions
            .questions()
            .iter()
            .any(|q| q.path == Path::new("/proc/self/mountinfo"))
    );
}

#[test]
fn an_open_before_the_go_probe_stops_startup_recognition() {
    let open = "1 openat(AT_FDCWD</p>, \"config\", O_RDONLY) = 3</p/config>\n";
    for fixture in [
        format!("{open}{GO_BOOT_READS}"),
        GO_BOOT_READS.replace("/unit/worker", "/unit/other"),
    ] {
        let mut questions = log(&fixture);
        questions.bind_recorded_launch(Path::new("/unit/worker"), [1; 32], None);
        assert!(questions.go_startup_probes().is_empty());
    }
}

#[test]
fn a_later_mountinfo_read_cannot_join_the_go_probe() {
    let repeated = "1 openat(AT_FDCWD</p>, \"/proc/self/mountinfo\", O_RDONLY|O_CLOEXEC) = 3</proc/1/mountinfo>\n";
    let mut questions = log(&format!("{GO_BOOT_READS}{repeated}"));
    questions.bind_recorded_launch(Path::new("/unit/worker"), [1; 32], None);
    assert_eq!(questions.go_startup_probes(), [(0, 3)]);
    assert_eq!(
        questions
            .questions()
            .iter()
            .filter(|q| q.path == Path::new("/proc/self/mountinfo"))
            .count(),
        2
    );
}
