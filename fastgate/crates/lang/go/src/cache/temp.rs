//! The folder Go builds and links test programs in. It is on disk, because the programs of one
//! module can take gigabytes at once, and its path is the same in every run, because a test that
//! asks for a temporary folder reads the path and Go keys the test's result by what it read.

use fastgate_diag::{Diagnostic, codes::run as code};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, SystemTime};

const KEY: &str = "GOTMPDIR";
/// No run lasts this long, so what is older was left by one that was killed.
const LEFT: Duration = Duration::from_secs(24 * 60 * 60);

/// Gives `env` the project's folder, emptied of what killed runs left. A value a person set wins,
/// and that folder is theirs to empty.
pub(crate) fn apply(
    own: &BTreeMap<String, String>,
    env: &mut BTreeMap<String, String>,
    shared: fastgate_run::language::Folder<'_>,
) -> fastgate_diag::Result<()> {
    let set = match own.get(KEY) {
        Some(value) => !value.is_empty(),
        None => std::env::var_os(KEY).is_some_and(|value| !value.is_empty()),
    };
    if set {
        return Ok(());
    }
    let folder = shared()?;
    sweep(&folder);
    let path = folder.into_os_string().into_string().map_err(|_| {
        Diagnostic::error(
            &code::CANNOT_START,
            "the path of Go's temporary folder cannot be passed to Go as text",
        )
        .boxed()
    })?;
    env.insert(KEY.into(), path);
    Ok(())
}

/// Removes what is older than a day. What cannot be read or removed stays for the next
/// run: it takes disk space and can change no result.
pub fn sweep(folder: &Path) {
    if fastgate_base::fs::regular::open_plain_dir(folder).is_ok() {
        sweep_at(folder, SystemTime::now());
    }
}

fn sweep_at(folder: &Path, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        // Hidden files belong to the store, including the claim on this short name.
        if entry.file_name().as_encoded_bytes().starts_with(b".") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let age = meta
            .modified()
            .ok()
            .and_then(|at| now.duration_since(at).ok());
        if age.is_some_and(|age| age > LEFT) {
            let _ = if meta.is_dir() {
                std::fs::remove_dir_all(entry.path())
            } else {
                std::fs::remove_file(entry.path())
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_is_older_than_a_day_is_removed() {
        let folder = tempfile::tempdir().expect("folder");
        let left = folder.path().join("go-build1");
        std::fs::create_dir_all(left.join("b001")).expect("a leftover");
        std::fs::write(left.join("b001/a.test"), "program").expect("its program");
        let owner = folder.path().join(".owner");
        std::fs::write(&owner, "project").unwrap();
        let now = SystemTime::now();
        sweep_at(folder.path(), now + LEFT - Duration::from_secs(60));
        assert!(left.exists(), "it may be a run's that still goes on");
        sweep_at(folder.path(), now + LEFT + Duration::from_secs(60));
        assert!(!left.exists());
        assert!(owner.exists(), "sweeping must preserve the project claim");
    }

    #[test]
    fn a_folder_a_person_set_wins() {
        let shared = || Ok(std::path::PathBuf::from("/unused"));
        let own = BTreeMap::from([(KEY.to_owned(), "/mine".to_owned())]);
        let mut env = own.clone();
        apply(&own, &mut env, &shared).expect("theirs");
        assert_eq!(env[KEY], "/mine");
        let empty = BTreeMap::from([(KEY.to_owned(), String::new())]);
        apply(&empty, &mut env, &shared).expect("ours");
        assert_eq!(env[KEY], "/unused");
    }
}
