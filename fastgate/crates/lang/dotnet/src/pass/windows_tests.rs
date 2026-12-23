//! The inputs as Windows reads them, through the lookup every crate shares.

use super::inputs;
use crate::AFTER_SDK;
use fastgate_run::language::Fact;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// The keyed environment holds each name folded to upper case, and the mixed-case names still
/// count: the files the SDK reads after each project, and the machine's NuGet settings.
#[test]
fn a_mixed_case_name_counts_in_the_folded_environment() {
    let folder = tempfile::tempdir().expect("a folder");
    let at = |path: &str| folder.path().join(path);
    for (file, text) in [
        ("sdk/dotnet.exe", ""),
        ("work/repo/A/A.csproj", "<Project/>"),
        ("after/end.targets", "<Project/>"),
    ] {
        fs::create_dir_all(at(file).parent().unwrap()).unwrap();
        fs::write(at(file), text).unwrap();
    }
    for made in ["sdk/sdk/8.0.1", "x86/NuGet/Config"] {
        fs::create_dir_all(at(made)).unwrap();
    }
    let env = [
        ("PATH", at("sdk")),
        (AFTER_SDK, at("after/end.targets")),
        ("ProgramFiles(x86)", at("x86")),
    ];
    let fold = |name: &str| fastgate_base::env::fold_name(name.to_owned());
    let env: BTreeMap<String, String> = env
        .into_iter()
        .map(|(name, at)| (fold(name), at.display().to_string()))
        .collect();
    let root = at("work/repo");
    let held = inputs(&root, &root, &env).unwrap();
    assert!(held.files.contains(&at("after/end.targets")), "{held:?}");
    let config = at("x86").join("NuGet/Config");
    let named = |fact: &Fact| Path::new(fact.name()) == config;
    assert!(held.facts.iter().any(named), "{held:?}");
}
