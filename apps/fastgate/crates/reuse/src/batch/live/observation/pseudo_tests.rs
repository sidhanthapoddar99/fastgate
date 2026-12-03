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
