//! A cached run asks Git where the checkout is once per process, plus once for each verdict
//! decision that confirms the checkout did not move, and never again for its common folder.

use super::*;
use std::collections::BTreeMap;

/// Each fastgate process's `git -C` calls, by the process that started them.
fn calls_by_process(log: &Path) -> BTreeMap<String, Vec<String>> {
    let mut by_process = BTreeMap::<String, Vec<String>>::new();
    for line in fs::read_to_string(log).unwrap_or_default().lines() {
        let (process, call) = line.split_once(' ').unwrap();
        by_process
            .entry(process.to_owned())
            .or_default()
            .push(call.to_owned());
    }
    by_process
}

#[test]
fn a_cached_run_opens_its_checkout_once_per_process_and_decision() {
    let mut f = Fixture::new();
    let bin = tempfile::tempdir().unwrap();
    let log = bin.path().join("calls");
    let git = FIXTURE_PATH
        .split(':')
        .map(|dir| Path::new(dir).join("git"))
        .find(|path| path.is_file())
        .expect("git on the fixture path");
    // The reporter's own `git rev-parse` has no `-C`, so only fastgate's calls are logged.
    let script = format!(
        "#!/bin/sh\ncase \"$1\" in -C) printf '%s %s\\n' \"$PPID\" \"$*\" >> '{}';; esac\nexec '{}' \"$@\"\n",
        log.display(),
        git.display()
    );
    fs::write(bin.path().join("git"), script).unwrap();
    fs::set_permissions(bin.path().join("git"), fs::Permissions::from_mode(0o700)).unwrap();
    f.search = format!("{}:{FIXTURE_PATH}", bin.path().display()).into();
    f.run("one");
    fs::remove_file(&log).unwrap();
    f.assert_reused();

    let by_process = calls_by_process(&log);
    assert!(!by_process.is_empty(), "no git call was logged");
    for (process, calls) in &by_process {
        let opens = calls
            .iter()
            .filter(|call| call.contains(" rev-parse --is-inside-work-tree"))
            .count();
        // One shared open, the verdict cache's own, and one check for each of its two decisions.
        assert!(
            opens <= 4,
            "process {process} opened the checkout {opens} times: {calls:#?}"
        );
        assert!(
            !calls
                .iter()
                .any(|call| call.contains(" rev-parse --path-format=absolute --git-common-dir")),
            "process {process} asked for the common folder alone: {calls:#?}"
        );
    }
}
