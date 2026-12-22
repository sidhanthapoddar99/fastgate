//! A folder on `PATH` whose path holds a name fastgate never opens, such as the folder of an
//! agent session, and what it does to the passes.

use super::{ALL, MYPY, Project, TSC, TY};
use crate::common::{commit, write_script};

/// Each tool here is a script that `env` starts with the first `sh` on `PATH`, as an installed npm
/// program starts with `node`. The private folder comes first and
/// holds no `sh`, so the search goes past it, as it does at each start.
#[test]
fn a_private_folder_on_the_search_path_that_lacks_the_program_costs_no_pass() {
    let mut project = Project::new();
    let file = project.root().join("fastgate.toml");
    let config = crate::common::project_text(&file).unwrap();
    project.write("fastgate.toml", &config.replace("launcher = ['sh']\n", ""));
    for (tool, text) in [("web/tsc", TSC), ("app/mypy", MYPY), ("app/ty", TY)] {
        let text = format!("#!/usr/bin/env sh\n{text}");
        write_script(&project.root().join(tool), &text);
    }
    commit(project.root(), "tools that start by themselves");
    project.write("web/a.ts", "export const a = 3\n");
    project.write("app/a.py", "a = 3\n");
    project.write("app/b.py", "b = 3\n");

    let outside = tempfile::tempdir().unwrap();
    let private = outside.path().join(".cswap/session/bin");
    std::fs::create_dir_all(&private).unwrap();
    write_script(&private.join("rm"), "#!/bin/sh\nexit 1\n");
    let host = std::env::var_os("PATH").unwrap();
    let dirs = std::iter::once(private.clone()).chain(std::env::split_paths(&host));
    let path = std::env::join_paths(dirs).unwrap();
    project.env.push(("PATH", path.into()));
    for unit in ALL {
        project.settled(unit, "the folder holds another program");
    }
}
