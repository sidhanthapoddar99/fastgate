use super::{common, fixture, fs};

#[test]
fn a_fresh_native_check_sizes_the_next_comparable_edit() {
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
    fs::write(source, "another edit\n").unwrap();
    assert!((256 << 20..cold).contains(&check()));
}
