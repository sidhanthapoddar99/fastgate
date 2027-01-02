//! Ctrl-C while Cargo does not answer.

use super::workspace;
use crate::common::interrupt::interrupt_when;
use crate::common::{LIGHT_JOBS, alive, document, fixture, tidy};
use std::fs;

/// The starter asks Cargo what a change reaches, and the coordinator asks again. Cargo hangs for one
/// of them. It ends with the run, whose report says that it was interrupted.
#[test]
fn a_stop_ends_a_question_to_cargo() {
    let sample = workspace();
    let pid = sample.home.path().join("asked");
    // The coordinator is started as `__run`, and the starter as `run`.
    for asks in ["run", "__run"] {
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
        let (report, exit) = document(&out);
        assert_eq!(exit, 130, "{asks}: {report}");
        let told = report["diagnostics"][0]["cause"].as_str();
        assert_eq!(told, Some("the run was interrupted"), "{asks}: {report}");
        fs::remove_file(&pid).unwrap();
    }
}
