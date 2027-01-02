//! An explicit Cargo -j beside a Make jobserver causes a warning even
//! on a clean project. Both Clippy stages deny warnings.
use super::{LINT_ALONE, TYPECHECK_ALONE, common, host_rustup_home, sources, workspace_with};
use rustix::fs::{CWD, Mode, mkfifoat};
use std::io::Write;

#[test]
fn clippy_under_make_uses_the_inherited_jobserver_and_the_funded_count() {
    let temp = tempfile::tempdir().unwrap();
    let pipe = temp.path().join("jobs");
    mkfifoat(CWD, &pipe, Mode::RUSR | Mode::WUSR).unwrap();
    let mut server = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&pipe)
        .unwrap();
    server.write_all(b"+++").unwrap();
    let flags = format!("-j4 --jobserver-auth=fifo:{}", pipe.display());
    let rustup = host_rustup_home();
    for (kind, checks) in [("lint", LINT_ALONE), ("types", TYPECHECK_ALONE)] {
        let sample = workspace_with(
            checks,
            "pub fn value() {}\n",
            "pub fn use_it() { mathlib::value(); }\n",
        );
        sample.config(&[
            ("fastgate.yaml", "checks: { parallel: false }\n"),
            ("boundaries/sources.yaml", &sources(checks)),
        ]);
        super::jobs::record_jobs(&sample);
        let env = [
            common::FIXED_QUEUE,
            ("RUSTUP_HOME", rustup.as_str()),
            ("MAKEFLAGS", flags.as_str()),
        ];
        let (doc, out) = sample.json_env(&["run", "--only", kind], &env);
        assert_eq!(common::code(&out), 0, "{kind} under make: {doc}");
        let jobs = std::fs::read_to_string(sample.dir.path().join(".git/num-jobs")).unwrap();
        assert_eq!(jobs, "1", "{kind} under make: {doc}");
    }
}
