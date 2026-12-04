use super::*;

#[test]
fn changed_host_content_or_errno_fails_the_confirmation_pass() {
    let value = |bytes| HostPseudo::Present {
        kind: TreeKind::Regular,
        meta: Meta {
            mode: 0o644,
            uid: 0,
            gid: 0,
        },
        digest: Some(Digest::of(bytes)),
    };
    let first = value(b"0\n");
    let observation = Observation {
        presence: Presence::HostPseudo(first),
        mount_strict: false,
        details: Details::default(),
    };
    assert!(observation.confirm_host_value(first).is_ok());
    for changed in [value(b"1\n"), HostPseudo::Missing(Errno::NOENT)] {
        assert!(matches!(
            observation.confirm_host_value(changed),
            Err(Failure::Moved)
        ));
    }
}

#[test]
fn real_host_file_is_read_on_its_kernel_mount() {
    let path = Path::new("/proc/filesystems");
    let observation = Observation::read_host(path, Ask::READ).unwrap();
    let Answer::Present(object) = observation.answer(Ask::READ).unwrap() else {
        panic!("the proc filesystem list must be readable");
    };
    assert!(object.content.is_some());
    assert!(observation.operational_mount());
}

#[test]
fn a_host_parent_revalidates_its_kind_and_kernel_filesystem() {
    let ask = Ask::ENTER | Ask::HOST_PSEUDO_PARENT;
    let proc = Path::new("/proc/sys/vm");
    let observed = Observation::read_host(proc, ask).unwrap();
    observed.confirm_host(proc, ask).unwrap();
    assert!(matches!(
        observed.confirm_host(Path::new("/sys"), ask),
        Err(Failure::Moved)
    ));
    let setting = Path::new("/proc/sys/vm/overcommit_memory");
    assert!(matches!(
        observed.confirm_host(setting, ask),
        Err(Failure::Moved)
    ));
    assert!(Observation::read_host(proc, Ask::ENTER).is_err());
    assert!(Observation::read_host(proc, ask | Ask::LIST).is_err());
}

#[test]
fn a_shared_temp_traversal_does_not_need_a_settled_listing() {
    let root = Root::pin(Path::new("/tmp")).unwrap();
    let current = *root.stamp();
    let the_ctime_has_not_passed = Coarse::from_nanos(current.changed());
    let mut observed = Observation::read(
        &root,
        Path::new(""),
        Ask::ENTER,
        Ok(current),
        the_ctime_has_not_passed,
    )
    .expect("pure traversal does not ask for directory contents");
    assert!(observed.no_lease(Ask::ENTER));
    assert!(
        observed
            .confirm(&root, Path::new(""), Ask::ENTER, Ok(current))
            .is_ok()
    );
    let other = Root::pin(Path::new("/dev/shm")).unwrap();
    assert!(matches!(
        observed.confirm(&root, Path::new(""), Ask::ENTER, Ok(*other.stamp())),
        Err(Failure::Refused(Refused::Changed))
    ));
    assert!(observed.answer(Ask::ENTER | Ask::LIST).is_err());
}

#[test]
fn substantive_shared_temp_answers_still_need_the_whole_stamp() {
    let root = Root::pin(Path::new("/tmp")).unwrap();
    let current = *root.stamp();
    let the_ctime_has_not_passed = Coarse::from_nanos(current.changed());
    for extra in [Ask::STAT, Ask::LIST, Ask::EXISTS, Ask::READ] {
        let observed = Observation::read(
            &root,
            Path::new(""),
            Ask::ENTER | extra,
            Ok(current),
            the_ctime_has_not_passed,
        );
        assert!(matches!(
            observed,
            Err(Failure::Refused(Refused::Unsettled))
        ));
    }
}
