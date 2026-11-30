use super::*;
use crate::bounded_io::{self, stalls};

#[test]
fn a_late_startup_receipt_never_authorizes_the_launcher() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.ack");
    let mut file = AckFile::create(&path).unwrap();
    file.line(&owner(&path, 1).unwrap()).unwrap();
    drop(file);

    let starter = path.clone();
    let ((result, launcher), resume) = stalls::with(stalls::Point::StartupAck, || {
        let deadline = Instant::now() + Duration::from_millis(300);
        let launcher = std::thread::spawn(move || {
            bounded_io::within(Some(deadline), || AckFile::claim(&path, 1, true)).map(|_| ())
        });
        let result = bounded_io::within(Some(deadline), || AckFile::authorize(&starter, 1, true));
        (result, launcher)
    });
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    resume.release();
    assert_eq!(
        launcher.join().unwrap().unwrap_err().kind(),
        std::io::ErrorKind::TimedOut
    );
    assert!(read_ack(&starter, 1).unwrap().is_none());
}

#[test]
fn startup_ack_can_finish_after_the_read_cap_and_before_the_shared_cutoff() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.ack");
    let mut file = AckFile::create(&path).unwrap();
    file.line(&owner(&path, 1).unwrap()).unwrap();
    drop(file);

    let delay = bounded_io::READ_TIMEOUT + Duration::from_millis(125);
    stalls::release_after(stalls::Point::StartupAck, delay, || {
        let deadline = Instant::now() + Duration::from_secs(4);
        bounded_io::within(Some(deadline), || {
            AckFile::authorize(&path, 1, true).expect("write waited for the shared cutoff");
            AckFile::claim(&path, 1, true)
                .expect("the same cutoff still permits the acknowledgement");
        });
    });
}
