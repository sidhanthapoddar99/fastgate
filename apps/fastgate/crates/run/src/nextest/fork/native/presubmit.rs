//! Select a changed workspace member's cases and the required CLI smoke cases from the same list.

use crate::CaseId;
use crate::nextest::args::regex_escape;
use fastgate_config::RustPresubmit;
use nextest_runner::{PackageGraph, list::TestList};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(super) fn expression(graph: &PackageGraph, policy: &RustPresubmit) -> Result<String, String> {
    let workspace = graph.workspace();
    let members = workspace
        .iter()
        .filter_map(|package| {
            let path = package.manifest_path().parent()?.as_std_path();
            Some((path, package.name()))
        })
        .collect::<Vec<_>>();
    let packages = selected_members(workspace.root().as_std_path(), &policy.changed, &members);
    let mut terms = packages
        .into_iter()
        .map(|name| predicate("package", name))
        .collect::<Vec<_>>();
    terms.extend(smoke_terms(&policy.smoke)?);
    Ok(terms.join(" | "))
}

fn selected_members<'a>(
    workspace: &Path,
    changed: &[std::path::PathBuf],
    members: &[(&Path, &'a str)],
) -> BTreeSet<&'a str> {
    if changed.iter().any(|path| shared_input(workspace, path)) {
        return members.iter().map(|(_, package)| *package).collect();
    }
    changed
        .iter()
        .filter_map(|path| owning_member(path, members))
        .collect()
}

fn shared_input(workspace: &Path, path: &Path) -> bool {
    if let Ok(relative) = path.strip_prefix(workspace) {
        return ["Cargo.toml", "Cargo.lock", "rust-toolchain.toml"]
            .iter()
            .any(|name| relative == Path::new(name))
            || relative.starts_with(".cargo");
    }
    workspace
        .ancestors()
        .nth(2)
        .and_then(|root| path.strip_prefix(root).ok())
        .is_some_and(|relative| {
            relative.starts_with(".cargo")
                || relative.starts_with("vendor")
                || relative == Path::new("rust-toolchain.toml")
        })
}

fn owning_member<'a>(path: &Path, members: &[(&Path, &'a str)]) -> Option<&'a str> {
    members
        .iter()
        .filter(|(root, _)| path.starts_with(root))
        .max_by_key(|(root, _)| root.components().count())
        .map(|(_, name)| *name)
}

fn smoke_terms(cases: &[String]) -> Result<Vec<String>, String> {
    let mut binaries = BTreeMap::<&str, Vec<String>>::new();
    for id in cases {
        let (binary, case) = id
            .split_once(' ')
            .ok_or_else(|| format!("invalid smoke case ID `{id}`"))?;
        binaries.entry(binary).or_default().push(regex_escape(case));
    }
    Ok(binaries
        .into_iter()
        .map(|(binary, names)| {
            let group = predicate("binary_id", binary);
            let names = names.join("|");
            format!("({group} & test(/\\A(?:{names})\\z/))")
        })
        .collect())
}

fn predicate(kind: &str, name: &str) -> String {
    format!("{kind}(/\\A{}\\z/)", regex_escape(name))
}

pub(super) fn verify(cases: &TestList<'_>, policy: Option<&RustPresubmit>) -> Result<(), String> {
    let Some(policy) = policy else { return Ok(()) };
    let live = cases
        .iter_tests()
        .filter(|instance| {
            instance.test_info.filter_match.is_match() && !instance.test_info.ignored
        })
        .map(|instance| super::super::results::case_id(instance.id()));
    require_smoke(live, &policy.smoke)
}

fn require_smoke(
    live: impl IntoIterator<Item = CaseId>,
    required: &[String],
) -> Result<(), String> {
    let mut expected = required
        .iter()
        .map(|id| (id.as_str(), false))
        .collect::<BTreeMap<_, _>>();
    for id in live {
        if let Some(seen) = expected.get_mut(id.0.as_str())
            && std::mem::replace(seen, true)
        {
            return Err(format!(
                "the CLI smoke case `{id}` appears twice in the live inventory"
            ));
        }
    }
    if let Some((id, _)) = expected.into_iter().find(|(_, seen)| !seen) {
        return Err(format!(
            "the CLI smoke case `{id}` is missing or ignored in the live inventory"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_nested_workspace_member_owns_the_file() {
        let members = [(Path::new("/r/a"), "a"), (Path::new("/r/a/b"), "b")];
        assert_eq!(
            owning_member(Path::new("/r/a/b/src/lib.rs"), &members),
            Some("b")
        );
        assert_eq!(
            owning_member(Path::new("/r/a/src/lib.rs"), &members),
            Some("a")
        );
        assert_eq!(
            owning_member(Path::new("/r/actual/src/lib.rs"), &members),
            None
        );
    }

    #[test]
    fn smoke_must_be_present_in_the_exact_binary_once() {
        let expected = ["cli::integration happy".to_owned()];
        let target = CaseId(expected[0].clone());
        let wrong_binary = CaseId("cli::bin/cli happy".to_owned());
        assert!(require_smoke([wrong_binary.clone()], &expected).is_err());
        assert!(require_smoke([target.clone(), target.clone()], &expected).is_err());
        require_smoke([wrong_binary, target], &expected).unwrap();
    }

    #[test]
    fn a_workspace_lock_change_reaches_every_member() {
        let root = Path::new("/repo/apps/fastgate");
        let members = [
            (Path::new("/repo/apps/fastgate/crates/a"), "a"),
            (Path::new("/repo/apps/fastgate/crates/b"), "b"),
        ];
        let direct = [root.join("crates/a/src/lib.rs")];
        assert_eq!(
            selected_members(root, &direct, &members),
            BTreeSet::from(["a"])
        );
        let shared = [root.join("Cargo.lock")];
        assert_eq!(
            selected_members(root, &shared, &members),
            BTreeSet::from(["a", "b"])
        );
        let toolchain = [Path::new("/repo/rust-toolchain.toml").to_path_buf()];
        assert_eq!(
            selected_members(root, &toolchain, &members),
            BTreeSet::from(["a", "b"])
        );
    }
}
