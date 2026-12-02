use super::*;

fn audit(events: &str) -> Parsed {
    let start = "1 execve(\"/bin/sh\", [...], 0x0) = 0\n";
    decode(
        Cursor::new(format!("{start}{events}")),
        Path::new("/p"),
        None,
        None,
        true,
        None,
    )
}

#[test]
fn first_child_events_are_replayed_after_the_exact_birth() {
    let proof = audit(concat!(
        "1 clone(child_stack=NULL, flags=SIGCHLD <unfinished ...>\n",
        "2 chdir(\"nested\") = 0\n",
        "2 clone(child_stack=NULL, flags=SIGCHLD <unfinished ...>\n",
        "3 fchdir(4</p/nested/leaf>) = 0\n",
        "3 chmod(\"first\", 0600 <unfinished ...>\n",
        "3 <... chmod resumed>) = 0\n",
        "3 +++ exited with 0 +++\n",
        "2 <... clone resumed>) = 3\n",
        "2 chmod(\"second\", 0600) = 0\n",
        "2 +++ exited with 0 +++\n",
        "1 <... clone resumed>) = 2\n",
        "1 chmod(\"third\", 0600) = 0\n",
        "1 +++ exited with 0 +++\n",
    ));
    assert!(proof.faults.is_empty());
    assert_eq!(
        proof.writes.unwrap().paths,
        [
            "/p/nested/leaf/first".into(),
            "/p/nested/second".into(),
            "/p/third".into()
        ]
        .into()
    );
}

#[test]
fn an_inherited_shared_cwd_stays_unknown_until_a_private_change() {
    let shared = concat!(
        "1 clone(child_stack=NULL, flags=CLONE_FS|SIGCHLD) = 2\n",
        "1 fork() = 3\n",
        "2 chdir(\"/p/nested\") = 0\n",
        "2 +++ exited with 0 +++\n",
    );
    for line in [
        "3 chmod(\"inherited\", 0600) = 0\n",
        "1 fchmodat(AT_FDCWD</p/nested>, \"raced\", 0600) = 0\n",
    ] {
        let proof = audit(&format!(
            "{shared}{line}3 +++ exited with 0 +++\n1 +++ exited with 0 +++\n"
        ));
        assert!(proof.faults.contains(&Unkeyable::IncompleteTrace), "{line}");
    }
    let rebased = audit(&format!(
        "{shared}1 fchdir(4</p/nested>) = 0\n3 chdir(\"/p\") = 0\n3 chmod(\"inherited\", 0600) = 0\n1 chmod(\"parent\", 0600) = 0\n3 +++ exited with 0 +++\n1 +++ exited with 0 +++\n"
    ));
    assert!(rebased.faults.is_empty());
    assert_eq!(
        rebased.writes.unwrap().paths,
        ["/p/inherited".into(), "/p/nested/parent".into()].into()
    );
}

#[test]
fn a_cwd_change_started_with_a_peer_cannot_establish_a_private_base() {
    let proof = audit(concat!(
        "1 clone(child_stack=NULL, flags=CLONE_FS|SIGCHLD) = 2\n",
        "1 chdir(\"/p/nested\" <unfinished ...>\n",
        "2 chdir(\"/p/other\") = 0\n",
        "2 +++ exited with 0 +++\n",
        "1 <... chdir resumed>) = 0\n",
        "1 chmod(\"raced\", 0600) = 0\n",
        "1 +++ exited with 0 +++\n",
    ));
    assert!(proof.faults.contains(&Unkeyable::IncompleteTrace));
}

#[test]
fn a_second_birth_cannot_reuse_the_original_pid_or_a_child() {
    let prefix = "1 fork() = 2\n2 fork() = 3\n3 +++ exited with 0 +++\n1 +++ exited with 9 +++\n";
    for pid in [1, 3] {
        let proof = audit(&format!(
            "{prefix}2 fork() = {pid}\n{pid} +++ exited with 0 +++\n2 +++ exited with 0 +++\n"
        ));
        assert!(proof.faults.contains(&Unkeyable::IncompleteTrace), "{pid}");
        assert!(proof.matches_exit(Some(9)), "{pid}");
    }
}

#[test]
fn unclassified_filesystem_operations_refuse_the_trace() {
    for event in [
        "bind(4<UNIX:[1234]>, {sa_family=AF_UNIX, sun_path=\"/outside\"}, 12) = -1 EACCES (Permission denied)",
        "ioctl(4</p/path>, FS_IOC_SETFLAGS, [FS_IMMUTABLE_FL]) = -1 EPERM (Operation not permitted)",
        "new_mount_operation(\"/outside\") = 0",
        "???( <unfinished ...>\n1 <... ??? resumed>) = ?",
    ] {
        let proof = audit(&format!("1 {event}\n1 +++ exited with 0 +++\n"));
        assert!(
            proof.faults.contains(&Unkeyable::IncompleteTrace),
            "{event}"
        );
    }
}

#[test]
fn reflinks_record_the_destination_for_both_success_and_refusal() {
    for (request, arguments) in [
        ("FICLONE", "9</source>"),
        ("BTRFS_IOC_CLONE", "9</source>"),
        ("BTRFS_IOC_CLONE or FICLONE", "9</source>"),
        (
            "FICLONERANGE",
            "{src_fd=9</source>, src_offset=0, src_length=10, dest_offset=0}",
        ),
    ] {
        for result in ["0", "-1 EOPNOTSUPP (Operation not supported)"] {
            let proof = audit(&format!(
                "1 ioctl(4</p/destination>, {request}, {arguments}) = {result}\n1 +++ exited with 0 +++\n"
            ));
            assert!(proof.faults.is_empty(), "{request} {result}");
            assert_eq!(
                proof.writes.unwrap().paths,
                ["/p/destination".into()].into()
            );
        }
    }
}

#[test]
fn socket_annotations_preserve_quoted_paths_and_peer_addresses() {
    let proof = audit(concat!(
        "1 write(4<UNIX-STREAM:[123->456,\"name>with,brackets[\"]>, \"\"..., 8) = 8\n",
        "1 recvfrom(6<TCPv6:[[::1]:80->[::1]:87]>, \"\"..., 32, 0, NULL, NULL) = 8\n",
        "1 write(10</p/leaf[>, \"\"..., 8) = 8\n",
        "1 +++ exited with 0 +++\n",
    ));
    assert!(proof.faults.is_empty());
    assert_eq!(proof.writes.unwrap().paths, ["/p/leaf[".into()].into());
}

#[test]
fn a_denied_early_child_lookup_does_not_keep_a_removed_cwd_alias() {
    let proof = audit(concat!(
        "1 symlink(\"/outside\", \"/p/private/alias\") = 0\n",
        "1 vfork( <unfinished ...>\n",
        "2 chdir(\"private/alias\") = 0\n",
        "2 truncate(\"victim\", 0) = -1 EACCES (Permission denied)\n",
        "2 +++ exited with 0 +++\n",
        "1 <... vfork resumed>) = 2\n",
        "1 unlink(\"/p/private/alias\") = 0\n",
        "1 +++ exited with 0 +++\n",
    ));
    assert!(proof.faults.is_empty());
    assert_eq!(
        proof.writes.unwrap().changed_lookup(),
        Some(Path::new("/p/private/alias")),
    );
}

#[test]
fn a_shared_file_table_refuses_descriptor_attribution_during_the_call() {
    let shared = "1 clone(child_stack=NULL, flags=CLONE_FILES|SIGCHLD) = 2\n";
    for event in [
        "1 fchmod(3</p/file>, 0600) = 0",
        "1 fchmodat(3</p>, \"file\", 0600) = 0",
        "1 fchmodat2(3</p/file>, \"\", 0600, AT_EMPTY_PATH) = 0",
        "1 openat(AT_FDCWD</p>, \"file\", O_CREAT|O_WRONLY, 0600) = 3</p/file>",
        "1 write(3<pipe:[1234]>, \"\"..., 8) = 8",
        "1 ioctl(3</p/file>, FICLONE, 5) = 0",
        "1 fchdir(3</p/nested>) = 0",
    ] {
        let proof = audit(&format!(
            "{shared}{event}\n2 +++ exited with 0 +++\n1 +++ exited with 0 +++\n"
        ));
        assert!(
            proof.faults.contains(&Unkeyable::IncompleteTrace),
            "{event}"
        );
    }

    let unfinished = audit(&format!(
        "{shared}1 fchmod(3</p/file>, 0600 <unfinished ...>\n2 +++ exited with 0 +++\n1 <... fchmod resumed>) = 0\n1 +++ exited with 0 +++\n"
    ));
    assert!(unfinished.faults.contains(&Unkeyable::IncompleteTrace));

    let private = audit(&format!(
        "{shared}2 +++ exited with 0 +++\n1 fchmod(3</p/file>, 0600) = 0\n1 +++ exited with 0 +++\n"
    ));
    assert!(private.faults.is_empty());
    assert_eq!(private.writes.unwrap().paths, ["/p/file".into()].into());
}

#[test]
fn successful_exec_leaves_the_shared_descriptor_group() {
    for name in [
        r#"execve("/bin/sh", [...], 0x0)"#,
        r#"execveat(AT_FDCWD</p>, "/bin/sh", [...], 0x0, 0)"#,
    ] {
        for result in ["0", "-1 ENOENT (No such file or directory)"] {
            let proof = audit(&format!(
                "1 clone(child_stack=NULL, flags=CLONE_FILES|SIGCHLD) = 2\n2 {name} = {result}\n2 fchmod(3</p/file>, 0600) = 0\n2 +++ exited with 0 +++\n1 +++ exited with 0 +++\n"
            ));
            assert_eq!(proof.faults.is_empty(), result == "0", "{name}");
        }
    }
    let in_flight = audit(concat!(
        "1 clone(child_stack=NULL, flags=CLONE_FILES|SIGCHLD) = 2\n",
        "1 fchmod(3</p/file>, 0600 <unfinished ...>\n",
        "2 execve(\"/bin/sh\", [...], 0x0) = 0\n",
        "1 <... fchmod resumed>) = 0\n",
        "2 +++ exited with 0 +++\n",
        "1 +++ exited with 0 +++\n",
    ));
    assert!(in_flight.faults.contains(&Unkeyable::IncompleteTrace));
}

#[test]
fn creat_requires_and_records_the_returned_descriptor() {
    let bound = audit(concat!(
        "1 creat(\"apparent\", 0600) = 3</real/destination>\n",
        "1 +++ exited with 0 +++\n",
    ));
    assert!(bound.faults.is_empty());
    assert_eq!(
        bound.writes.unwrap().paths,
        ["/p/apparent".into(), "/real/destination".into()].into()
    );
    let unbound = audit("1 creat(\"apparent\", 0600) = 3\n1 +++ exited with 0 +++\n");
    assert!(unbound.faults.contains(&Unkeyable::IncompleteTrace));
}
