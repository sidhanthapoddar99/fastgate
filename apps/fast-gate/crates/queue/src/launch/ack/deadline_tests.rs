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
            bounded_io::within(Some(deadline), || AckFile::claim(&path, 1)).map(|_| ())
        });
        let result = bounded_io::within(Some(deadline), || AckFile::authorize(&starter, 1));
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
