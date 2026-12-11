//! Old case records: each run keeps `runs/<run>/`, one record per case, for timing reports after
//! the run. A folder whose run file is gone (the run ended) and that nothing wrote to for `gc::KEEP` is
//! removed, so the records do not grow without end.

use crate::ident;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// Remove the case folders of ended runs older than `keep` under the server folder `dir`, and
/// return the runs whose folders went. A folder that cannot be read or removed is left alone.
pub(crate) fn case_records(dir: &Path, keep: Duration, now: SystemTime) -> Vec<String> {
    let runs = dir.join("runs");
    let Ok(entries) = std::fs::read_dir(&runs) else {
        return Vec::new();
    };
    let mut gone = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let ended = ["json", crate::runfile::CLOSING_EXTENSION]
            .iter()
            .all(|ext| !runs.join(format!("{name}.{ext}")).exists());
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age >= keep);
        let is_folder = entry.file_type().is_ok_and(|t| t.is_dir());
        if ident::is_run(&name)
            && is_folder
            && ended
            && old
            && std::fs::remove_dir_all(&path).is_ok()
        {
            gone.push(name);
        }
    }
    gone.sort();
    gone
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN_A: &str = "0123456789abcdef";
    const RUN_B: &str = "fedcba9876543210";

    #[test]
    fn only_old_folders_of_ended_runs_go() {
        let dir = tempfile::tempdir().expect("temp");
        let runs = dir.path().join("runs");
        for name in [RUN_A, RUN_B, "not-a-run"] {
            std::fs::create_dir_all(runs.join(name)).expect("mkdir");
        }
        std::fs::write(runs.join(format!("{RUN_B}.json")), "{}").expect("write");
        let later = SystemTime::now() + crate::gc::KEEP + Duration::from_secs(60);
        assert_eq!(
            case_records(dir.path(), crate::gc::KEEP, SystemTime::now()),
            Vec::<String>::new()
        );
        assert_eq!(
            case_records(dir.path(), crate::gc::KEEP, later),
            vec![RUN_A.to_owned()]
        );
        assert!(runs.join(RUN_B).exists(), "a live run keeps its records");
        assert!(
            runs.join("not-a-run").exists(),
            "only a run's folder is removed"
        );
    }
}
