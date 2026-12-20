//! The search path the verdict tests hand a lookup, a tool question or a helper: the fixture's own
//! folders first, then the host's `PATH` tidied the way a real run tidies a workload's. A test's
//! answer must not depend on the machine it runs on, and a host `PATH` can hold a folder whose
//! name fastgate never opens, such as an agent session's `.cswap` folder. A real run drops such a
//! folder before any lookup, so a test that handed the raw host `PATH` on would be refused where
//! no run is.

use std::ffi::OsStr;
use std::path::PathBuf;

/// The host's `PATH` as a run's workload gets it.
pub(super) fn host() -> String {
    with(&[])
}

/// The host's variables, with its `PATH` as [`host`] gives it.
pub(super) fn host_env() -> std::collections::BTreeMap<String, String> {
    let mut env: std::collections::BTreeMap<String, String> = std::env::vars().collect();
    env.insert("PATH".into(), host());
    env
}

/// `first`, in order, then [`host`].
pub(super) fn with(first: &[PathBuf]) -> String {
    from(first, &std::env::var_os("PATH").unwrap_or_default())
}

/// `first`, then `search` tidied as a workload's `PATH` is.
fn from(first: &[PathBuf], search: &OsStr) -> String {
    let root = std::env::temp_dir();
    let tidied = crate::session::search_path::tidied(&root, search)
        .expect("the host PATH keeps a usable folder after tidying");
    let entries = first.iter().cloned().chain(std::env::split_paths(&tidied));
    std::env::join_paths(entries)
        .expect("the test PATH joins")
        .into_string()
        .expect("the test PATH is UTF-8")
}

#[cfg(all(test, unix))]
mod tests {
    use super::from;

    #[test]
    fn a_host_path_that_starts_in_a_folder_fastgate_never_opens_still_finds_a_program() {
        let dir = tempfile::tempdir().unwrap();
        let private = dir.path().join(".cswap/session/bin");
        let fixture = dir.path().join("fixture-bin");
        std::fs::create_dir_all(&private).unwrap();
        std::fs::create_dir_all(&fixture).unwrap();
        std::fs::write(private.join("sh"), "#!/bin/sh\n").unwrap();
        let host = std::env::join_paths([private, "/usr/bin".into(), "/bin".into()]).unwrap();
        let search = from(&[fixture], &host);
        let which: &fastgate_cache::declared::Which<'_> = &|_, _| Ok(None);
        let found = fastgate_cache::declared::program(dir.path(), search.as_ref(), "sh", which);
        assert!(
            matches!(found, Ok(Some(_))),
            "a test PATH must not cross a folder the run drops: {found:?}"
        );
    }
}
