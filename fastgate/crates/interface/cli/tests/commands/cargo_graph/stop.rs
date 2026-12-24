//! Ctrl-C while Cargo does not answer.

use super::workspace;
use crate::common::interrupt::interrupt_when;
use crate::common::{LIGHT_JOBS, alive, fixture, stdout, tidy};
use std::fs;
use std::os::unix::process::ExitStatusExt;

/// The starter asks Cargo what a change reaches, and the coordinator asks again. Cargo hangs for one
/// of them. It ends with the run, and Ctrl-C is no fault of the run.
#[test]
fn a_stop_ends_a_question_to_cargo() {
    let sample = workspace();
    let pid = sample.home.path().join("asked");
    // The coordinator is started as `__run`, and the starter as `run`.
    for (asks, ended) in [("run", (None, Some(2))), ("__run", (Some(130), None))] {
        let shim = format!(
            "if [ \"$1\" = metadata ] && tr '\\0' '\\n' < /proc/$PPID/cmdline | grep -qx {asks}; then\n\
             echo $$ > {pid:?}; exec sleep 300; fi"
        );
        let path = fixture::cargo_shim(sample.home.path(), &shim);
        let mut command = sample.command();
        command.args(["run", "--json", "--changed", "HEAD"]);
        command.envs(fixture::tool_homes()).envs([LIGHT_JOBS]);
        command.env("PATH", path);
        let told = || fs::read_to_string(&pid).is_ok_and(|pid| pid.ends_with('\n'));
        let out = interrupt_when(&mut command, told);
        let cargo = fs::read_to_string(&pid).unwrap().trim().parse().unwrap();
        let left = alive(cargo);
        tidy(cargo);
        assert!(!left, "{asks}: Cargo goes on");
        let got = (out.status.code(), out.status.signal());
        assert_eq!(got, ended, "{asks}: {}", stdout(&out));
        fs::remove_file(&pid).unwrap();
    }
}
