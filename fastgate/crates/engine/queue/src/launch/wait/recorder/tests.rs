use super::*;
use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;

#[test]
fn an_active_recorder_only_annotates_confirmed_memory_retirement() {
    let exit = Instant::now();
    let activity = Activity {
        last_active: Some(exit - Duration::from_millis(300)),
        observed_exit: Some(exit),
        ..Activity::default()
    };
    for cause in [
        "run memory pressure stayed above 40%",
        "available memory fell to 1 GiB",
        "systemd recorded an OOM kill in the run",
        "an allocation hit the run's hard memory cap (OOM count 1)",
        "the run hit its hard memory cap (2 max events)",
        "the kernel recorded 1 OOM kill(s) in the run; the cause is unknown",
    ] {
        let mut ended = Ended::Retired(cause.into());
        activity.annotate(&mut ended);
        assert_eq!(ended, Ended::Retired(format!("{cause}. {NOTE}")));
    }
    for mut ended in [
        Ended::Exited(ExitStatus::from_raw(0)),
        Ended::Cancelled(Some(ExitStatus::from_raw(15))),
        Ended::Retired("the output exceeded its allocation".into()),
    ] {
        let original = ended.clone();
        activity.annotate(&mut ended);
        assert_eq!(ended, original);
    }
    let stale = Activity {
        last_active: Some(exit - RECENT - Duration::from_millis(1)),
        ..activity
    };
    let mut ended = Ended::Retired("systemd recorded an OOM kill in the run".into());
    let original = ended.clone();
    stale.annotate(&mut ended);
    assert_eq!(ended, original);
}
