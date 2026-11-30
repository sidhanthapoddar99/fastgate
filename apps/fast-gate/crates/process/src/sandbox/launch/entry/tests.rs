use super::*;
use std::{io::Write, time::Duration};

fn queue_permission(peer: &UnixStream, cutoff: MonotonicDeadline) {
    let mut controller = Control {
        stream: peer,
        cutoff,
    };
    controller.write_all(&[EXECUTE]).unwrap();
    super::super::environment::Environment::encode(&Default::default())
        .unwrap()
        .write(&mut controller)
        .unwrap();
}

#[test]
fn a_ready_helper_cannot_take_an_already_queued_frame_after_cutoff() {
    let (supervisor, helper) = UnixStream::pair().unwrap();
    let cutoff = MonotonicDeadline::after(Duration::from_millis(300)).unwrap();
    let mut child = Control {
        stream: &helper,
        cutoff,
    };
    let root = File::open(".").unwrap();
    report_root(
        &child,
        &root,
        File::open("/proc/self").unwrap(),
        [0; 32],
        [0; 32],
    )
    .unwrap();
    super::super::receive_root(&Control {
        stream: &supervisor,
        cutoff,
    })
    .unwrap();
    queue_permission(&supervisor, cutoff);

    std::thread::sleep(cutoff.remaining());
    let error = receive_permission(&mut child).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
}

#[test]
fn a_decoded_permission_still_expires_at_the_exec_gate() {
    const MARKER: &str = "FG_PROTECTED_CUTOFF_TEST_MARKER";
    let Some(marker) = std::env::var_os(MARKER) else {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("payload-started");
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "sandbox::launch::entry::tests::a_decoded_permission_still_expires_at_the_exec_gate"])
            .env(MARKER, &marker)
            .status()
            .unwrap();
        assert!(status.success());
        assert!(!marker.exists());
        return;
    };

    let (supervisor, helper) = UnixStream::pair().unwrap();
    let cutoff = MonotonicDeadline::after(Duration::from_millis(300)).unwrap();
    queue_permission(&supervisor, cutoff);
    receive_permission(&mut Control {
        stream: &helper,
        cutoff,
    })
    .unwrap();

    // Hold after decoding the exact frame, when the helper would otherwise enter exec.
    std::thread::sleep(cutoff.remaining());
    let mut command = Command::new("/bin/sh");
    command
        .args(["-c", "printf started > \"$1\"", "fixture"])
        .arg(marker);
    assert_eq!(
        exec_before(&mut command, cutoff).unwrap_err().kind(),
        io::ErrorKind::TimedOut
    );
}

#[test]
fn the_helper_refuses_an_unexpected_extra_descriptor() {
    let unexpected = File::open("/dev/null").unwrap();
    let table = Dir::new(File::open("/proc/self/fd").unwrap()).unwrap();
    assert!(
        clean_descriptors(table)
            .unwrap_err()
            .to_string()
            .contains("unexpected descriptor")
    );
    drop(unexpected);
}

#[test]
fn exec_checks_the_mount_serving_the_named_file() {
    use super::super::{MountPolicy, OrdinaryExecutable};
    use std::path::Path;

    let binary = std::env::current_exe().unwrap().canonicalize().unwrap();
    let expected = OrdinaryExecutable::pin(&binary).unwrap();
    assert!(
        MountPolicy::read(expected.namespace())
            .unwrap()
            .can_execute()
    );
    assert!(
        !MountPolicy::read(File::open("/proc/version").unwrap())
            .unwrap()
            .can_execute()
    );

    let checkout = rustix::io::fcntl_dupfd_cloexec(expected.namespace(), 0).unwrap();
    let entered = File::open(binary.parent().unwrap()).unwrap();
    let mut command = Command::new("no-payload-should-exec");
    let cutoff = MonotonicDeadline::after(Duration::from_secs(5)).unwrap();
    let error = exec_with_mount(
        &mut command,
        cutoff,
        expected.mount,
        checkout,
        entered,
        (
            Path::new("/proc/version"),
            Path::new(binary.file_name().unwrap()),
        ),
    )
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("mount serving the ordinary executable changed")
    );
}
