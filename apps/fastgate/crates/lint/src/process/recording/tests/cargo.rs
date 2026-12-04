use super::*;

const CLEAN: &str = concat!(
    r#"{"reason":"compiler-artifact","package_id":"path+file:///p#example@0.1.0","manifest_path":"/p/Cargo.toml","target":{"name":"example","kind":["lib"],"crate_types":["lib"],"src_path":"/p/src/lib.rs","edition":"2024","doc":true,"doctest":true,"test":true},"profile":{"opt_level":"0","debuginfo":0,"debug_assertions":true,"overflow_checks":true,"test":false},"features":[],"filenames":["/build/libexample.rmeta"],"executable":null,"fresh":false}"#,
    "\n",
    r#"{"reason":"build-finished","success":true}"#,
);

fn add_inventory(recording: &Recording) {
    recording.cargo("unit", CLEAN, Path::new("/p"), Path::new("/build"));
}

#[test]
fn the_cargo_inventory_belongs_to_the_completed_trace() {
    let recording = Recording::probed(Ok(true));
    let run = recording.begin("unit");
    recording.add(
        target(Role::Check),
        Child::Recorded(Box::new(log())),
        child_cost(),
    );
    add_inventory(&recording);
    assert!(recording.take("unit").is_none());
    drop(run);
    let completed = recording.take("unit").expect("completed unit");
    let artifacts = completed.cargo.expect("recorded inventory").artifacts;
    assert_eq!(artifacts[0].fresh, Some(false));
}

#[test]
fn an_unrecorded_or_refused_check_keeps_no_cargo_inventory() {
    let recording = Recording::probed(Ok(true));
    let cases = [
        Child::NotRecorded("tracer unavailable".into()),
        Child::Refused("incomplete trace".into()),
    ];
    for child in cases {
        let run = recording.begin("unit");
        recording.add(target(Role::Check), child, child_cost());
        add_inventory(&recording);
        drop(run);
        let completed = recording.take("unit").expect("completed unit");
        assert!(completed.cargo.is_none());
    }
}

#[test]
fn a_duplicate_job_drops_the_cargo_inventory_and_frees_its_allowance() {
    let recording = Recording::probed(Ok(true));
    let allowance = recording.lock().retention.available();
    let first = recording.begin("unit");
    recording.add(
        target(Role::Check),
        Child::Recorded(Box::new(log())),
        child_cost(),
    );
    add_inventory(&recording);
    let second = recording.begin("unit");
    assert_eq!(recording.lock().retention.available(), allowance);
    drop(first);
    drop(second);
    let completed = recording.take("unit").expect("duplicate unit");
    assert!(completed.cargo.is_none());
}
