use super::*;
use std::io::Cursor;

fn parse(trace: &str) -> Parsed {
    read(Cursor::new(trace), Path::new("/p"), None)
}

#[test]
fn protected_tracing_requires_the_exact_payload_transition() {
    let read = |input: &str| {
        decode(
            Cursor::new(input),
            Path::new("/p"),
            None,
            Some(("/helper".into(), "/p/program".into())),
            false,
            None,
        )
    };
    let setup = "1 execve(\"/helper\", [...], 0x0) = 0\n\
                 1 seccomp(0, 0, 0) = 0\n";
    let payload = "1 execve(\"/p/program\", [...], 0x0) = 0\n";
    let end = "1 +++ exited with 0 +++\n";
    let okay = read(&format!("{setup}{payload}{end}"));
    assert!(okay.faults.is_empty());
    let denied = "1 openat(AT_FDCWD</p>, \"input\", O_WRONLY) = -1 EROFS (Read-only file system)\n";
    assert!(
        read(&format!("{setup}{payload}{denied}{end}"))
            .faults
            .contains(&Unkeyable::SandboxDenied)
    );
    assert!(
        okay.accesses
            .iter()
            .any(|seen| seen.path == Path::new("/p/program"))
    );
    for event in ["", "1 execve(\"/p/other\", [...], 0x0) = 0\n"] {
        assert!(
            read(&format!("{setup}{event}{end}"))
                .faults
                .contains(&Unkeyable::IncompleteTrace)
        );
    }
}

#[test]
fn children_and_resumed_syscalls_keep_each_kind() {
    let parsed = parse(concat!(
        "1 execve(\"/usr/bin/example\", [...], 0x0) = 0\n",
        "1 clone(child_stack=NULL, flags=SIGCHLD) = 2\n",
        "2 openat(AT_FDCWD</p>, \"link\", O_RDONLY <unfinished ...>\n",
        "1 newfstatat(AT_FDCWD</p>, \"missing\", 0x0, 0)   = -1 ENOENT (No such file or directory)\n",
        "2 <... openat resumed>) = 3</p/content>\n",
        "2 mmap(NULL, 1024, PROT_READ, MAP_PRIVATE, 3</p/mapped>, 0) = 0x1\n",
        "2 getdents64(4</p/a,b>, 0x0, 4096) = 0\n",
        "2 chdir(\"/p/nested\") = 0\n",
        "2 +++ exited with 0 +++\n",
        "1 +++ exited with 1 +++\n",
    ));
    assert!(parsed.matches_exit(Some(1)));
    let observed = |kind, path, resolved: Option<&str>, presence| {
        parsed.accesses.contains(&Access {
            kind,
            path: PathBuf::from(path),
            resolved: resolved.map(PathBuf::from),
            presence,
        })
    };
    use Presence::{Missing, Present};
    assert!(observed(
        InputKind::Content,
        "/p/link",
        Some("/p/content"),
        Present
    ));
    assert!(observed(
        InputKind::Content,
        "/p/mapped",
        Some("/p/mapped"),
        Present
    ));
    assert!(observed(InputKind::Metadata, "/p/missing", None, Missing));
    assert!(observed(
        InputKind::DirectoryListing,
        "/p/a,b",
        Some("/p/a,b"),
        Present
    ));
    assert!(observed(
        InputKind::WorkingDirectory,
        "/p/nested",
        None,
        Present
    ));
    assert!(observed(
        InputKind::Executable,
        "/usr/bin/example",
        None,
        Present
    ));
}

#[test]
fn failed_descriptor_listing_has_an_unknown_outcome() {
    let parsed = parse(concat!(
        "1 execve(\"/usr/bin/example\", [...], 0x0) = 0\n",
        "1 getdents64(4</p/assets>, 0x0, 4096) = -1 EIO (Input/output error)\n",
        "1 +++ exited with 0 +++\n",
    ));
    assert!(parsed.accesses.contains(&Access {
        kind: InputKind::DirectoryListing,
        path: "/p/assets".into(),
        resolved: Some("/p/assets".into()),
        presence: Presence::Unknown,
    }));
}

#[test]
fn a_failed_read_without_a_resolved_path_still_blocks_credit() {
    for event in [
        "1 getdents64(4, 0x0, 4096) = -1 EBADF (Bad file descriptor)",
        "1 getdents64(4</p/assets (deleted)>, 0x0, 4096) = -1 EIO (Input/output error)",
        "1 read(4, 0x0, 512) = -1 EBADF (Bad file descriptor)",
    ] {
        let parsed = parse(&format!(
            "1 execve(\"/usr/bin/example\", [...], 0x0) = 0\n{event}\n1 +++ exited with 0 +++\n"
        ));
        assert!(
            parsed.faults.contains(&Unkeyable::UnverifiedDescriptor),
            "{event}"
        );
    }
}

#[test]
fn a_dropped_child_or_an_unparsed_line_cannot_certify() {
    let start = "1 execve(\"/usr/bin/example\", [...], 0x0) = 0\n";
    let end = "1 +++ exited with 0 +++\n";
    for broken in [
        "1 clone(child_stack=NULL, flags=SIGCHLD) = 2\n",
        "1 openat(AT_FDCWD</p>, \"x\" <unfinished ...>\n",
        "1 openat(AT_FDCWD</p>, \"unparseable\\\", O_RDONLY) = 3</p/x>\n",
        "strace: trace was interrupted\n",
    ] {
        assert!(
            parse(&format!("{start}{broken}{end}"))
                .faults
                .contains(&Unkeyable::IncompleteTrace),
            "{broken}"
        );
    }
}

#[test]
fn docker_network_and_io_uring_prohibit_a_key() {
    let parsed = parse(concat!(
        "1 execve(\"/usr/bin/docker\", [...], 0x0) = 0\n",
        "1 connect(3<UNIX-STREAM:[5]>, {sa_family=AF_UNIX}, 16) = 0\n",
        "1 io_uring_setup(32, {flags=0}) = 4\n",
        "1 +++ exited with 0 +++\n",
    ));
    assert_eq!(
        parsed.faults,
        BTreeSet::from([Unkeyable::Docker, Unkeyable::Network, Unkeyable::IoUring])
    );
}

#[test]
fn a_successful_read_requires_proven_pipe_or_file_provenance() {
    let start = concat!(
        "1 execve(\"/usr/bin/example\", [...], 0x0) = 0\n",
        "1 pipe2([3<pipe:[17]>, 4<pipe:[17]>], O_CLOEXEC) = 0\n",
        "1 clone(child_stack=NULL, flags=SIGCHLD) = 2\n",
        "2 read(3<pipe:[17]>, \"\"..., 1) = 1\n",
        "2 +++ exited with 0 +++\n",
    );
    let end = "1 +++ exited with 0 +++\n";
    assert!(parse(&format!("{start}{end}")).faults.is_empty());
    for descriptor in ["9<pipe:[21]>", "8<anon_inode:[eventfd]>"] {
        let observed = parse(&format!(
            "{start}1 read({descriptor}, \"\"..., 1) = 1\n{end}"
        ));
        assert_eq!(
            observed.faults,
            BTreeSet::from([Unkeyable::UnverifiedDescriptor])
        );
    }
}

#[test]
fn a_spawned_child_is_live_before_its_first_syscall_line() {
    let start = concat!(
        "1 execve(\"/usr/bin/example\", [...], 0x0) = 0\n",
        "1 clone(child_stack=NULL, flags=CLONE_FS|SIGCHLD) = 2\n",
        "1 chdir(\"/p/alias\") = 0\n",
    );
    let end = "2 +++ exited with 0 +++\n1 +++ exited with 0 +++\n";
    let observed = parse(&format!("{start}{end}"));
    assert!(observed.faults.contains(&Unkeyable::IncompleteTrace));
    let observed = parse(&format!("{start}1 stat(\"relative\", 0x0) = 0\n{end}"));
    assert!(
        !observed
            .accesses
            .iter()
            .any(|entry| entry.path.ends_with("relative"))
    );
}

#[test]
fn a_private_output_is_not_an_input_but_an_earlier_read_is() {
    let parsed = read(
        Cursor::new(concat!(
            "1 execve(\"/usr/bin/example\", [...], 0x0) = 0\n",
            "1 openat(AT_FDCWD</p>, \"/scratch/earlier\", O_RDONLY) = -1 ENOENT (No such file or directory)\n",
            "1 openat(AT_FDCWD</p>, \"/scratch/earlier\", O_WRONLY|O_CREAT|O_EXCL, 0600) = 3</scratch/earlier>\n",
            "1 openat(AT_FDCWD</p>, \"/scratch/new\", O_WRONLY|O_CREAT|O_EXCL, 0600) = 4</scratch/new>\n",
            "1 read(4</scratch/new>, \"\"..., 4) = 4\n",
            "1 +++ exited with 0 +++\n",
        )),
        Path::new("/p"),
        Some(PathBuf::from("/scratch")),
    );
    assert!(parsed.faults.is_empty());
    assert!(
        parsed
            .accesses
            .iter()
            .any(|entry| entry.path == Path::new("/scratch/earlier"))
    );
    assert!(
        parsed
            .accesses
            .iter()
            .all(|entry| entry.path != Path::new("/scratch/new"))
    );
}

#[test]
fn the_prepare_trace_records_denials_descriptor_writes_and_metadata_mutations() {
    let parsed = decode(
        Cursor::new(concat!(
            "1 execve(\"/bin/sh\", [...], 0x0) = 0\n",
            "1 openat(AT_FDCWD</p>, \"outside\", O_WRONLY|O_CREAT, 0666) = -1 EACCES (Permission denied)\n",
            "1 openat(AT_FDCWD</p>, \"private/from-link\", O_RDWR) = 3</outside/link-target>\n",
            "1 fchmod(3</outside/link-target>, 0600) = 0\n",
            "1 utimensat(AT_FDCWD</p>, \"metadata\", NULL, 0) = 0\n",
            "1 fsetxattr(4</elsewhere>, \"user.name\", \"\", 0, 0) = 0\n",
            "1 rename(\"private/from\", \"private/to\") = 0\n",
            "1 +++ exited with 0 +++\n",
        )),
        Path::new("/p"),
        None,
        None,
        true,
        None,
    );
    assert!(parsed.matches_exit(Some(0)));
    assert!(!parsed.faults.contains(&Unkeyable::IncompleteTrace));
    assert_eq!(
        parsed.writes.unwrap().paths,
        [
            "/p/outside",
            "/p/private/from-link",
            "/outside/link-target",
            "/p/metadata",
            "/elsewhere",
            "/p/private/from",
            "/p/private/to",
        ]
        .into_iter()
        .map(PathBuf::from)
        .collect()
    );
}

#[test]
fn a_vfork_child_keeps_its_inherited_path_for_relative_metadata_writes() {
    let parsed = decode(
        Cursor::new(concat!(
            "1 execve(\"/bin/sh\", [...], 0x0) = 0\n",
            "1 vfork( <unfinished ...>\n",
            "2 chdir(\"nested\") = 0\n",
            "2 execve(\"/usr/bin/chmod\", [...], 0x0 <unfinished ...>\n",
            "1 <... vfork resumed>) = 2\n",
            "2 <... execve resumed>) = 0\n",
            "2 chmod(\"outside\", 0600) = 0\n",
            "2 +++ exited with 0 +++\n",
            "1 +++ exited with 0 +++\n",
        )),
        Path::new("/p"),
        None,
        None,
        true,
        None,
    );
    assert!(!parsed.faults.contains(&Unkeyable::IncompleteTrace));
    assert_eq!(
        parsed.writes.unwrap().paths,
        [PathBuf::from("/p/nested/outside")].into()
    );
}

#[test]
fn a_transient_link_leaves_a_named_metadata_write_unbound() {
    let parsed = decode(
        Cursor::new(concat!(
            "1 execve(\"/bin/sh\", [], 0x0) = 0\n",
            "1 symlink(\"/outside\", \"/p/private/alias\") = 0\n",
            "1 chmod(\"/p/private/alias\", 0600) = 0\n",
            "1 unlink(\"/p/private/alias\") = 0\n",
            "1 +++ exited with 0 +++\n",
        )),
        Path::new("/p"),
        None,
        None,
        true,
        None,
    );
    assert_eq!(
        parsed.writes.unwrap().changed_lookup(),
        Some(Path::new("/p/private/alias"))
    );
}

#[test]
fn a_write_audit_preserves_parent_cwd_across_a_childs_chdir() {
    let parsed = decode(
        Cursor::new(concat!(
            "1 execve(\"/bin/bash\", [], 0x0) = 0\n",
            "1 pipe2([...], 0) = 0\n",
            "1 clone(child_stack=NULL, flags=SIGCHLD) = 2\n",
            "2 chdir(\"nested\") = 0\n",
            "2 chmod(\"child\", 0600) = 0\n",
            "2 +++ exited with 0 +++\n",
            "1 chmod(\"parent\", 0600) = 0\n",
            "1 +++ exited with 0 +++\n",
        )),
        Path::new("/p"),
        None,
        None,
        true,
        None,
    );
    assert!(parsed.matches_exit(Some(0)));
    assert!(!parsed.faults.contains(&Unkeyable::IncompleteTrace));
    assert_eq!(
        parsed.writes.unwrap().paths,
        ["/p/nested/child".into(), "/p/parent".into()].into()
    );
}

#[test]
fn a_cwd_change_without_a_traced_child_still_prevents_write_certification() {
    let parsed = decode(
        Cursor::new(concat!(
            "1 execve(\"/bin/bash\", [], 0x0) = 0\n",
            "2 chdir(\"/p/nested\") = 0\n",
            "2 +++ exited with 0 +++\n",
            "1 +++ exited with 0 +++\n",
        )),
        Path::new("/p"),
        None,
        None,
        true,
        None,
    );
    assert!(parsed.faults.contains(&Unkeyable::IncompleteTrace));
}

#[test]
fn a_relative_write_with_a_shared_cwd_requires_a_directory_descriptor() {
    let start = concat!(
        "1 execve(\"/bin/bash\", [], 0x0) = 0\n",
        "1 clone(child_stack=NULL, flags=CLONE_FS|SIGCHLD) = 2\n",
        "2 chdir(\"/p/nested\") = 0\n",
    );
    let finish = "2 +++ exited with 0 +++\n1 +++ exited with 0 +++\n";
    let passed = "1 fchmodat(5</p/nested>, \"one\", 0600) = 0\n";
    let bare = "1 chmod(\"two\", 0600) = 0\n";
    let annotated = "1 fchmodat(AT_FDCWD</p/nested>, \"two\", 0600) = 0\n";
    let absolute = "1 fchmodat(AT_FDCWD</p/nested>, \"/p/nested/one\", 0600) = 0\n";
    let parse = |writes: &str| {
        decode(
            Cursor::new(format!("{start}{writes}{finish}")),
            Path::new("/p"),
            None,
            None,
            true,
            None,
        )
    };
    let exact = parse(passed);
    assert!(!exact.faults.contains(&Unkeyable::IncompleteTrace));
    assert_eq!(
        exact.writes.unwrap().paths,
        [PathBuf::from("/p/nested/one")].into()
    );
    assert!(parse(bare).faults.contains(&Unkeyable::IncompleteTrace));
    assert!(
        parse(annotated)
            .faults
            .contains(&Unkeyable::IncompleteTrace)
    );
    assert!(!parse(absolute).faults.contains(&Unkeyable::IncompleteTrace));
}

#[test]
fn tty_probes_and_eventfd_notifications_leave_no_filesystem_mutation() {
    let prefix = "1 execve(\"/bin/bash\", [], 0x0) = 0\n";
    let suffix = "1 +++ exited with 0 +++\n";
    let parse = |line: &str| {
        decode(
            Cursor::new(format!("{prefix}{line}\n{suffix}")),
            Path::new("/p"),
            None,
            None,
            true,
            None,
        )
    };
    for event in [
        "1 openat(AT_FDCWD</p>, \"/dev/tty\", O_RDWR|O_NONBLOCK) = -1 EACCES (Permission denied)",
        "1 write(4<{eventfd-count=0, eventfd-id=1123, eventfd-semaphore=0}>, \"\"..., 8) = 8",
        "1 write(4<anon_inode:[eventfd]>, \"\"..., 8) = 8",
    ] {
        let proof = parse(event);
        assert!(
            !proof.faults.contains(&Unkeyable::IncompleteTrace),
            "{event}"
        );
        assert!(proof.writes.unwrap().paths.is_empty(), "{event}");
    }
    let truncate = parse(
        "1 openat(AT_FDCWD</p>, \"/dev/tty\", O_RDWR|O_NONBLOCK|O_TRUNC) = -1 EACCES (Permission denied)",
    );
    assert!(
        truncate
            .writes
            .unwrap()
            .paths
            .contains(Path::new("/dev/tty"))
    );
}

mod directory_anchors;
mod narrow;
mod narrow_places;
mod narrow_refusals;
mod narrow_writes;
mod ordinary_descriptors;
mod write_proof;
