//! The values a run file leaves out because they look secret. The file keeps a keyed hash of each,
//! so a collection after a crash gives a hook its own value of a name only when it is the run's,
//! and never runs the hook with a value missing, where it could fall back to another resource.

use crate::runfile::RunFile;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;

/// The key's file in fastgate's database home, private to its owner. A hash under it proves a
/// value only to someone who can read the key, who can read the run's own files anyway.
const KEY_FILE: &str = "withheld.key";

/// A keyed hash of each of `values`, by name, under the key of the home that holds `server`.
pub(crate) fn proofs(
    server: &Path,
    values: &BTreeMap<String, String>,
) -> fastgate_diag::Result<BTreeMap<String, String>> {
    if values.is_empty() {
        return Ok(BTreeMap::new());
    }
    let key = made_key(&home(server))?;
    Ok(values
        .iter()
        .map(|(name, value)| (name.clone(), proof(&key, name, value)))
        .collect())
}

/// The run file a hook of a collection starts from: the run's record, with the collection's own
/// value of each name the record left out, once the record's hash proves it the run's. A value
/// missing or not the run's is named, and no hook runs, so the lease stays for a collection that
/// has them. A live session has every value already.
pub(crate) fn restored(
    rf: &RunFile,
    own: impl IntoIterator<Item = (OsString, OsString)>,
) -> Result<Cow<'_, RunFile>, Vec<String>> {
    let Some(recorded) = rf.launch.as_ref().filter(|_| rf.within.is_none()) else {
        return Ok(Cow::Borrowed(rf));
    };
    if !rf.unwritable.is_empty() {
        return Err(vec![format!(
            "it did not run: the run that made the copy had {}, whose values are not text, so no \
             record holds them, and the hook could act on another resource without them; the \
             copy stays",
            rf.unwritable.join(", ")
        )]);
    }
    if rf.withheld.is_empty() {
        return Ok(Cow::Borrowed(rf));
    }
    let key = std::fs::read_to_string(home(&rf.server_dir()).join(KEY_FILE)).unwrap_or_default();
    let own: BTreeMap<OsString, OsString> = own.into_iter().collect();
    let mut launch = recorded.clone();
    let mut missing = Vec::new();
    for (name, hash) in &rf.withheld {
        let value = own.get(&OsString::from(name)).and_then(|v| v.to_str());
        match value.filter(|value| !key.is_empty() && proof(&key, name, value) == *hash) {
            Some(value) => {
                launch.set.insert(name.clone(), value.to_owned());
            }
            None => missing.push(name.as_str()),
        }
    }
    if missing.is_empty() {
        let mut whole = rf.clone();
        whole.launch = Some(launch);
        whole.withheld.clear();
        return Ok(Cow::Owned(whole));
    }
    Err(vec![format!(
        "it did not run: the run that made the copy had {}, which this process has not with the \
         same value; collect where the run's value holds, so the hook acts on the run's own \
         resources",
        missing.join(", ")
    )])
}

/// fastgate's database home, which holds every server's folder.
fn home(server: &Path) -> std::path::PathBuf {
    server.parent().unwrap_or(server).to_owned()
}

/// The home's key, made at its first use. Two runs that make it at once keep the first one's.
fn made_key(home: &Path) -> fastgate_diag::Result<String> {
    let path = home.join(KEY_FILE);
    if let Ok(key) = std::fs::read_to_string(&path) {
        return Ok(key);
    }
    let fresh =
        crate::wire::random_hex(32).map_err(|e| crate::server::state_error(&path, "made", &e))?;
    let (made, _) = fastgate_base::fs::atomic::create_new(&path, fresh.as_bytes())?;
    if made {
        return Ok(fresh);
    }
    std::fs::read_to_string(&path).map_err(|e| crate::server::state_error(&path, "read", &e))
}

fn proof(key: &str, name: &str, value: &str) -> String {
    let mut hash = Sha256::new();
    for part in [key, name, value] {
        hash.update(part.len().to_le_bytes());
        hash.update(part.as_bytes());
    }
    fastgate_base::hex::encode(hash.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    use fastgate_base::env::LaunchEnv;

    fn run(dir: &Path, values: &[(&str, &str)]) -> RunFile {
        let mut rf = RunFile::fixture(dir);
        let values = values
            .iter()
            .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()));
        rf.launch = Some(LaunchEnv {
            isolated: true,
            ..LaunchEnv::default()
        });
        rf.withheld = proofs(&rf.server_dir(), &values.collect()).expect("proofs");
        rf
    }

    fn own(pairs: &[(&str, &str)]) -> Vec<(OsString, OsString)> {
        pairs
            .iter()
            .map(|(n, v)| ((*n).into(), (*v).into()))
            .collect()
    }

    #[test]
    fn a_collection_gives_a_hook_a_withheld_value_only_when_it_is_the_runs() {
        let dir = tempfile::tempdir().expect("dir");
        let rf = run(dir.path(), &[("TENANT_KEY", "blue")]);
        let kept = std::fs::read_to_string(home(&rf.server_dir()).join(KEY_FILE)).expect("key");
        assert_eq!(kept.len(), 64, "a key of 32 random bytes");
        assert!(!serde_json::to_string(&rf).expect("json").contains("blue"));
        let whole = restored(&rf, own(&[("TENANT_KEY", "blue")])).expect("proved");
        let set = whole.launch.clone().expect("a launch").set;
        assert_eq!(set.get("TENANT_KEY").map(String::as_str), Some("blue"));
        for collector in [own(&[]), own(&[("TENANT_KEY", "red")])] {
            let notes = restored(&rf, collector).expect_err("no hook without the run's value");
            assert!(notes[0].contains("TENANT_KEY"), "{notes:?}");
            assert!(!notes[0].contains("blue"), "{notes:?}");
        }
    }

    #[test]
    fn a_collection_runs_no_hook_when_the_run_had_a_value_that_is_not_text() {
        let dir = tempfile::tempdir().expect("dir");
        let mut rf = run(dir.path(), &[]);
        rf.unwritable = vec!["TENANT_ROOT".into()];
        let notes = restored(&rf, own(&[("TENANT_ROOT", "/srv/shared")])).expect_err("no hook");
        assert!(notes[0].contains("TENANT_ROOT"), "{notes:?}");
    }

    #[test]
    fn the_key_is_private_and_kept_across_runs() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("dir");
        let first = run(dir.path(), &[("A_TOKEN", "x")]);
        let second = run(dir.path(), &[("A_TOKEN", "x")]);
        assert_eq!(first.withheld, second.withheld);
        let key = home(&first.server_dir()).join(KEY_FILE);
        let mode = std::fs::metadata(key).expect("key").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
