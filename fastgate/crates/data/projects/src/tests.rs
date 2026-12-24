mod choices;
mod graphs;
mod places;
mod removals;

use crate::list::Project;

fn project(id: &str) -> Project {
    Project {
        project: id.to_owned(),
        folder: Some(format!("/work/{id}")),
        checkouts: 1,
        runs: 1,
        last_run_ms: Some(100),
        active: None,
        temporary: false,
        folder_gone: false,
        removal_began_ms: None,
        bytes: None,
        last_use_ms: Some(100),
    }
}
