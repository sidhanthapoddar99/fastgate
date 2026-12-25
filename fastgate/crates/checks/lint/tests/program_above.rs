//! A workspace installs its tools once, in a folder above the packages that use them.

use crate::common::{Project, fake};
use fastgate_diag::findings::Status;
use fastgate_workspace::check::Tool;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;

/// The tool's program in `folder`, and its name on `shelf`, as an installer leaves them.
fn install(tool: Tool, folder: &Path, shelf: &Path) {
    let program = folder.join(tool.executable());
    fs::create_dir_all(folder).expect("a folder");
    fs::create_dir_all(shelf).expect("a folder");
    fs::write(folder.join("package.json"), "{}").expect("the package");
    fs::write(&program, fake(tool)).expect("the tool");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).expect("the tool");
    symlink(&program, shelf.join(tool.executable())).expect("a link");
}

#[test]
fn a_tool_of_a_folder_above_starts_and_one_outside_the_project_does_not() {
    for (tool, file, folder, shelf) in [
        (
            Tool::Oxlint,
            "app/a.ts",
            "node_modules/oxlint",
            "node_modules/.bin",
        ),
        (Tool::Ruff, "app/a.py", ".venv/ruff", ".venv/bin"),
    ] {
        let p = Project::new(tool, &[(file, "")]);
        fs::remove_file(p.root().join("app").join(tool.executable())).expect("no tool here");
        let mut unit = p.unit(tool, &[file.trim_start_matches("app/")], &[]);
        unit.launcher.clear();
        install(tool, &p.root().join(folder), &p.root().join(shelf));
        unit.executable = Some(format!("../{shelf}/{}", tool.executable()));
        let result = p.run(&unit);
        assert_eq!(result.status(), Status::Passed, "{tool:?}: {result:?}");

        let outside = tempfile::tempdir_in(p.root().parent().expect("a folder")).expect("temp");
        install(tool, &outside.path().join("own"), outside.path());
        let name = outside
            .path()
            .file_name()
            .expect("a name")
            .to_string_lossy();
        unit.executable = Some(format!("../../{name}/{}", tool.executable()));
        let result = p.run(&unit);
        assert_eq!(result.status(), Status::NotRun, "{tool:?}: {result:?}");
    }
}
