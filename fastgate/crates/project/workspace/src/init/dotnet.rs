//! .NET: the one solution in the highest folder that has any, when it holds a test project.

use super::tree::{folder, name, within};
use super::{Scan, text, unity};
use crate::config::keys::target::Runner;

/// What a project file of tests names: its own mark, the test host, or a test framework.
const SIGNS: [&str; 6] = [
    "<istestproject>true",
    "microsoft.net.test.sdk",
    "xunit",
    "nunit",
    "mstest",
    "tunit",
];

pub(super) fn find(scan: &mut Scan<'_>) {
    // Unity writes solutions of its own, which do not build without the Editor.
    let unity = unity::folders(&scan.tree);
    let ours = |file: &&str| !unity.iter().any(|at| within(file, at));
    let files: Vec<&str> = scan.tree.under("").filter(ours).collect();
    let ends = |file: &str, ends: &[&str]| ends.iter().any(|end| file.ends_with(end));
    let depth = |file: &&str| file.matches('/').count();
    let mut solutions = files.clone();
    solutions.retain(|file| ends(file, &[".sln", ".slnx"]));
    let top = solutions.iter().map(depth).min();
    solutions.retain(|file| Some(depth(file)) == top);
    let is_test = |file: &&str| {
        let text = scan.tree.read(file).unwrap_or_default().to_lowercase();
        SIGNS.iter().any(|sign| text.contains(sign))
    };
    match solutions[..] {
        [] => {}
        [solution] => {
            let listed = scan.tree.read(solution).unwrap_or_default();
            // A solution without its test projects runs none of them and still exits 0.
            let held = |file: &&&str| {
                ends(file, &[".csproj", ".fsproj", ".vbproj"]) && listed.contains(name(file))
            };
            if !files.iter().filter(held).any(is_test) {
                return scan.leave(solution, "no project in it names a test framework");
            }
            let line = ["dotnet", "test", name(solution)];
            let mut config = scan.suite(Runner::Dotnet, folder(solution), &line);
            if config.runner == Runner::Dotnet {
                config.project_file = Some(text(solution));
            }
            scan.add("dotnet", solution, config);
        }
        _ => scan.leave(
            solutions[0],
            format!("the solutions {}; choose one", solutions.join(", ")),
        ),
    }
}
