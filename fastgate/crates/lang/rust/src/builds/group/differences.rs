//! Optional advice for a check that gets more dependency features in the shared build.
//! Ask only when somebody asks for advice. Neither the plan nor a pass depends on these answers.

use super::{declared, name_of};
use crate::builds::cargo;
use crate::cargo::rust_build;
use crate::runner::args::{cargo_selection_args, cargo_target_args};
use fastgate_base::shell::quote;
use fastgate_workspace::config::{Loaded, Run, RustBuild, RustGroup};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::path::Path;

const LIMIT: usize = 3;

/// One comparison per package with its own check. Ask for the full tree only once per group.
pub fn advice(loaded: &Loaded) -> Option<String> {
    let mut messages = Vec::new();
    for group in declared(&loaded.config) {
        if group.packages.len() < 2 || !group.shares.iter().any(|s| s.packages.len() == 1) {
            continue;
        }
        compare(loaded, &group, &mut messages)?;
        if messages.len() == LIMIT {
            break;
        }
    }
    (!messages.is_empty()).then(|| messages.join("\n"))
}

fn compare(loaded: &Loaded, group: &RustGroup, messages: &mut Vec<String>) -> Option<()> {
    let run = loaded.config.runs.get(group.members.first()?)?;
    let mut all = rust_build(&run.kind)?.clone();
    all.packages.clone_from(&group.packages);
    all.features.clone_from(&group.features);
    let common = tree(&loaded.root, run, &all)?;
    let mut seen = BTreeSet::new();
    let mut checks = group.shares.iter().filter_map(|share| {
        let [spec] = share.packages.as_slice() else {
            return None;
        };
        let package = name_of(spec).filter(|p| seen.insert(*p))?;
        let one = loaded.config.runs.get(&share.name)?;
        Some((&share.name, package, one, rust_build(&one.kind)?))
    });
    let root = &loaded.root;
    // A first batch may already fill the finding. Keep Cargo calls bounded for large workspaces.
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(8);
    let mut batch = LIMIT - messages.len();
    loop {
        let next: Vec<_> = checks.by_ref().take(batch).collect();
        if next.is_empty() {
            return Some(());
        }
        let results = fastgate_base::parallel::ordered(&next, workers, |(_, _, one, build)| {
            tree(root, one, build).map(|alone| alone.difference(&common, root))
        });
        for ((check, package, _, build), result) in next.into_iter().zip(results) {
            if let Some(change) = result?? {
                let command = test_command(root, build, package);
                messages.push(format!(
                    "{check} may pass only with the other checks. Try it alone with `{command}`.\nIf it fails because the feature is missing, {change}"
                ));
                if messages.len() == LIMIT {
                    return Some(());
                }
            }
        }
        batch = workers;
    }
}

fn test_command(root: &Path, build: &RustBuild, package: &str) -> String {
    let mut words = vec![
        "cargo".to_owned(),
        "test".into(),
        "-p".into(),
        package.into(),
    ];
    let manifest = build
        .manifest_declared
        .strip_prefix(root)
        .unwrap_or(&build.manifest_declared);
    if manifest != Path::new("Cargo.toml") {
        words.extend([
            "--manifest-path".into(),
            manifest.to_string_lossy().into_owned(),
        ]);
    }
    if !build.features.is_empty() {
        words.extend(["--features".into(), build.features.join(",")]);
    }
    if let Some(profile) = &build.profile {
        words.extend(["--profile".into(), profile.clone()]);
    }
    words.extend(cargo_target_args(&build.targets));
    words.iter().map(|s| quote(s)).collect::<Vec<_>>().join(" ")
}

fn tree(root: &Path, run: &Run, build: &RustBuild) -> Option<Tree> {
    let selection = cargo_selection_args(build);
    let mut args = vec![
        "tree",
        "--offline",
        "--color",
        "never",
        "--prefix",
        "none",
        "--edges",
        "normal,dev,no-proc-macro",
        "--format",
        "{p}\t[{f}]",
    ];
    args.extend(selection.iter().map(String::as_str));
    let text = cargo(run.cwd.as_deref().unwrap_or(root), &run.env, &args).ok()?;
    Tree::read(&text)
}

type Features = BTreeSet<String>;

struct Tree {
    root: String,
    packages: BTreeMap<String, Features>,
}

impl Tree {
    /// Keep the version and source in the identity. A repeated dependency marked (*) may
    /// be printed more than once. Conflicting sets do not prove which one reached a test.
    fn read(text: &str) -> Option<Self> {
        let mut packages = BTreeMap::new();
        let mut root = None;
        for line in text.lines().filter(|s| s.contains('\t')) {
            let line = line.strip_suffix(" (*)").unwrap_or(line);
            let (id, features) = line.split_once("\t[")?;
            root.get_or_insert_with(|| id.to_owned());
            let features: Features = features
                .strip_suffix(']')?
                .split(',')
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect();
            match packages.entry(id.to_owned()) {
                Entry::Vacant(entry) => {
                    entry.insert(features);
                }
                Entry::Occupied(entry) if *entry.get() != features => return None,
                Entry::Occupied(_) => {}
            }
        }
        Some(Self {
            root: root?,
            packages,
        })
    }

    fn difference(&self, shared: &Tree, root: &Path) -> Option<String> {
        let (_, dir) = self.root.strip_suffix(')')?.split_once(" (")?;
        let manifest = Path::new(dir).strip_prefix(root).ok()?.join("Cargo.toml");
        let mut changed = self
            .packages
            .iter()
            .filter_map(|(id, own)| {
                let both = shared.packages.get(id)?;
                (own != both && own.is_subset(both)).then_some((id, own, both))
            })
            .peekable();
        changed.peek()?;
        let bytes = std::fs::read_to_string(root.join(&manifest)).ok()?;
        let doc = bytes.parse::<toml::Table>().ok()?;
        changed.find_map(|(id, own, both)| {
            let (name, _) = id.split_once(" v")?;
            // Another version of the dependency may own the declaration in this manifest.
            let prefix = format!("{name} v");
            if self
                .packages
                .range(prefix.clone()..)
                .take_while(|(key, _)| key.starts_with(&prefix))
                .nth(1)
                .is_some()
            {
                return None;
            }
            let extra = both.difference(own).cloned().collect();
            let line = dependency(&doc, name, extra)?;
            Some(format!(
                "in `{}` under `[dev-dependencies]` {line}",
                manifest.display()
            ))
        })
    }
}

/// Preserve the project's dependency source and requirements. Never invent a dependency on
/// a transitive crate or guess a renamed dependency's spelling.
fn dependency(doc: &toml::Table, name: &str, mut extra: Features) -> Option<String> {
    let dev = doc
        .get("dev-dependencies")
        .and_then(|table| table.get(name));
    let spec = dev.or_else(|| doc.get("dependencies")?.get(name))?;
    let mut fields = Vec::new();
    if let Some(version) = spec.as_str() {
        fields.push(format!("version = {version:?}"));
    } else {
        for (key, value) in spec.as_table()? {
            match key.as_str() {
                "features" => {
                    for feature in value.as_array()? {
                        extra.insert(feature.as_str()?.to_owned());
                    }
                }
                "workspace" | "path" | "version" | "default-features" => {
                    fields.push(format!("{key} = {value}"));
                }
                _ => return None,
            }
        }
    }
    let names: Vec<_> = extra.into_iter().collect();
    fields.push(format!("features = {names:?}"));
    let action = if dev.is_some() {
        "replace its entry with"
    } else {
        "add"
    };
    Some(format!("{action} `{name} = {{ {} }}`.", fields.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_features_in_another_order_are_one_row_and_ambiguous_ones_are_silent() {
        let first = "app v1.0.0 (/src/app)\t[]\ndep v1.0.0\t[b,a]";
        let tree = Tree::read(&format!("{first}\ndep v1.0.0\t[a,b] (*)")).unwrap();
        assert_eq!(tree.packages.len(), 2);
        assert!(Tree::read(&format!("{first}\ndep v1.0.0\t[c]")).is_none());
        assert!(Tree::read("").is_none());
    }

    #[test]
    fn an_existing_test_dependency_keeps_its_version_and_features() {
        let doc = r#"[dev-dependencies]
dep = { version = "1", default-features = false, features = ["old"] }
"#
        .parse()
        .unwrap();
        let hint = dependency(&doc, "dep", ["new".to_string()].into()).unwrap();
        assert!(hint.contains("replace"));
        assert!(hint.contains(r#"version = "1""#), "{hint}");
        assert!(hint.contains("default-features = false"));
        assert!(hint.contains(r#"features = ["new", "old"]"#));
        assert!(dependency(&doc, "unknown", Features::new()).is_none());
    }
}
