//! .NET: the one solution in the highest folder that has any, when it holds a test project.

use super::tree::{name, within};
use super::{Scan, Suite, unity};
use crate::config::form::keys::words::Language;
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

const SOLUTIONS: [&str; 2] = [".sln", ".slnx"];
const PROJECTS: [&str; 3] = [".csproj", ".fsproj", ".vbproj"];

fn ends(file: &str, ends: &[&str]) -> bool {
    ends.iter().any(|end| file.ends_with(end))
}

/// Whether `dotnet` builds from this file.
pub(crate) fn is_project(file: &str) -> bool {
    ends(file, &SOLUTIONS) || ends(file, &PROJECTS)
}

pub(super) fn find(scan: &mut Scan<'_>) {
    // Unity writes solutions of its own, which do not build without the Editor.
    let unity = unity::folders(&scan.tree);
    let ours = |file: &&str| !unity.iter().any(|at| within(file, at));
    let files: Vec<&str> = scan.tree.under("").filter(ours).collect();
    let depth = |file: &&str| file.matches('/').count();
    let mut solutions = files.clone();
    solutions.retain(|file| ends(file, &SOLUTIONS));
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
            let held = |file: &&&str| ends(file, &PROJECTS) && listed.contains(name(file));
            if !files.iter().filter(held).any(is_test) {
                return scan.leave(solution, "no project in it names a test framework");
            }
            scan.suite(Language::CSharp, solution, Runner::Dotnet, Suite::default());
        }
        _ => scan.leave(
            solutions[0],
            format!("the solutions {}; choose one", solutions.join(", ")),
        ),
    }
}
