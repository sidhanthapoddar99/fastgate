use super::*;

fn ordinary_trace(events: &str) -> Parsed {
    let root = Path::new("/p");
    decode(
        Cursor::new(format!(
            "1 execve(\"/p/test\", [], 0x0) = 0\n{events}\n1 +++ exited with 0 +++\n"
        )),
        root,
        Some(PathBuf::from("/tmp/fixture")),
        None,
        false,
        Some(crate::ordinary::Observing::new(root.to_owned())),
    )
}

#[test]
fn nonblocking_requires_the_pipe_to_have_been_created_in_this_trace() {
    let pipe = "1 pipe2([3<pipe:[17]>, 4<pipe:[17]>], O_CLOEXEC) = 0";
    let created = "1 ioctl(4<pipe:[17]>, FIONBIO, [1]) = 0";
    let unknown = "1 ioctl(9<pipe:[21]>, FIONBIO, [1]) = 0";
    let reads_state = "1 ioctl(4<pipe:[17]>, FIONREAD, [7]) = 0";
    assert!(
        ordinary_trace(&format!("{pipe}\n{created}"))
            .faults
            .is_empty()
    );
    let unsupported = Unkeyable::UnsupportedOperation("ioctl".into());
    for event in [unknown, reads_state] {
        assert!(
            ordinary_trace(&format!("{pipe}\n{event}"))
                .faults
                .contains(&unsupported)
        );
    }
}

#[test]
fn anonymous_creation_requires_tmpfile_and_does_not_prove_future_reads() {
    let tmpfile = concat!(
        "1 openat(AT_FDCWD, \"/tmp/fixture\", O_WRONLY|O_TMPFILE, 0600)",
        " = 7</tmp/fixture/#42>(deleted)",
    );
    let metadata = "1 fstat(7</tmp/fixture/#42>(deleted), {}) = 0";
    assert!(ordinary_trace(tmpfile).faults.is_empty());
    let generated = tmpfile.replace("/tmp/fixture", "/tmp/generated");
    assert!(
        ordinary_trace(&format!(
            "1 mkdir(\"/tmp/generated\", 0700) = 0\n{generated}"
        ))
        .faults
        .is_empty()
    );
    for events in [metadata.to_owned(), format!("{tmpfile}\n{metadata}")] {
        assert!(
            ordinary_trace(&events)
                .faults
                .contains(&Unkeyable::UnverifiedDescriptor)
        );
    }
    for ambiguous in [
        tmpfile.replace("/tmp/fixture", "/outside/fixture"),
        tmpfile.replace("/tmp/fixture/#42", "/other/#42"),
        tmpfile.replace("#42", "VERSION"),
    ] {
        assert!(
            ordinary_trace(&ambiguous)
                .faults
                .contains(&Unkeyable::IncompleteTrace),
            "{ambiguous}"
        );
    }
}

#[test]
fn zero_status_does_not_excuse_metadata_or_directory_listing() {
    let empty_read = r#"1 read(7<anon_inode:[eventfd]>, "", 0) = 0"#;
    let metadata = r#"1 fstat(7<anon_inode:[eventfd]>, {}) = 0"#;
    let empty_directory = r#"1 getdents64(7, [], 4096) = 0"#;

    assert!(ordinary_trace(empty_read).faults.is_empty());
    for event in [metadata, empty_directory] {
        assert!(
            ordinary_trace(event)
                .faults
                .contains(&Unkeyable::UnverifiedDescriptor)
        );
    }
}
