use super::*;

pub(super) const START: &str = "1 execve(\"/usr/bin/tool\", [...], 0x0) = 0\n";
pub(super) const END: &str = "1 +++ exited with 0 +++\n";

pub(super) fn narrow(events: &str) -> Parsed {
    narrow_in(events, &[])
}

/// The stream read with `scratch` declared, where the run may rewrite what it finds.
pub(super) fn narrow_in(events: &str, scratch: &[&str]) -> Parsed {
    decode_narrow(
        Cursor::new(format!("{START}{events}{END}")),
        Path::new("/p"),
        "/checkout".into(),
        scratch.iter().map(PathBuf::from).collect(),
        None,
        None,
    )
}

pub(super) fn log(events: &str) -> QuestionLog {
    narrow(events)
        .into_questions(Some(0))
        .expect("a complete narrow log")
}

#[test]
fn private_tmpdir_records_symlink_text_and_unfinished_call_order() {
    let root = Path::new("/lease/data");
    let events = concat!(
        "1 symlinkat(\"../../checkout/source\", AT_FDCWD, \"/lease/data/alias\" <unfinished ...>\n",
        "1 <... symlinkat resumed>) = 0\n",
        "1 unlink(\"/lease/data/alias\") = 0\n"
    );
    let log = decode_narrow(
        Cursor::new(format!("{START}{events}{END}")),
        Path::new("/checkout"),
        "/checkout".into(),
        Vec::new(),
        Some(PrivateScratch::Lease(root.into())),
        None,
    )
    .into_questions(Some(0))
    .expect("a complete private scratch trace");
    let link = log
        .questions()
        .iter()
        .find(|q| q.call == "symlinkat")
        .unwrap();
    assert_eq!(log.private_scratch(), Some(root));
    assert_eq!(
        log.scratch_symlink(link.order),
        Some(Path::new("../../checkout/source"))
    );
    assert!(log.scratch_call_start(link.order) < link.order);
    assert!(
        narrow(events)
            .into_questions(Some(0))
            .unwrap()
            .private_scratch()
            .is_none()
    );
}

#[test]
fn private_tmpdir_cannot_hide_a_symlink_target_with_a_forbidden_name() {
    let events = "1 symlink(\"../.env\", \"/lease/data/alias\") = 0\n";
    let log = decode_narrow(
        Cursor::new(format!("{START}{events}{END}")),
        Path::new("/checkout"),
        "/checkout".into(),
        Vec::new(),
        Some(PrivateScratch::Lease("/lease/data".into())),
        None,
    );
    assert_eq!(log.into_questions(Some(0)), Err(Unkeyable::ForbiddenPath));
}

/// The questions after the first process's own exec.
pub(super) fn asked(events: &str) -> Vec<Question> {
    let log = log(events);
    assert_eq!(log.questions()[0].act, Act::Exec);
    log.questions()[1..].to_vec()
}

pub(super) fn refusal(events: &str) -> Unkeyable {
    narrow(events)
        .into_questions(Some(0))
        .expect_err("a refused narrow log")
}

pub(super) fn unsupported(why: &str) -> Unkeyable {
    Unkeyable::UnsupportedOperation(why.into())
}

fn error(name: &str) -> Outcome {
    Outcome::Error(name.into())
}

#[test]
fn access_probes_preserve_the_permission_mask_and_lookup_flags() {
    use fastgate_tree::AccessMode;
    let questions = asked(concat!(
        "1 access(\"name\", F_OK) = 0\n",
        "1 faccessat(AT_FDCWD</p>, \"name\", R_OK|W_OK) = 0\n",
        "1 faccessat2(AT_FDCWD</p>, \"name\", X_OK, AT_EACCESS|AT_SYMLINK_NOFOLLOW) = 0\n",
        "1 faccessat2(AT_FDCWD</p>, \"name\", F_OK, AT_EMPTY_PATH) = 0\n",
    ));
    assert_eq!(
        questions[0].access_request(),
        Some(crate::AccessRequest::Exists)
    );
    assert_eq!(
        questions[1].access_request(),
        AccessMode::from_bits(6).map(crate::AccessRequest::Permission)
    );
    assert_eq!(
        questions[2].access_request(),
        Some(crate::AccessRequest::Permission(AccessMode::EXECUTE))
    );
    assert_eq!(questions[2].follow, Follow::NoFollow);
    assert_eq!(questions[3].access_request(), None);
}

#[test]
fn access_probes_after_credential_or_policy_changes_are_refused() {
    for change in [
        "1 setfsuid(1234) = 1000\n",
        "1 landlock_restrict_self(3, 0) = 0\n",
    ] {
        let events = format!("{change}1 access(\"name\", X_OK) = 0\n");
        assert_eq!(
            refusal(&events),
            unsupported("an access probe under a changed security context")
        );
    }
}

#[test]
fn a_seccomp_filter_install_after_an_access_probe_still_refuses_the_trace() {
    let events = concat!(
        "1 access(\"name\", X_OK) = 0\n",
        "1 seccomp(SECCOMP_SET_MODE_FILTER, SECCOMP_FILTER_FLAG_TSYNC, 0x7fff) = 0\n",
    );
    assert_eq!(refusal(events), unsupported("seccomp"));
}

#[test]
fn access_after_reasserting_the_measured_ids_has_the_same_security_context() {
    let events = concat!(
        "1 setgid(1000) = 0\n",
        "1 setuid(1000) = 0\n",
        "1 access(\"name\", X_OK) = 0\n",
    );
    let log = log(events);
    assert!(log.verify_access_context(Some((1000, 1000))).is_ok());
    assert!(log.verify_access_context(Some((1000, 1001))).is_err());
    assert!(log.verify_access_context(None).is_err());
}

#[test]
fn an_access_probe_of_an_unnamed_descriptor_is_refused() {
    let events =
        "1 faccessat2(3<pipe:[1]>, \"\", X_OK, AT_EMPTY_PATH) = -1 EACCES (Permission denied)\n";
    assert_eq!(
        refusal(events),
        unsupported("an access probe of an unnamed descriptor")
    );
}

#[test]
fn each_failed_lookup_keeps_its_exact_errno() {
    let questions = asked(concat!(
        "1 newfstatat(AT_FDCWD</p>, \"file/x\", 0x7ffd, 0) = -1 ENOTDIR (Not a directory)\n",
        "1 openat(AT_FDCWD</p>, \"secret\", O_RDONLY|O_CLOEXEC) = -1 EACCES (Permission denied)\n",
        "1 openat(AT_FDCWD</p>, \"loop\", O_RDONLY|O_NOFOLLOW) = -1 ELOOP (Too many levels of symbolic links)\n",
        "1 access(\"missing\", R_OK) = -1 ENOENT (No such file or directory)\n",
        "1 readlink(\"link\", \"\"..., 4096) = 6\n",
    ));
    let outcomes: Vec<_> = questions.iter().map(|q| q.outcome.clone()).collect();
    assert_eq!(
        outcomes,
        [
            error("ENOTDIR"),
            error("EACCES"),
            error("ELOOP"),
            error("ENOENT"),
            Outcome::Ok
        ]
    );
    assert_eq!(questions[2].follow, Follow::NoFollow);
    assert_eq!(questions[2].flags, "O_RDONLY|O_NOFOLLOW");
    assert!(questions[2].flag("O_NOFOLLOW") && !questions[2].flag("O_RDONLY|O_NOFOLLOW"));
}

#[test]
fn descriptor_metadata_changes_keep_the_kernel_name_and_outcome() {
    let questions = asked(concat!(
        "1 fchmod(3</p/mode>, 0644) = 0\n",
        "1 fchown(3</p/owner>, 1000, 1000) = 0\n",
        "1 fchown32(3</p/group>, 1000, 1001) = 0\n",
        "1 fsetxattr(3</p/attr>, \"user.name\", \"value\", 5, 0) = 0\n",
        "1 fremovexattr(3</p/attr>, \"user.missing\") = -1 ENODATA (No data available)\n",
    ));
    let expected = [
        ("fchmod", "/p/mode", Outcome::Ok),
        ("fchown", "/p/owner", Outcome::Ok),
        ("fchown32", "/p/group", Outcome::Ok),
        ("fsetxattr", "/p/attr", Outcome::Ok),
        ("fremovexattr", "/p/attr", error("ENODATA")),
    ];
    assert_eq!(questions.len(), expected.len());
    for (question, (call, name, outcome)) in questions.iter().zip(expected) {
        assert_eq!(question.call, call);
        assert_eq!(question.act, Act::Change);
        assert_eq!(question.base, Base::Descriptor(PathBuf::from(name)));
        assert!(question.path.as_os_str().is_empty());
        assert_eq!(question.outcome, outcome);
    }
}

#[test]
fn fchdir_moves_the_base_of_a_later_relative_call() {
    let questions = asked(concat!(
        "1 openat(AT_FDCWD</p>, \"sub\", O_RDONLY|O_DIRECTORY) = 3</p/sub>\n",
        "1 readlink(\"before\", \"\"..., 4096) = 1\n",
        "1 fchdir(3</p/sub>) = 0\n",
        "1 readlink(\"link\", \"\"..., 4096) = 1\n",
        "1 chdir(\"../other\") = 0\n",
        "1 access(\"f\", R_OK) = 0\n",
    ));
    assert_eq!(questions[1].base, Base::Cwd("/p".into()));
    assert_eq!(questions[2].act, Act::Chdir);
    assert_eq!(questions[2].base, Base::Descriptor("/p/sub".into()));
    assert!(questions[2].path.as_os_str().is_empty());
    assert_eq!(questions[3].base, Base::Cwd("/p/sub".into()));
    assert_eq!(questions[3].path, Path::new("link"));
    assert_eq!(questions[4].base, Base::Cwd("/p/sub".into()));
    // The log keeps the spelled change; the kernel resolved `..` against the directory then.
    assert_eq!(questions[5].base, Base::Cwd("/p/sub/../other".into()));
}

#[test]
fn a_directory_descriptor_and_at_fdcwd_give_the_kernel_name_as_the_base() {
    let questions = asked(concat!(
        "1 openat(4</p/src>, \"lib.rs\", O_RDONLY|O_CLOEXEC) = 5</p/src/lib.rs>\n",
        "1 newfstatat(AT_FDCWD</p/elsewhere>, \"x\", 0x1, AT_SYMLINK_NOFOLLOW) = -1 ENOENT (No such file or directory)\n",
        "1 statx(5</p/src/lib.rs>, \"\", AT_STATX_SYNC_AS_STAT|AT_EMPTY_PATH, STATX_ALL, {stx_mask=STATX_ALL, ...}) = 0\n",
        "1 openat(AT_FDCWD</p>, \"/etc/hosts\", O_RDONLY) = 6</etc/hosts>\n",
    ));
    assert_eq!(questions[0].base, Base::Descriptor("/p/src".into()));
    assert_eq!(
        questions[0].kernel,
        Some(Kernel::Path("/p/src/lib.rs".into()))
    );
    assert_eq!(questions[1].base, Base::Cwd("/p/elsewhere".into()));
    assert_eq!(questions[1].follow, Follow::NoFollow);
    assert_eq!(questions[2].base, Base::Descriptor("/p/src/lib.rs".into()));
    assert!(questions[2].flag("AT_EMPTY_PATH"));
    assert_eq!(questions[2].kernel, None);
    assert_eq!(questions[3].base, Base::Root);
    assert_eq!(questions[3].base.directory(), Path::new("/"));
}

#[test]
fn statx_rejecting_an_empty_path_asks_nothing_about_the_base_directory() {
    let questions = asked(concat!(
        "1 statx(AT_FDCWD</p>, \"\", AT_STATX_SYNC_AS_STAT, STATX_BASIC_STATS, 0x1) = -1 ENOENT (No such file or directory)\n",
        "1 statx(4</p/sub>, \"\", AT_STATX_SYNC_AS_STAT, STATX_BASIC_STATS, 0x1) = -1 ENOENT (No such file or directory)\n",
        "1 statx(4</p/sub>, \"\", AT_STATX_SYNC_AS_STAT|AT_EMPTY_PATH, STATX_BASIC_STATS, 0x1) = 0\n",
        "1 statx(AT_FDCWD</p>, \"absent\", AT_STATX_SYNC_AS_STAT, STATX_BASIC_STATS, 0x1) = -1 ENOENT (No such file or directory)\n",
    ));
    let [descriptor, missing] = questions.as_slice() else {
        panic!("expected a descriptor query and a nonempty path lookup: {questions:?}");
    };
    assert_eq!(descriptor.base, Base::Descriptor("/p/sub".into()));
    assert!(descriptor.path.as_os_str().is_empty());
    assert!(descriptor.flag("AT_EMPTY_PATH"));
    assert!(descriptor.outcome.is_ok());
    assert_eq!(missing.path, Path::new("absent"));
    assert_eq!(missing.outcome.errno(), Some("ENOENT"));
}

#[test]
fn a_descriptor_the_tree_made_without_a_name_asks_nothing() {
    let questions = asked(concat!(
        "1 statx(1<pipe:[77]>, \"\", AT_STATX_SYNC_AS_STAT|AT_EMPTY_PATH, STATX_ALL, {stx_mask=STATX_ALL, ...}) = 0\n",
        "1 statx(AT_FDCWD, NULL, AT_STATX_SYNC_AS_STAT, STATX_ALL, NULL) = -1 EFAULT (Bad address)\n",
        "1 openat(AT_FDCWD</p>, \"/tmp\", O_RDWR|O_TMPFILE, 0600) = 7</tmp/#1234>(deleted)\n",
        "1 ftruncate(7</tmp/#1234>(deleted), 10) = 0\n",
        "1 getdents64(8</p/dir>, 0x1 /* 2 entries */, 32768) = 48\n",
    ));
    assert_eq!(questions.len(), 1, "{questions:#?}");
    assert_eq!(questions[0].act, Act::List);
    assert_eq!(questions[0].base, Base::Descriptor("/p/dir".into()));
    // An O_TMPFILE file never had a name, so it is the run's own output.
    let log =
        log("1 openat(AT_FDCWD</p>, \"/tmp\", O_RDWR|O_TMPFILE, 0600) = 7</tmp/#1234>(deleted)\n");
    assert_eq!(log.outputs().len(), 1);
    assert_eq!(
        log.outputs()[0].kernel,
        Some(Kernel::Deleted("/tmp/#1234".into()))
    );
    assert_eq!(log.outputs()[0].follow, Follow::Follow);
}

#[test]
fn links_follow_by_call_and_flags() {
    // The rewrites of `old` and `c` are allowed in declared scratch.
    let log = narrow_in(
        concat!(
            "1 lstat(\"a\", 0x1) = 0\n",
            "1 stat(\"a\", 0x1) = 0\n",
            "1 lstat(\"new\", 0x1) = -1 ENOENT (No such file or directory)\n",
            "1 openat(AT_FDCWD</p>, \"new\", O_WRONLY|O_CREAT|O_EXCL, 0644) = 3</p/new>\n",
            "1 openat(AT_FDCWD</p>, \"old\", O_WRONLY|O_CREAT|O_TRUNC, 0644) = 4</p/old>\n",
            "1 execveat(5</p/bin>, \"tool\", [...], 0x0, AT_SYMLINK_NOFOLLOW) = -1 ELOOP (Too many levels of symbolic links)\n",
            "1 linkat(AT_FDCWD</p>, \"a\", AT_FDCWD</p>, \"b\", AT_SYMLINK_FOLLOW) = 0\n",
            "1 creat(\"c\", 0644) = 6</p/c>\n",
        ),
        &["/p"],
    )
    .into_questions(Some(0))
    .expect("a complete narrow log");
    let questions = &log.questions()[1..];
    let follows: Vec<_> = questions.iter().map(|q| q.follow).collect();
    use Follow::{Follow as F, NoFollow as N};
    assert_eq!(follows, [N, F, N, N, F, N, F, N, F]);
    assert_eq!(questions[8].act, Act::Open);
    assert_eq!(questions[8].flags, "O_WRONLY|O_CREAT|O_TRUNC");
}

#[test]
fn a_call_that_names_two_paths_gives_two_questions_of_one_order() {
    let log = log(concat!(
        "1 rename(\"new\", \"done\") = 0\n",
        "1 renameat2(AT_FDCWD</p>, \"a\", 3</q>, \"b\", RENAME_NOREPLACE) = -1 EEXIST (File exists)\n",
        "1 symlink(\"target\", \"link\") = 0\n",
    ));
    let questions = log.questions();
    let orders: Vec<_> = questions.iter().map(|q| q.order).collect();
    assert_eq!(orders, [0, 1, 1, 2, 2, 3]);
    assert_eq!(questions[1].path, Path::new("new"));
    assert_eq!(questions[2].path, Path::new("done"));
    assert_eq!(questions[4].base, Base::Descriptor("/q".into()));
    assert!(questions[4].flag("RENAME_NOREPLACE"));
    assert_eq!(questions[5].path, Path::new("link"));
    assert!(questions.iter().skip(1).all(|q| q.act == Act::Change));
    assert_eq!(log.root(), Path::new("/checkout"));
    assert_eq!(log.cwd(), Path::new("/p"));
}

#[test]
fn a_childs_calls_take_the_place_they_had_in_the_stream() {
    let log = log(concat!(
        "2 openat(AT_FDCWD</p>, \"child\", O_RDONLY) = -1 ENOENT (No such file or directory)\n",
        "1 openat(AT_FDCWD</p>, \"parent\", O_RDONLY) = -1 ENOENT (No such file or directory)\n",
        "1 clone(child_stack=NULL, flags=SIGCHLD) = 2\n",
        "2 readlink(\"inherited\", \"\"..., 64) = -1 EINVAL (Invalid argument)\n",
        "2 +++ exited with 0 +++\n",
    ));
    let paths: Vec<_> = log.questions()[1..]
        .iter()
        .map(|q| (q.pid, q.path.clone()))
        .collect();
    assert_eq!(
        paths,
        [
            (2, PathBuf::from("child")),
            (1, PathBuf::from("parent")),
            (2, PathBuf::from("inherited"))
        ]
    );
    assert_eq!(log.questions()[3].base, Base::Cwd("/p".into()));
}

#[test]
fn processes_sharing_a_working_directory_move_together() {
    let questions = asked(concat!(
        "1 clone(child_stack=0x1, flags=CLONE_VM|CLONE_FS|CLONE_FILES|CLONE_THREAD) = 2\n",
        "2 chdir(\"/w\") = 0\n",
        "1 access(\"x\", F_OK) = 0\n",
        "2 +++ exited with 0 +++\n",
    ));
    assert_eq!(questions[1].base, Base::Cwd("/w".into()));
}

#[test]
fn a_working_directory_change_racing_a_sharers_call_is_incomplete() {
    for events in [
        concat!(
            "1 clone(child_stack=0x1, flags=CLONE_VM|CLONE_FS|CLONE_THREAD) = 2\n",
            "2 chdir(\"/w\" <unfinished ...>\n",
            "1 access(\"x\", F_OK) = 0\n",
            "2 <... chdir resumed>) = 0\n",
            "2 +++ exited with 0 +++\n",
        ),
        concat!(
            "1 clone(child_stack=0x1, flags=CLONE_VM|CLONE_FS|CLONE_THREAD) = 2\n",
            "1 access(\"x\", F_OK <unfinished ...>\n",
            "2 chdir(\"/w\") = 0\n",
            "1 <... access resumed>) = 0\n",
            "2 +++ exited with 0 +++\n",
        ),
    ] {
        assert!(
            matches!(refusal(events), Unkeyable::UnsupportedOperation(why) if why.contains("working directory")),
            "{events}"
        );
    }
    // A process that does not share it may change its own at any time.
    let questions = asked(concat!(
        "1 clone(child_stack=NULL, flags=SIGCHLD) = 2\n",
        "2 chdir(\"/w\" <unfinished ...>\n",
        "1 access(\"x\", F_OK) = 0\n",
        "2 <... chdir resumed>) = 0\n",
        "2 +++ exited with 0 +++\n",
    ));
    assert_eq!(questions[0].path, Path::new("x"));
    assert_eq!(questions[0].base, Base::Cwd("/p".into()));
    assert_eq!(questions[1].act, Act::Chdir);
}

#[test]
fn ioctl_logs_a_clone_and_refuses_an_unknown_request() {
    let questions = asked(concat!(
        "1 ioctl(1<pipe:[9]>, TCGETS2, 0x1) = -1 ENOTTY (Inappropriate ioctl for device)\n",
        "1 ioctl(3</p/f>, FIOCLEX) = 0\n",
        "1 ioctl(4</p/copy>, FICLONE, 3) = 0\n",
        "1 ioctl(4</p/copy>, FICLONE, 3) = -1 EXDEV (Invalid cross-device link)\n",
    ));
    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0].act, Act::Change);
    assert_eq!(questions[0].base, Base::Descriptor("/p/copy".into()));
    assert_eq!(questions[0].flags, "FICLONE");
    assert_eq!(
        refusal("1 ioctl(3</p/f>, FS_IOC_GETFLAGS, 0x1) = 0\n"),
        Unkeyable::UnsupportedOperation("ioctl".into())
    );
}

#[test]
fn a_question_about_a_credential_path_refuses_the_log() {
    for events in [
        "1 openat(AT_FDCWD</p>, \".env\", O_RDONLY) = -1 ENOENT (No such file or directory)\n",
        "1 openat(AT_FDCWD</p>, \"config\", O_RDONLY) = 3</p/.env.local>\n",
        "1 newfstatat(3</p/.cswap>, \"x\", 0x1, 0) = 0\n",
    ] {
        assert_eq!(refusal(events), Unkeyable::ForbiddenPath, "{events}");
    }
    assert_eq!(
        asked("1 openat(AT_FDCWD</p>, \".env.template\", O_RDONLY) = 3</p/.env.template>\n").len(),
        1
    );
}

#[test]
fn an_unreadable_outcome_or_a_resolution_flag_gives_no_log() {
    assert!(matches!(
        refusal("1 openat(AT_FDCWD</p>, \"x\", O_RDONLY) = ? <unavailable>\n"),
        Unkeyable::UnsupportedOperation(why) if why.contains("openat")
    ));
    assert!(matches!(
        refusal("1 openat(3, \"x\", O_RDONLY) = -1 ENOENT (No such file or directory)\n"),
        Unkeyable::UnsupportedOperation(_)
    ));
    assert_eq!(
        refusal(
            "1 openat2(AT_FDCWD</p>, \"x\", {flags=O_RDONLY, resolve=RESOLVE_NO_SYMLINKS}, 24) = 3</p/x>\n"
        ),
        Unkeyable::UnsupportedOperation("openat2 with resolution flags".into())
    );
    let plain = asked(
        "1 openat2(AT_FDCWD</p>, \"x\", {flags=O_RDONLY|O_CLOEXEC, resolve=0}, 24) = 3</p/x>\n",
    );
    assert_eq!(plain[0].flags, "O_RDONLY|O_CLOEXEC");
    assert_eq!(plain[0].kernel, Some(Kernel::Path("/p/x".into())));
}

#[test]
fn a_narrow_log_needs_the_whole_tree_and_its_exit() {
    let unfinished = decode_narrow(
        Cursor::new(format!(
            "{START}1 clone(child_stack=NULL, flags=SIGCHLD) = 2\n{END}"
        )),
        Path::new("/p"),
        "/p".into(),
        Vec::new(),
        None,
        None,
    );
    assert!(matches!(
        unfinished.into_questions(Some(0)),
        Err(Unkeyable::UnsupportedOperation(why)) if why.contains("exit status")
    ));
    assert_eq!(
        narrow("").into_questions(Some(1)),
        Err(Unkeyable::IncompleteTrace)
    );
    assert_eq!(
        refusal(
            "1 execve(\"/usr/bin/docker\", [...], 0x0) = -1 ENOENT (No such file or directory)\n"
        ),
        Unkeyable::Docker
    );
    assert!(matches!(
        refusal("1 shmget(IPC_PRIVATE, 4096, 0600) = 3\n"),
        Unkeyable::UnsupportedOperation(call) if call == "shmget"
    ));
}

#[test]
fn a_log_made_from_its_parts_equals_the_recorded_one() {
    let recorded = log(concat!(
        "1 openat(AT_FDCWD</p>, \"x\", O_WRONLY|O_CREAT|O_EXCL, 0600) = 3</p/x>\n",
        "1 fanotify_init(FAN_CLASS_NOTIF|FAN_REPORT_FID, O_RDONLY) = 4<anon_inode:[fanotify]>\n",
    ));
    let made = QuestionLog::from_parts(
        recorded.root().to_owned(),
        recorded.cwd().to_owned(),
        recorded.questions().to_vec(),
        recorded.outputs().to_vec(),
        recorded.unmarked_groups(),
    );
    assert_eq!(made, recorded);
}

#[test]
fn the_stable_private_root_is_bound_to_the_recorded_launch_scope() {
    let events = "1 mkdir(\"/home/cache/tmp/unit/new\", 0700) = 0\n";
    let path = Path::new("/home/cache/tmp/unit");
    let log = decode_narrow(
        Cursor::new(format!("{START}{events}{END}")),
        Path::new("/checkout"),
        "/checkout".into(),
        Vec::new(),
        Some(PrivateScratch::Stable(path.into(), (1, 2))),
        None,
    )
    .into_questions(Some(0))
    .unwrap();
    assert_eq!(log.private_scratch(), Some(path));
    assert!(log.stable_private_scratch());
    assert!(
        !narrow(events)
            .into_questions(Some(0))
            .unwrap()
            .stable_private_scratch()
    );
}

#[test]
fn abbreviated_rust_stat_replies_keep_the_same_questions() {
    let calls = concat!(
        "1 newfstatat(AT_FDCWD</p>, \"input\", {st_mode=S_IFREG|0644, st_size=12, ...}, AT_SYMLINK_NOFOLLOW) = 0\n",
        "1 fstat(4</p/input>, {st_mode=S_IFREG|0644, st_size=12, ...}) = 0\n",
        "1 newfstatat(AT_FDCWD</p>, \"absent\", 0x2, 0) = -1 ENOENT (No such file or directory)\n",
        "1 statx(AT_FDCWD</p>, \"input\", AT_SYMLINK_NOFOLLOW, STATX_BASIC_STATS, {stx_mode=S_IFREG|0644, ...}) = 0\n",
    );
    let short = calls
        .replace("{st_mode=S_IFREG|0644, st_size=12, ...}", "0x1")
        .replace("{stx_mode=S_IFREG|0644, ...}", "0x1");
    assert!(short.len() < calls.len());
    assert_eq!(log(calls), log(&short));
}
