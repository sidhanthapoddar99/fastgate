use super::{common, fixture, fs};
use crate::common::Sample;
use serde_json::Value;

#[test]
fn a_fresh_native_check_records_a_sample_and_the_next_edit_keeps_its_declared_cap() {
    if common::guard_off() {
        return;
    }
    let sample = fixture();
    let source = sample.dir.path().join("app/a.py");
    let check = || {
        let output = sample.run_env(&["lint", "--json"], &[(common::NATIVE_MEMORY, "512")]);
        let report = common::assert_json_exit(&output, 0);
        assert_eq!(report["outcome"], "checked", "{report}");
        report["memory_bytes"].as_u64().expect("verified grant")
    };

    fs::write(&source, "first edit\n").unwrap();
    let cold = check();
    assert_eq!(cold, 512 << 20);
    assert_eq!(saved_samples(&sample), 1);
    fs::write(source, "another edit\n").unwrap();
    assert_eq!(check(), cold);
    assert_eq!(saved_samples(&sample), 2);
}

fn saved_samples(sample: &Sample) -> usize {
    let peaks = sample.home.path().join("fastgate/queue/v1/peaks");
    let history = fs::read_dir(peaks)
        .unwrap()
        .flat_map(|project| fs::read_dir(project.unwrap().path()).unwrap())
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name.starts_with("native-check-v2_lint_") && name.ends_with(".edit.json")
                })
        })
        .expect("the verified native check saved workload measurements");
    let doc: Value = serde_json::from_slice(&fs::read(history).unwrap()).unwrap();
    let runs = doc["runs"].as_array().expect("workload runs");
    assert!(
        runs.iter()
            .all(|run| run["peak"].as_u64().is_some_and(|peak| peak > 0))
    );
    runs.len()
}
