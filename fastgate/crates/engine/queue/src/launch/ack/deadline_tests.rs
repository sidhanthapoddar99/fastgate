use super::*;
use crate::stalls;

#[test]
fn a_late_startup_receipt_never_authorizes_the_launcher() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.ack");
    let mut file = AckFile::create(&path).unwrap();
    file.line(&owner(&path, 1).unwrap()).unwrap();
    drop(file);

    let starter = path.clone();
    let ((result, launcher), resume) = stalls::with(stalls::Point::StartupAck, || {
        // The pause must end before the cutoff, or the write is never tried.
        let cutoff = MonotonicDeadline::after(Duration::from_secs(3)).unwrap();
        let advisory = cutoff
            .advisory(|| std::thread::sleep(Duration::from_millis(1500)))
            .unwrap();
        let launcher =
            std::thread::spawn(move || AckFile::claim(&path, 1, Some(cutoff)).map(|_| ()));
        let result = bounded_io::within(Some(advisory), || {
            AckFile::authorize(&starter, 1, Some(cutoff))
        });
        assert!(cutoff.expired());
        assert!(
            Instant::now() < advisory,
            "the writer did not wait for the sampled budget"
        );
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
        let cutoff = MonotonicDeadline::after(Duration::from_secs(30)).unwrap();
        AckFile::authorize(&path, 1, Some(cutoff)).expect("write waited for the shared cutoff");
        AckFile::claim(&path, 1, Some(cutoff))
            .expect("the same cutoff still permits the acknowledgement");
    });
}
