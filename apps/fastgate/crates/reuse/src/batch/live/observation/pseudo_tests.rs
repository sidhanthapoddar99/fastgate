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
        revision: None,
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

#[test]
fn lease_ancestor_stat_is_bound_by_two_reads_and_keeps_plain_enter_separate() {
    let path = Path::new("");
    let root = Root::pin(Path::new("/tmp")).unwrap();
    let stamp = *root.stamp();
    let sampled = Coarse::from_nanos(stamp.changed());
    let ask = Ask::LEASE_ANCESTOR_STAT | Ask::ENTER;
    let mut observed = Observation::read(&root, path, ask, Ok(stamp), sampled).unwrap();
    assert!(matches!(observed.answer(ask), Ok(Answer::LeaseAncestor(_))));
    assert!(observed.no_lease(ask));
    assert!(observed.answer(Ask::ENTER).is_err());
    observed.keep_plain_enter(&root, path, Ok(stamp), sampled);
    observed.confirm(&root, path, ask, Ok(stamp)).unwrap();
    assert!(matches!(
        observed.answer(Ask::ENTER),
        Ok(Answer::Present(_))
    ));
    let other = Root::pin(Path::new("/")).unwrap();
    assert!(
        observed
            .confirm(&root, path, ask, Ok(*other.stamp()))
            .is_err()
    );
    assert!(Observation::read(&root, path, ask | Ask::STAT, Ok(stamp), sampled).is_err());
}

#[test]
fn a_pinned_directory_anchor_confirms_entry_churn_but_not_a_replaced_root() {
    use std::fs;

    let fixture = tempfile::tempdir().unwrap();
    let name = fixture.path().canonicalize().unwrap().join("root");
    fs::create_dir(&name).unwrap();
    let path = Path::new("");
    let ask = Ask::DIRECTORY_ANCHOR | Ask::ENTER;
    let first = Root::pin(&name).unwrap();
    let stamp = *first.stamp();
    let mut observed = Observation::read(
        &first,
        path,
        ask,
        Ok(stamp),
        Coarse::from_nanos(stamp.changed()),
    )
    .unwrap();
    let before = observed.answer(ask).unwrap();
    assert!(observed.answer(Ask::ENTER).is_err());

    fs::create_dir(name.join("new-entry")).unwrap();
    let churned = Root::pin(&name).unwrap();
    observed
        .confirm(&churned, path, ask, Ok(*churned.stamp()))
        .unwrap();
    assert_eq!(observed.answer(ask).unwrap(), before);

    fs::rename(&name, name.with_extension("old")).unwrap();
    fs::create_dir(&name).unwrap();
    let replaced = Root::pin(&name).unwrap();
    assert!(matches!(
        observed.confirm(&replaced, path, ask, Ok(*replaced.stamp())),
        Err(Failure::Moved)
    ));
}
