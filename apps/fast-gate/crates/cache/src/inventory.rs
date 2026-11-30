use crate::Unkeyable;
use fast_gate_git::Repo;
use fast_gate_select::{Changes, Compiled, Plan};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The test selector's inputs for this unit, including units it covers in the execution plan.
/// The audit's observed paths can add candidates, such as absence checks, that git cannot list.
/// Membership in this set is still decided by the same rules as changed-path selection.
pub fn declared_paths(
    root: &Path,
    compiled: &Compiled,
    units: &BTreeSet<&str>,
    observed: impl Iterator<Item = PathBuf>,
) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    let git = Repo::open(root)
        .and_then(|r| r.file_candidates())
        .map_err(|_| Unkeyable("git could not list the unit's project inputs".into()))?;
    let mut paths: BTreeSet<String> = git.into_iter().collect();
    for path in observed {
        let Ok(path) = path.into_os_string().into_string() else {
            return Err(Unkeyable("an observed path is not UTF-8".into()));
        };
        paths.insert(path);
    }
    let plan = fast_gate_select::select(
        compiled,
        &Changes {
            paths: paths.into_iter().collect(),
            outside: Vec::new(),
        },
    )
    .map_err(|_| Unkeyable("the selection model could not map the unit's inputs".into()))?;
    Ok(paths_for(&plan, units))
}

fn paths_for(plan: &Plan, units: &BTreeSet<&str>) -> BTreeSet<PathBuf> {
    let directly_reached = units
        .iter()
        .filter_map(|unit| plan.reached.get(*unit))
        .flatten();
    let named = plan
        .run
        .iter()
        .chain(plan.covered.iter().map(|c| &c.target));
    let planned = named
        .filter(|t| units.contains(t.name.as_str()))
        .flat_map(|t| t.reasons.iter().filter_map(|r| r.path.as_ref()));
    directly_reached.chain(planned).map(PathBuf::from).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fast_gate_config::{Find, LoadOptions, load};
    use std::fs;
    use std::process::Command;

    #[test]
    fn owners_readers_fallbacks_and_covered_units_share_the_selection_rules() {
        let dir = tempfile::tempdir().expect("fixture");
        let root = dir.path();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .current_dir(root)
                .status()
                .expect("git")
                .success()
        );
        fs::write(root.join("fast-gate.toml"), CONFIG).expect("config");
        for path in [
            "api.rs",
            "base.rs",
            "fixtures.md",
            "docs.md",
            "other.rs",
            "unowned",
        ] {
            fs::write(root.join(path), path).expect("input");
        }
        let loaded = load(&LoadOptions::files_only(Find::Upward(root.into()))).expect("loaded");
        let units = BTreeSet::from(["api", "base"]);
        let observed = [PathBuf::from("future.fixture")].into_iter();
        let paths = declared_paths(root, &loaded.compiled, &units, observed).expect("declared");
        assert_eq!(
            paths,
            [
                "api.rs",
                "base.rs",
                "fast-gate.toml",
                "fixtures.md",
                "future.fixture",
                "unowned"
            ]
            .into_iter()
            .map(PathBuf::from)
            .collect()
        );
    }

    const CONFIG: &str = r#"
[[rule]]
paths = ["*.md"]
ignore = true

[target.base]
runner = "command"
command = ["true"]
owns = ["base.rs"]
covered-by = ["api"]

[target.api]
runner = "command"
command = ["true"]
owns = ["api.rs"]
reads = ["fixtures.md", "*.fixture"]

[target.other]
runner = "command"
command = ["true"]
owns = ["other.rs"]
"#;
}
