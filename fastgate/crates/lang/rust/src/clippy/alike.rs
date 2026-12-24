//! C code that both Clippy and the tests need is built once.
//!
//! Cargo runs a build script once for each set of profile values, and the tests' build has other
//! ones than Clippy's `dev` profile. So Clippy's Cargo gives each outside crate that compiles C, and
//! whatever decides the run of its script, the values of the tests' build. No finding depends on
//! them, and the tests' build stays as it is. Without them Clippy only builds more.

use super::{CheckoutDir, Ctx, Launch, Unit, invoke};
use crate::metadata::{Query, profile::Metadata};
use crate::runner::test_profile;
use fastgate_base::fs::atomic;
use fastgate_workspace::check::Tool;
use fastgate_workspace::config::TestProfile;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// Crates that build scripts compile C and C++ with.
const COMPILERS: [&str; 2] = ["cc", "cmake"];

/// The file of the settings for Clippy's Cargo, when the tests' build, which starts in `cwd`, has
/// values of its own and a crate below `workspace` compiles C.
pub(super) fn settings(
    unit: &Unit,
    ctx: &Ctx<'_>,
    (launch, own): (&Launch, &CheckoutDir),
    (cwd, workspace): (&Path, &Path),
    tests: &TestProfile,
) -> Option<String> {
    let lock = std::fs::read_to_string(workspace.join("Cargo.lock")).ok()?;
    let named = |name| lock.contains(&format!("name = \"{name}\"\n"));
    if tests.is_empty() || !COMPILERS.into_iter().any(named) {
        return None;
    }
    let folder = own.folder("rust-settings").ok()?;
    // Named by its content, because two runs of the checkout may write at once.
    let keep = |text: &str, key: &str, end: &str| {
        let key = fastgate_base::hex::encode(&Sha256::digest(key.as_bytes())[..16]);
        let file = folder.join(format!("{key}.{end}"));
        let there = file.exists() || atomic::write_unflushed(&file, text.as_bytes()).is_ok();
        there.then_some(file)
    };
    // The lock file decides which crates these are, and Cargo needs a while to say it.
    let key = fastgate_base::hex::encode(&Sha256::digest(lock.as_bytes())[..16]);
    let known = std::fs::read_to_string(folder.join(format!("{key}.crates")));
    let crates = known.ok().or_else(|| {
        let manifest = workspace.join("Cargo.toml");
        let query = Query {
            offline: true,
            resolve: true,
        };
        let words = query.args(manifest.to_str()?);
        let out = invoke::call_in(unit, ctx, launch, Some(Tool::Clippy), &words, &[]).ok()?;
        let metadata = serde_json::from_str(&out.stdout).ok()?;
        let found = deciding(&metadata).into_iter();
        let text: String = found.map(|it| format!("{} {}\n", it.0, it.1)).collect();
        keep(&text, &lock, "crates")?;
        Some(text)
    })?;
    let crates = crates.lines().filter_map(|line| line.split_once(' '));
    let crates = crates.map(|(name, version)| (name.to_owned(), version.to_owned()));
    let text = test_profile::for_clippy(cwd, workspace, tests, crates).ok()??;
    Some(keep(&text, &text, "toml")?.to_str()?.to_owned())
}

/// The outside crates whose build script compiles C, and every crate that decides the run of such a
/// script: the ones its program is built from, and the native libraries whose scripts it hears. A
/// crate of the workspace is no start, because Clippy never shares its build.
fn deciding(metadata: &Metadata) -> BTreeSet<(&str, &str)> {
    let packages = metadata.packages.iter().map(|it| (it.id.as_str(), it));
    let packages: BTreeMap<_, _> = packages.collect();
    let nodes = metadata.resolve.iter().flat_map(|graph| &graph.nodes);
    let needs: BTreeMap<_, _> = nodes.map(|it| (it.id.as_str(), &it.deps)).collect();
    let of = |id: &str| needs.get(id).into_iter().flat_map(|deps| deps.iter());
    let is = |dep: &crate::metadata::profile::NodeDep, kind: Option<&str>| {
        dep.dep_kinds.iter().any(|it| it.kind.as_deref() == kind)
    };
    let compiles = |id: &str| {
        of(id).any(|dep| {
            let package = packages.get(dep.pkg.as_str());
            is(dep, Some("build")) && package.is_some_and(|it| COMPILERS.contains(&&*it.name))
        })
    };
    let outside = packages.keys().copied();
    let outside = outside.filter(|id| !metadata.workspace_members.contains(*id));
    // Whether the crate itself is a part of a script's program, or only its own script runs.
    let mut next: Vec<(&str, bool)> = outside
        .filter(|id| compiles(id))
        .map(|id| (id, false))
        .collect();
    let mut seen = BTreeSet::new();
    while let Some((id, part)) = next.pop() {
        if !seen.insert((id, part)) {
            continue;
        }
        for dep in of(id) {
            let links = packages
                .get(dep.pkg.as_str())
                .is_some_and(|it| it.links.is_some());
            if is(dep, Some("build")) {
                next.push((&dep.pkg, true));
            } else if is(dep, None) && (part || links) {
                next.push((&dep.pkg, part));
            }
        }
    }
    let found = seen.iter().filter_map(|(id, _)| packages.get(id));
    found
        .map(|it| (it.name.as_str(), it.version.as_str()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `native` compiles C and hears `lib-sys`; `cc` needs `libc`. `serde` is only beside them.
    #[test]
    fn only_what_decides_the_run_of_a_c_script_is_named() {
        let package = |name: &str, links: &str| {
            format!(r#"{{"id":"{name}","name":"{name}","version":"1.0.0","links":{links}}}"#)
        };
        let node = |name: &str, needs: &[(&str, &str)]| {
            let needs = needs.iter().map(|(name, kind)| {
                format!(r#"{{"pkg":"{name}","dep_kinds":[{{"kind":{kind}}}]}}"#)
            });
            let needs = needs.collect::<Vec<_>>().join(",");
            format!(r#"{{"id":"{name}","deps":[{needs}]}}"#)
        };
        let (normal, build) = ("null", r#""build""#);
        let names = ["app", "native", "cc", "libc", "serde", "plain"];
        let mut packages: Vec<_> = names.iter().map(|name| package(name, "null")).collect();
        packages.push(package("lib-sys", r#""lib""#));
        let nodes = [
            node(
                "app",
                &[("cc", build), ("native", normal), ("plain", normal)],
            ),
            node(
                "native",
                &[("cc", build), ("lib-sys", normal), ("serde", normal)],
            ),
            node("cc", &[("libc", normal)]),
            node("plain", &[("libc", normal)]),
        ];
        let text = format!(
            r#"{{"workspace_members":["app"],"packages":[{}],"resolve":{{"nodes":[{}]}}}}"#,
            packages.join(","),
            nodes.join(",")
        );
        let metadata: Metadata = serde_json::from_str(&text).unwrap();
        let found: Vec<_> = deciding(&metadata).into_iter().map(|it| it.0).collect();
        assert_eq!(found, ["cc", "lib-sys", "libc", "native"]);
    }
}
