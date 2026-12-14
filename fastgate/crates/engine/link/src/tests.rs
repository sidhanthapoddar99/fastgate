use super::report::{Capture, Report, SEAL, Taken, echo_seal, handed_in, verify_portable};
use super::{Link, birth_of, is_parent, same_process, this_process};
use std::fs::File;
use std::io::{Read, Seek, Write};

const SEALED: [u8; SEAL] = [7; SEAL];

/// The check each link's worker runs on its stdout, run on `report` instead.
fn verify(link: Link, report: &File) -> std::io::Result<()> {
    match link {
        #[cfg(target_os = "linux")]
        Link::Native => super::report::verify_native(report, &SEALED),
        Link::Portable => verify_portable(report.try_clone()?, &SEALED),
    }
}

/// What a reader of the report sees from offset 0.
fn contents(report: &mut File) -> Vec<u8> {
    report.rewind().unwrap();
    let mut bytes = Vec::new();
    report.read_to_end(&mut bytes).unwrap();
    bytes
}

#[test]
fn a_sealed_report_is_verified_then_empty_so_the_worker_writes_from_the_start() {
    for &link in Link::every() {
        let report = Report::create(link, c"fastgate-test-report", &SEALED, b"").unwrap();
        let mut writer = report.try_clone().unwrap();
        verify(link, &writer).unwrap_or_else(|e| panic!("{link:?}: {e}"));
        writer.write_all(b"result").unwrap();
        let mut file = report.into_file();
        assert_eq!(contents(&mut file), b"result", "{link:?}");
    }
}

#[test]
fn what_a_report_hands_over_is_read_before_the_seal_is_checked_and_never_reported() {
    for &link in Link::every() {
        let report = Report::create(link, c"fastgate-test-report", &SEALED, b"known").unwrap();
        let mut writer = report.try_clone().unwrap();
        let handed = handed_in(writer.try_clone().unwrap());
        assert_eq!(&handed.unwrap()[SEAL..], b"known", "{link:?}");
        verify(link, &writer).unwrap_or_else(|e| panic!("{link:?}: {e}"));
        writer.write_all(b"result").unwrap();
        let mut file = report.into_file();
        assert_eq!(contents(&mut file), b"result", "{link:?}");
    }
}

#[test]
fn a_worker_writes_after_what_it_was_handed_without_a_seal() {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(b"known").unwrap();
    let handed = handed_in(file.try_clone().unwrap());
    assert_eq!(handed.as_deref(), Some(&b"known"[..]));
    file.write_all(b" result").unwrap();
    assert_eq!(contents(&mut file), b"known result");
}

#[test]
fn a_report_with_another_seal_is_refused_and_nothing_of_it_survives() {
    for &link in Link::every() {
        let report = Report::create(link, c"fastgate-test-report", &[9; SEAL], b"old").unwrap();
        let mut file = report.into_file();
        let error = verify(link, &file).expect_err("a foreign seal");
        assert_eq!(
            error.to_string(),
            "the execution recipe changed while the job waited",
            "{link:?}"
        );
        assert!(contents(&mut file).is_empty(), "{link:?}");
    }
}

#[test]
fn a_report_shorter_than_its_seal_is_refused() {
    for &link in Link::every() {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&SEALED[..SEAL - 1]).unwrap();
        file.rewind().unwrap();
        assert!(verify(link, &file).is_err(), "{link:?}");
    }
}

#[test]
fn a_capture_returns_what_was_written_and_refuses_a_full_one() {
    for &link in Link::every() {
        let mut capture = Capture::create(link, c"fastgate-test-capture", 8).unwrap();
        capture.writer().unwrap().write_all(b"ok").unwrap();
        assert_eq!(
            capture.take().unwrap(),
            Taken::Text("ok".into()),
            "{link:?}"
        );

        let mut full = Capture::create(link, c"fastgate-test-capture", 8).unwrap();
        let mut writer = full.writer().unwrap();
        writer.write_all(b"12345678").unwrap();
        // The native capture is sealed at its size; the portable one grows and is refused on read.
        let _ = writer.write_all(b"9");
        drop(writer);
        assert_eq!(full.take().unwrap(), Taken::Full, "{link:?}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn the_native_capture_cannot_grow_past_its_capacity() {
    let capture = Capture::create(Link::Native, c"fastgate-test-capture", 8).unwrap();
    let mut writer = capture.writer().unwrap();
    writer.write_all(b"12345678").unwrap();
    assert!(writer.write_all(b"9").is_err());
    assert_eq!(writer.metadata().unwrap().len(), 8);
}

#[test]
fn this_process_names_itself_by_a_birth_another_reader_agrees_on() {
    let (pid, birth) = this_process().unwrap();
    assert_eq!(pid, std::process::id());
    assert_eq!(birth_of(pid), Some(birth));
    assert!(same_process(pid, birth));
    assert!(!same_process(pid, birth.wrapping_add(1)));
}

#[test]
fn a_coordinator_is_the_parent_only_with_its_own_birth() {
    let parent = fastgate_base::process::Identity::parent()
        .unwrap()
        .expect("the test harness's parent runs");
    let birth = birth_of(parent.pid).expect("the parent can be read");
    assert!(is_parent((parent.pid, birth)));
    assert!(!is_parent((parent.pid, birth.wrapping_add(1))));
    assert!(!is_parent((std::process::id(), birth)));
}

#[cfg(target_os = "linux")]
#[test]
fn a_test_build_takes_the_link_its_switch_names() {
    // The switch is read from the environment, which a test must not change under its siblings,
    // so the choice is checked in a child of this test binary.
    let test = "tests::a_test_build_takes_the_link_its_switch_names";
    if let Some(expected) = std::env::var_os("FG_TEST_LINK_EXPECT") {
        let got = format!("{:?}", Link::host());
        assert_eq!(got, expected.to_string_lossy());
        return;
    }
    for (value, expected) in [
        (None, "Native"),
        (Some("native"), "Native"),
        (Some("portable"), "Portable"),
    ] {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", test, "--test-threads=1"])
            .env("FG_TEST_LINK_EXPECT", expected);
        match value {
            Some(value) => child.env(super::SELECT_ENV, value),
            None => child.env_remove(super::SELECT_ENV),
        };
        let out = fastgate_base::launch::output(&mut child).unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        // A name that matches no test also ends with success, so the count proves the child ran it.
        assert!(
            out.status.success() && said.contains("1 passed"),
            "{value:?}: {said}"
        );
    }
}

#[test]
fn a_worker_whose_stdout_is_a_pipe_writes_its_seal_first() {
    let (mut reader, writer) = std::io::pipe().unwrap();
    #[cfg(unix)]
    let writer = File::from(std::os::fd::OwnedFd::from(writer));
    #[cfg(windows)]
    let writer = File::from(std::os::windows::io::OwnedHandle::from(writer));
    echo_seal(writer, &SEALED).unwrap();
    let mut echoed = Vec::new();
    reader.read_to_end(&mut echoed).unwrap();
    assert_eq!(echoed, SEALED);
}

/// A worker's stdout that is a pipe is never taken for a report file it could read back, and a
/// file on disk is. Windows names a pipe a plain file with no times, so the times tell them apart.
#[test]
fn a_pipe_is_never_taken_for_a_report_file() {
    let (_reader, writer) = std::io::pipe().expect("a pipe");
    #[cfg(windows)]
    let pipe = File::from(std::os::windows::io::OwnedHandle::from(writer));
    #[cfg(unix)]
    let pipe = File::from(std::os::fd::OwnedFd::from(writer));
    assert!(!super::report::reads_back(&pipe).expect("a pipe is read"));
    let file = tempfile::tempfile().expect("a file");
    assert!(super::report::reads_back(&file).expect("a file is read"));
}
