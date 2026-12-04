use super::*;
use fastgate_config::{Find, LoadOptions};

#[test]
fn only_an_eligible_per_file_target_can_supply_an_idle_job() {
    let directory =
        tempfile::tempdir_in(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target"))
            .unwrap();
    let config = directory.path().join("fastgate.toml");
    std::fs::write(
        &config,
        "[target.files]\nrunner = 'command'\nper-file = { files = ['*.test'], command = ['/bin/true', '{file}'] }\n\
         [target.whole]\nrunner = 'command'\ncommand = ['/bin/true']\n\
         [target.integration]\nrunner = 'command'\ntier = 'heavy'\nbudget = '5m'\nper-file = { files = ['*.test'], command = ['/bin/true', '{file}'] }\n",
    )
    .unwrap();
    let loaded = fastgate_config::load(&LoadOptions::files_only(Find::File(config))).unwrap();
    let jobs = eligible_candidates(
        &loaded,
        &["files".into(), "whole".into(), "integration".into()],
        &["source.js".into()],
    );
    assert_eq!(jobs.len(), 1);
    assert_eq!(jobs[0].target, "files");
    assert_eq!(jobs[0].edited, ["source.js"]);
}
