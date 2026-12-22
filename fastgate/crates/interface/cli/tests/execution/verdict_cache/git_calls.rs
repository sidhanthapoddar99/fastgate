//! A cached run asks Git where the checkout is once in each process that only starts or
//! coordinates. The process that runs a target asks once more for each of its two decisions,
//! whose check that the checkout did not move must read it again; its verdict cache uses the
//! process's own open. No process asks for the common folder on its own.

use super::*;
use std::collections::BTreeMap;

/// Each fastgate process's `git -C` calls, by the process that started them.
pub(super) fn calls_by_process(log: &Path) -> BTreeMap<String, Vec<String>> {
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

/// Checks one run's calls against each process's budget: a process that lists files runs a
/// target and may open the checkout 3 times; any other process may open it once.
fn assert_budgets(run: &str, log: &Path) {
    let by_process = calls_by_process(log);
    assert!(!by_process.is_empty(), "{run}: no git call was logged");
    assert!(
        by_process
            .values()
            .any(|calls| calls.iter().any(|call| call.contains(" ls-files "))),
        "{run}: no process ran the target: {by_process:#?}"
    );
    for (process, calls) in &by_process {
        let opens = calls
            .iter()
            .filter(|call| call.contains(" rev-parse --is-inside-work-tree"))
            .count();
        let leaf = calls.iter().any(|call| call.contains(" ls-files "));
        let budget = if leaf { 3 } else { 1 };
        assert!(
            opens <= budget,
            "{run}: process {process} opened the checkout {opens} times, over its {budget}: {calls:#?}"
        );
        assert!(
            !calls
                .iter()
                .any(|call| call.contains(" rev-parse --path-format=absolute --git-common-dir")),
            "{run}: process {process} asked for the common folder alone: {calls:#?}"
        );
    }
}

/// Puts a `git` first on the search path of `f` that logs each call of fastgate's own, and gives
/// its folder and the log.
pub(super) fn log_git(f: &mut Fixture) -> (tempfile::TempDir, std::path::PathBuf) {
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
    write_script(&bin.path().join("git"), &script);
    f.search = format!("{}:{FIXTURE_PATH}", bin.path().display()).into();
    (bin, log)
}

#[test]
fn a_cached_run_opens_its_checkout_once_per_process_and_decision() {
    let mut f = Fixture::new();
    let (_bin, log) = log_git(&mut f);
    f.run("one");
    assert_budgets("fresh run", &log);
    fs::remove_file(&log).unwrap();
    f.assert_reused();
    assert_budgets("reused run", &log);
}
