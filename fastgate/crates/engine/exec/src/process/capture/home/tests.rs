use super::*;

#[test]
fn dual_monitor_and_retire_failure_preserves_monitor_cause_for_observed_and_retire_for_capture() {
    let failed = settle_monitor_failure("monitor broke".into(), (), |_| {
        Err("retirement failed".into())
    });
    assert!(!failed.proved);
    assert_eq!(failed.wall, None);
    // `run_redirected_observed` reads `failed.why` and marks retirement unproved.
    assert_eq!(failed.why, "monitor broke");
    // `finish` and Windows `native_case` call `into_cause()` which prefers retirement error.
    assert_eq!(failed.into_cause(), "retirement failed");

    let retired = settle_monitor_failure("monitor broke".into(), (), |_| Ok(Retire::Clean));
    assert!(retired.proved);
    assert_eq!(retired.why, "monitor broke");
    assert_eq!(retired.into_cause(), "monitor broke");
}

#[cfg(windows)]
#[test]
fn a_job_that_could_not_be_made_fails_the_first_start_with_its_cause() {
    let home = Home::unmade("the Job could not be made: fixture refusal");
    let spec = Spec {
        argv: &["never-started".to_owned()],
        env: Vec::new(),
        unexported: &[],
        removed: &[],
        isolated: true,
        cwd: Path::new("."),
        marker: PathBuf::new(),
    };
    let limit = Duration::from_secs(60);
    let started = start(&home, &spec, Instant::now() + limit, limit, None);
    assert!(
        matches!(started, Err(Failed::Start(why)) if why.contains("fixture refusal")),
        "a capture reports the cause as a failed start"
    );
}

#[test]
fn both_streams_reach_a_sink_that_takes_both() {
    use std::io::{Read, Seek};
    let mut file = tempfile::tempfile().unwrap();
    deliver(Sink::Both(file.try_clone().unwrap()), b"out\n", b"err\n").unwrap();
    let (mut pipe, writer) = std::io::pipe().unwrap();
    deliver(Sink::Piped(writer), b"out\n", b"err\n").unwrap();
    let (mut kept, mut piped) = (String::new(), String::new());
    file.rewind().unwrap();
    file.read_to_string(&mut kept).unwrap();
    pipe.read_to_string(&mut piped).unwrap();
    assert_eq!([kept, piped], ["out\nerr\n", "out\nerr\n"]);
}
