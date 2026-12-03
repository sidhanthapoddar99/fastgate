use super::{Job, Scope, Tool, short_capture_jobs};
use fastgate_lint::Unit;
use std::collections::BTreeSet;
use std::time::Duration;

#[test]
fn a_short_rust_batch_can_share_the_lease_with_changed_file_formatting() {
    let clippy = unit(Tool::Clippy);
    let format = unit(Tool::Rustfmt);
    let files = BTreeSet::from(["src/lib.rs".into()]);
    let job = |unit, scope| Job {
        unit,
        scope,
        limit: Duration::from_secs(5),
    };
    assert!(short_capture_jobs(&[
        job(&clippy, Scope::Full),
        job(&format, Scope::Changed(&files)),
    ]));
    assert!(!short_capture_jobs(&[
        job(&clippy, Scope::Full),
        job(&format, Scope::Full),
    ]));
}

fn unit(tool: Tool) -> Unit {
    Unit {
        name: tool.name().into(),
        tool,
        root: String::new(),
        paths: vec![],
        launcher: vec![],
        executable: None,
        version: String::new(),
        project_file: None,
        args: vec![],
    }
}
