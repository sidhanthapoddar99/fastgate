//! A target's tools are asked where the target itself finds them: the container engine that its
//! command names, and a program that lies on its own search path alone.

use super::super::whole::{CHECK, CUSTOM, Project};
use crate::common::{document, write_script};
use std::fs;
use std::os::unix::fs::PermissionsExt;

const SYSTEM: &str = "/usr/bin:/bin";

/// A folder outside the checkout that everybody may search.
fn folder() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("a folder");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).expect("searchable");
    dir
}

/// The first run of `t` on the search path `path` passes, and the same run again reuses its pass.
#[track_caller]
fn kept(project: &Project, path: &str) {
    for starts in [true, false] {
        let before = project.ran();
        let mut command = project.sample.kept_command();
        command
            .args(["run", "--json", CHECK])
            .envs([("PATH", path), ("DOCKER_HOST", "")]);
        let (report, exit) = document(&command.output().expect("the binary runs"));
        assert_eq!(exit, 0, "{report}");
        assert_eq!(project.ran() > before, starts, "{report}");
    }
}

/// A tool that only the target's own search path holds is asked there.
#[test]
fn a_tool_on_the_targets_own_search_path_alone_keeps_its_pass() {
    let (bin, venv) = (folder(), folder());
    fs::write(venv.path().join("pyvenv.cfg"), "home = /usr/bin\n").expect("written");
    let poetry = format!(
        "#!/bin/sh\nif [ \"$1 $2 $3\" = 'env info --path' ]; then echo '{}'; exit 0; fi\n\
         shift\nexec \"$@\"\n",
        venv.path().display()
    );
    write_script(&bin.path().join("poetry"), &poetry);
    let command = CUSTOM.replace("['sh', 'note']", "['poetry', 'run', 'sh', 'note']");
    let own = format!("    env: {{ PATH: '{}:{SYSTEM}' }}\n", bin.path().display());
    kept(&Project::custom(&format!("{command}{own}")), SYSTEM);
}

/// A target whose own command names Podman or nerdctl asks that engine alone for its images, so
/// it keeps its pass where Docker holds none.
#[test]
fn a_target_that_names_its_engine_keeps_its_pass_without_docker() {
    for engine in ["podman", "nerdctl"] {
        let bin = folder();
        for name in ["docker", "podman", "nerdctl"] {
            let known = if name == engine {
                "echo good"
            } else {
                "exit 1"
            };
            let script = format!(
                "#!/bin/sh\nif [ \"$1 $2\" = 'image inspect' ]; then {known}; fi\nexit 0\n"
            );
            write_script(&bin.path().join(name), &script);
        }
        let shell = format!("['sh', '-c', '{engine} run db:1 && sh note']");
        let command = CUSTOM.replace("[sh, note]", &shell);
        let project = Project::custom(&format!("{command}    container-images: ['db:1']\n"));
        kept(&project, &format!("{}:{SYSTEM}", bin.path().display()));
    }
}
