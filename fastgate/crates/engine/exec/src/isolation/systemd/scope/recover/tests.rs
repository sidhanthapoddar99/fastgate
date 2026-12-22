use super::*;
use std::path::Path;
use std::time::Duration;

const RUN: &str = "tool_662102_18ecdbd0f1b3f6da_0";

fn own() -> String {
    name::slice_unit(None, &name::component('r', RUN))
}

/// A record for `RUN` that names the slice `name` in `phase`.
fn record(name: &str, phase: &serde_json::Value) -> String {
    let nonce = "1cf5c180-eaf0-4b5f-86f1-08273c423c94";
    serde_json::json!({"name": name, "nonce": nonce, "logical": RUN, "phase": phase}).to_string()
}

fn pending(name: &str) -> String {
    record(name, &serde_json::json!({"state": "pending"}))
}

/// Recovers `record` for `run`, and fails the test when that tries to stop anything.
fn read_only(run: &str, record: &str) -> Result<(), Fault> {
    let deadline = Instant::now() + Duration::from_secs(30);
    recover_with(run, record, deadline, |_, _, _| {
        panic!("recovery tried to stop a slice it must only read")
    })
}

#[test]
fn an_overlong_name_proves_a_slice_was_never_created_until_it_is_bound() {
    let nested = |bytes: usize| {
        let tail = format!("-{}-{}", name::component('q', "lease"), own());
        format!("{}{tail}", "a".repeat(bytes - tail.len()))
    };
    let overlong = nested(name::MAX_UNIT_BYTES + 1);
    assert_eq!(
        read_only(RUN, &pending(&overlong)).map_err(|f| f.why),
        Ok(())
    );

    let claim = |record: &str| serde_json::from_str::<SliceClaim>(record).expect("claim");
    let bound = serde_json::json!({
        "state": "bound",
        "device": 32,
        "inode": 84_902_109,
        "invocation": "ea4ac4aa40234932a77e7697c100b227",
    });
    assert!(
        !claim(&record(&overlong, &bound)).never_created(),
        "bound contradicts it"
    );
    assert!(
        !claim(&pending(&nested(name::MAX_UNIT_BYTES))).never_created(),
        "255 bytes can exist"
    );
    let other = read_only("tool_other", &pending(&overlong)).expect_err("another run's record");
    assert_eq!(other.kind, Kind::Unchecked);
}

#[test]
fn a_record_this_build_would_not_write_is_kept_and_nothing_is_stopped() {
    let unnamed_run = serde_json::json!({
        "name": own(),
        "nonce": "1cf5c180-eaf0-4b5f-86f1-08273c423c94",
        "phase": {"state": "pending"},
    });
    for record in [
        unnamed_run.to_string(),
        pending(&format!("fastgate_{RUN}.slice")),
        pending(&format!("app-fastgate_1796050389327_4031798-{}", own())),
        own(),
    ] {
        let kept = read_only(RUN, &record).expect_err(&record);
        assert_eq!(kept.kind, Kind::Unchecked, "{record}");
    }
}

#[test]
fn a_slice_is_found_only_alone_or_in_a_known_parent() {
    let found = |parent: &str| parents(&format!("{parent}-{}", own()), &own(), true);
    let [lease, target, run] = ['q', 't', 'r'].map(|kind| name::component(kind, "x"));
    assert_eq!(parents(&own(), &own(), true), Some(PathBuf::new()));
    for leaf in [
        lease.clone(),
        format!("{lease}-{run}"),
        format!("{lease}-{run}-{target}"),
        format!("{lease}-{run}-{target}-{run}"),
    ] {
        let folders = found(&format!("cap-a-{leaf}")).expect("a slice this build makes");
        assert!(folders.starts_with("cap.slice/cap-a.slice"), "{folders:?}");
        assert_eq!(
            folders.file_name(),
            Path::new(&format!("cap-a-{leaf}.slice")).file_name()
        );
        assert_eq!(folders.components().count(), 2 + leaf.split('-').count());
    }
    assert!(parents(&format!("app-{lease}-{run}-{}", own()), &own(), false).is_none());
    for parent in [
        "app".to_owned(),
        format!("app-{run}"),
        format!("app--{lease}"),
        format!("app-x/y-{lease}"),
        format!("app-{lease}-"),
    ] {
        assert_eq!(found(&parent), None, "{parent}");
    }
}
