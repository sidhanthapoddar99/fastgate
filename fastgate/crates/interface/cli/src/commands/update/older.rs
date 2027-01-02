//! Says in a run that a newer fastgate than its own is installed here. An agent's shell can be older
//! than the last update, and a project can bring a version of its own. Repaired faults come back
//! then, and nobody sees why.

use crate::version::{EMBEDDED, shown};
use fastgate_base::own_program::own;
use fastgate_update::Installed;
use serde_json::{Value, json};
use std::path::Path;

/// The newer fastgate that is installed, as the run's report names it. A release is recorded in
/// `home` by its first run. Nobody installed a development build, so it only looks.
pub(super) fn look(home: &Path) -> Option<Value> {
    let own = EMBEDDED.then(|| own().ok()).flatten();
    let newer = Installed::newer_than(home, shown(), own.as_ref())?;
    Some(described(&newer, shown()))
}

fn described(newer: &Installed, this_run: &str) -> Value {
    let Installed {
        version, program, ..
    } = newer;
    let place = program.display();
    json!({
        "this_run": this_run,
        "version": version,
        "program": program,
        "line": format!("this run uses fastgate {this_run}, but {version} is installed: {place}"),
    })
}
