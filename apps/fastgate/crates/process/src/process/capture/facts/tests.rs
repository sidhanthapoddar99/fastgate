use super::*;

#[test]
fn kernel_status_binds_namespace_depth_and_refuses_unclassified_fields() {
    let bound = |input| status::Snapshot::parse(input).unwrap().bound;
    let first = bound("TracerPid: 10\nNSpid: 11 12\n");
    assert_eq!(first, bound("TracerPid: 50\nNSpid: 51 52\n"));
    assert_ne!(first, bound("TracerPid: 50\nNSpid: 51\n"));
    let error = status::Snapshot::parse("TracerPid: 10\nUnknownField: 22\n").err();
    assert!(error.unwrap().to_string().contains("UnknownField"));
}

#[test]
fn fingerprint_keeps_umask_and_binds_the_dispositions_at_exec() {
    let bound = |input| status::Snapshot::parse(input).unwrap().bound;
    let first = bound("TracerPid: 10\nNoNewPrivs: 1\nUmask: 0077\nSigIgn: 1000\n");
    assert_eq!(
        first,
        bound("TracerPid: 50\nNoNewPrivs: 1\nUmask: 0077\nSigIgn: 0000\n")
    );
    assert_ne!(
        first,
        bound("TracerPid: 50\nNoNewPrivs: 1\nUmask: 0022\nSigIgn: 1000\n")
    );
    assert_ne!(
        first,
        bound("TracerPid: 50\nNoNewPrivs: 1\nUmask: 0077\nSigIgn: 1001\n")
    );
}
