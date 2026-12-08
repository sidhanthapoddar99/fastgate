use super::*;
use std::path::Path;
use std::time::Duration;

const NONCE: &str = "1cf5c180-eaf0-4b5f-86f1-08273c423c94";

/// One of the slice names an older build recorded for a nested tool run: 256 bytes.
const OVERLONG: &str = "app-fastgate_1796051996413_646994_9df52_1a22d0a8f15_1-fastgate_1796051996413_646994-0-fastgate_tool_647041_18ecdbc93efe84bb_0-13-fastgate_1796052041131_661769_a1909_1a22d0b3dee_0-fastgate_1796052041131_661769-0-fastgate_tool_662102_18ecdbd0f1b3f6da_0.slice";
const OVERLONG_RUN: &str = "tool_662102_18ecdbd0f1b3f6da_0";

/// The bound slice name an older build recorded, which fits but sits under a target slice.
const OLD: &str = "app-fastgate_1796050389327_4031798_3d8536_1a22cf20a37_1-fastgate_1796050389327_4031798-0-fastgate_tool_4031895_18ecda55cb60fc8c_0.slice";
const OLD_RUN: &str = "tool_4031895_18ecda55cb60fc8c_0";

/// What systemd reported for `OLD` on the machine that kept it.
const ENDED: &str =
    "LoadState=loaded\nActiveState=inactive\nJob=\nInvocationID=\nControlGroupId=0\n";

fn pending(name: &str) -> String {
    serde_json::json!({"name": name, "nonce": NONCE, "phase": {"state": "pending"}}).to_string()
}

fn bound(name: &str) -> String {
    serde_json::json!({
        "name": name,
        "nonce": NONCE,
        "phase": {
            "state": "bound",
            "device": 32,
            "inode": 84_902_109,
            "invocation": "ea4ac4aa40234932a77e7697c100b227",
        },
    })
    .to_string()
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(2)
}

fn never_stopped(_: &str, _: &OwnedFd, _: &std::path::Path) -> Result<(), String> {
    panic!("recovery tried to stop a slice it must only read")
}

#[test]
fn an_overlong_pending_slice_was_never_created_and_retires_before_anything_is_read() {
    assert!(OVERLONG.len() > name::MAX_UNIT_BYTES);
    let record = pending(OVERLONG);
    assert_eq!(
        recover_with(OVERLONG_RUN, &record, deadline(), never_stopped).map_err(|f| f.why),
        Ok(())
    );
}

#[test]
fn an_overlong_name_proves_nothing_once_bound_or_for_another_run() {
    let claim = |record: &str| serde_json::from_str::<SliceClaim>(record).expect("claim");
    assert!(claim(&pending(OVERLONG)).never_created());
    assert!(
        !claim(&bound(OVERLONG)).never_created(),
        "bound contradicts it"
    );
    let limit = format!(
        "{}.slice",
        "a".repeat(name::MAX_UNIT_BYTES - ".slice".len())
    );
    assert!(
        !claim(&pending(&limit)).never_created(),
        "255 bytes can exist"
    );
    let other = recover_with("tool_other", &pending(OVERLONG), deadline(), never_stopped)
        .expect_err("another run's record");
    assert_eq!(other.kind, Kind::Unchecked);
}

#[test]
fn an_unconfirmed_slice_an_older_build_named_stays_kept_unread() {
    let kept = recover_with(OLD_RUN, &pending(OLD), deadline(), never_stopped)
        .expect_err("an unconfirmed creation can still arrive");
    assert_eq!(kept.kind, Kind::OldShape);
    assert!(kept.why.contains("never confirmed"), "{}", kept.why);
}

#[test]
fn a_bound_slice_an_older_build_named_retires_only_when_systemd_and_its_cgroup_show_it_ended() {
    assert_eq!(judge_ended(OLD, ENDED, true).map_err(|f| f.why), Ok(()));
    let unloaded = "LoadState=not-found\nJob=\n";
    assert_eq!(judge_ended(OLD, unloaded, true).map_err(|f| f.why), Ok(()));

    let linked = judge_ended(OLD, ENDED, false).expect_err("its cgroup is still there");
    assert_eq!(linked.kind, Kind::Running);
    for fields in [
        ENDED.replace("Job=", "Job=813"),
        ENDED.replace("ActiveState=inactive", "ActiveState=active"),
        ENDED.replace(
            "InvocationID=",
            "InvocationID=0f3c4aa40234932a77e7697c100b2271",
        ),
        ENDED.replace("ControlGroupId=0", "ControlGroupId=90"),
        ENDED.replace("Job=\n", ""),
    ] {
        let kept = judge_ended(OLD, &fields, true).expect_err(&fields);
        assert_eq!(kept.kind, Kind::Unchecked, "{fields}");
    }
}

#[test]
fn only_a_slice_under_one_this_build_makes_is_addressed_and_old_names_map_to_systemds_folders() {
    let own = format!("fastgate_{OLD_RUN}.slice");
    let parent = encoded_parent(OLD, &own).expect("well formed");
    assert!(!addressable(parent));
    assert!(addressable(
        "app-fastgate_1796050389327_4031798_3d8536_1a22cf20a37_1"
    ));
    assert!(addressable(&format!(
        "app-{}",
        name::component('q', "lease")
    )));
    assert_eq!(
        encoded_parent("app--x-fastgate_a.slice", "fastgate_a.slice"),
        None
    );
    assert_eq!(
        encoded_parent("app-x/y-fastgate_a.slice", "fastgate_a.slice"),
        None
    );
    let dir = slice_dir(PathBuf::from("/m"), "app-a-b", "app-a-b-c.slice");
    assert_eq!(
        dir,
        Path::new("/m/app.slice/app-a.slice/app-a-b.slice/app-a-b-c.slice")
    );
}
