//! The packages of a Cargo workspace, read from the manifests, as `cargo metadata` would name them.

use super::{Facts, Globs, Package};
use crate::init::tree::{join, resolve, upward, within};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use toml::{Table, Value};

const MANIFEST: &str = "Cargo.toml";

impl Facts<'_> {
    /// The folder of the workspace that holds the package in `folder`, or the folder itself.
    pub(crate) fn cargo_workspace(&self, folder: &str) -> String {
        let holds = |above: &&str| {
            let manifest = self.toml(&join(above, MANIFEST));
            let section = manifest.as_ref().and_then(|table| table.get("workspace"));
            section.is_some_and(|section| {
                let left_out = strings(section, "exclude");
                *above == folder || !left_out.iter().any(|out| within(folder, &join(above, out)))
            })
        };
        upward(folder).find(holds).unwrap_or(folder).to_owned()
    }

    /// The names of the workspace's packages that `paths` hold: those whose manifest they take,
    /// or at least one Rust source of their own.
    pub(crate) fn cargo_packages(&self, workspace: &str, paths: &Globs) -> Vec<String> {
        let (_, held) = self.held_packages(workspace, paths);
        held.into_iter().map(|package| package.name).collect()
    }

    /// A package and its manifest, for comparing groups in overlapping boundaries.
    pub(crate) fn cargo_manifests(&self, workspace: &str, paths: &Globs) -> Vec<(String, String)> {
        let (_, held) = self.held_packages(workspace, paths);
        held.into_iter()
            .map(|package| (package.name, join(&package.folder, MANIFEST)))
            .collect()
    }

    /// The common case of a bare name needs no version lookup.
    pub(crate) fn cargo_selects(&self, root: &str, file: &str, name: &str, spec: &str) -> bool {
        name == spec
            || self.cargo_version(root, file).is_some_and(|version| {
                crate::config::RustBuild::selects_package(spec, name, &version)
            })
    }

    /// Only versioned selectors need this lookup. Both manifests are already
    /// parsed when the workspace's members were found.
    fn cargo_version(&self, workspace: &str, file: &str) -> Option<String> {
        let member = self.toml(file)?;
        let package = member.get("package")?;
        let Some(version) = package.get("version") else {
            return Some("0.0.0".into());
        };
        if version.get("workspace").and_then(Value::as_bool) == Some(true) {
            let root = self.toml(&join(workspace, MANIFEST))?;
            return Some(
                root.get("workspace")?
                    .get("package")?
                    .get("version")?
                    .as_str()?
                    .to_owned(),
            );
        }
        version.as_str().map(str::to_owned)
    }

    /// As [`Self::cargo_packages`], leaving out any package whose whole code `except` excludes.
    pub(crate) fn cargo_packages_except(
        &self,
        workspace: &str,
        paths: &Globs,
        except: &Globs,
    ) -> Vec<String> {
        let (all, held) = self.held_packages(workspace, paths);
        held.into_iter()
            .filter(|package| !self.package_excluded(package, &all, paths, except))
            .map(|package| package.name)
            .collect()
    }

    fn held_packages(&self, workspace: &str, paths: &Globs) -> (Arc<Vec<Package>>, Vec<Package>) {
        let all = self.members(workspace);
        let bases = paths.rust_bases();
        let held = all
            .iter()
            .filter(|package| {
                paths.holds(&join(&package.folder, MANIFEST))
                    || bases.iter().any(|base| {
                        let Some(at) = base.inside(&package.folder) else {
                            return false;
                        };
                        self.any_file_of(at, &|path| {
                            paths.holds(path) && package.owns_rust(path, &all)
                        })
                    })
            })
            .map(|package| Package {
                name: package.name.clone(),
                folder: package.folder.clone(),
            })
            .collect();
        (all, held)
    }

    fn package_excluded(
        &self,
        package: &Package,
        all: &[Package],
        paths: &Globs,
        except: &Globs,
    ) -> bool {
        if !except.holds(&join(&package.folder, MANIFEST)) {
            return false;
        }
        !self.any_file(&package.folder, &|path| {
            paths.holds(path) && !except.holds(path) && package.owns_rust(path, all)
        })
    }

    /// Every member: the ones that the workspace names, and each package inside it that one of
    /// them depends on by its path, which Cargo takes in by itself. Packages listed in
    /// `workspace.exclude` or nested workspaces are left out, as Cargo does.
    fn members(&self, workspace: &str) -> Arc<Vec<Package>> {
        if let Some(known) = self.packages.borrow().get(workspace) {
            return Arc::clone(known);
        }
        let excluded = self.excluded_folders(workspace);
        let is_excluded = |at: &str| excluded.iter().any(|out| within(at, out));
        let (mut found, mut open) = (BTreeMap::new(), self.named_members(workspace, &excluded));
        let mut seen = BTreeSet::new();
        while !open.is_empty() {
            open.retain(|folder| seen.insert(folder.clone()));
            let manifests: Vec<_> = open.iter().map(|at| join(at, MANIFEST)).collect();
            self.read_tables(&manifests);
            for (folder, manifest) in std::mem::take(&mut open).into_iter().zip(&manifests) {
                let Some(manifest) = self.toml(manifest) else {
                    continue;
                };
                if folder != workspace && manifest.get("workspace").is_some() {
                    continue;
                }
                let mut paths = Vec::new();
                local_paths(&manifest, &mut paths);
                let near = paths.iter().filter_map(|path| resolve(&folder, path));
                open.extend(near.filter(|at| within(at, workspace) && !is_excluded(at)));
                let package = manifest.get("package");
                let name = package.and_then(|package| package.get("name")?.as_str());
                if let Some(name) = name {
                    found.insert(folder, name.to_owned());
                }
            }
        }
        let packages = found.into_iter();
        let packages = packages.map(|(folder, name)| Package { name, folder });
        let packages = Arc::new(packages.collect());
        self.packages
            .borrow_mut()
            .insert(workspace.to_owned(), Arc::clone(&packages));
        packages
    }

    fn excluded_folders(&self, workspace: &str) -> Vec<String> {
        let Some(manifest) = self.toml(&join(workspace, MANIFEST)) else {
            return Vec::new();
        };
        let Some(section) = manifest.get("workspace") else {
            return Vec::new();
        };
        strings(section, "exclude")
            .into_iter()
            .flat_map(|entry| match entry.contains(['*', '?', '[']) {
                true => self.expand(workspace, &entry),
                false => vec![join(workspace, &entry)],
            })
            .collect()
    }

    /// The workspace's own folder and each one that its manifest names.
    fn named_members(&self, workspace: &str, excluded: &[String]) -> Vec<String> {
        let mut folders = vec![workspace.to_owned()];
        if let Some(manifest) = self.toml(&join(workspace, MANIFEST))
            && let Some(section) = manifest.get("workspace")
        {
            let named = strings(section, "members");
            let named = named.iter().flat_map(|glob| self.expand(workspace, glob));
            let out = |at: &String| excluded.iter().any(|out| within(at, out));
            folders.extend(named.filter(|at| !out(at)));
        }
        folders
    }

    /// The folders that one entry of `members` names.
    fn expand(&self, workspace: &str, glob: &str) -> Vec<String> {
        let mut folders = vec![workspace.to_owned()];
        for part in glob.split('/').filter(|part| !matches!(*part, "" | ".")) {
            if !part.contains(['*', '?', '[']) {
                folders = folders.iter().map(|folder| join(folder, part)).collect();
                continue;
            }
            let Ok(matcher) = globset::Glob::new(part) else {
                return Vec::new();
            };
            let matcher = matcher.compile_matcher();
            let inside = |folder: &String| {
                let names = self.folders(folder).into_iter();
                let names = names.filter(|name| matcher.is_match(name));
                names.map(|name| join(folder, &name)).collect::<Vec<_>>()
            };
            folders = folders.iter().flat_map(inside).collect();
        }
        folders
    }
}

impl Package {
    /// A nested member owns its own sources even when a parent glob matches them.
    fn owns_rust(&self, path: &str, all: &[Package]) -> bool {
        path.ends_with(".rs")
            && !all
                .iter()
                .any(|other| other.folder.len() > self.folder.len() && within(path, &other.folder))
    }
}

fn strings(section: &Value, key: &str) -> Vec<String> {
    let list = section.get(key).and_then(Value::as_array);
    let texts = list.into_iter().flatten().filter_map(Value::as_str);
    texts.map(str::to_owned).collect()
}

/// The `path` of every dependency in a manifest, whichever table names it.
fn local_paths(manifest: &Table, out: &mut Vec<String>) {
    for (key, value) in manifest {
        let Value::Table(table) = value else {
            continue;
        };
        if key.ends_with("dependencies") {
            let paths = table
                .values()
                .filter_map(|entry| entry.get("path")?.as_str());
            out.extend(paths.map(str::to_owned));
        } else if matches!(key.as_str(), "workspace" | "target")
            || table.values().any(Value::is_table)
        {
            local_paths(table, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn workspace_exclude_and_nested_workspaces_are_left_out_of_cargo_packages() {
        let dir = tempfile::tempdir().expect("tempdir");
        let write = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            fs::write(path, text).expect("write");
        };
        write(
            "Cargo.toml",
            "[workspace]\nmembers = ['crates/*']\nexclude = ['crates/excluded', 'crates/glob-*']\n",
        );
        write(
            "crates/kept/Cargo.toml",
            "[package]\nname = 'kept'\nversion = '0.1.0'\n",
        );
        write(
            "crates/excluded/Cargo.toml",
            "[package]\nname = 'excluded'\nversion = '0.1.0'\n",
        );
        write(
            "crates/glob-out/Cargo.toml",
            "[package]\nname = 'glob-out'\nversion = '0.1.0'\n",
        );
        write(
            "crates/nested/Cargo.toml",
            "[workspace]\n[package]\nname = 'nested'\nversion = '0.1.0'\n",
        );
        let facts = Facts::new(dir.path());
        assert_eq!(facts.cargo_packages("", &Globs::all()), vec!["kept"]);
    }

    #[test]
    fn only_a_manifest_or_a_matching_rust_file_adds_a_package() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path();
        fs::write(root.join(MANIFEST), "[workspace]\nmembers = ['crates/*']").unwrap();
        for name in ["a", "b", "c"] {
            let folder = root.join("crates").join(name);
            fs::create_dir_all(folder.join("src")).unwrap();
            let manifest = format!("[package]\nname = '{name}'");
            fs::write(folder.join(MANIFEST), manifest).unwrap();
            fs::write(folder.join("src/lib.rs"), "").unwrap();
        }
        fs::write(root.join("crates/b/limits.json"), "{}").unwrap();
        let facts = Facts::new(root);
        let packages = |extra| {
            let globs = Globs::new(["crates/a/**", "crates/b/limits.json", extra].into_iter());
            assert!(globs.holds("crates/b/limits.json"));
            facts.cargo_packages("", &globs)
        };
        assert_eq!(packages("crates/b/limits.json/**"), ["a"]);
        assert_eq!(packages("crates/b/lim*"), ["a"]);
        assert_eq!(packages("crates/*/src/*.rs"), ["a", "b", "c"]);
        assert_eq!(packages("crates/c/Cargo.toml"), ["a", "c"]);
    }

    #[test]
    fn a_data_file_inside_another_crate_does_not_pull_that_crate_in() {
        let dir = tempfile::tempdir().expect("tempdir");
        let write = |rel: &str, text: &str| {
            let path = dir.path().join(rel);
            fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            fs::write(path, text).expect("write");
        };
        write("Cargo.toml", "[workspace]\nmembers = ['crates/*']\n");
        for name in ["a", "b", "c", "d", "e"] {
            write(
                &format!("crates/{name}/Cargo.toml"),
                &format!("[package]\nname = '{name}'\nversion = '0.1.0'\n"),
            );
        }
        for name in ["c", "d", "e"] {
            write(&format!("crates/{name}/src/lib.rs"), "");
        }
        let facts = Facts::new(dir.path());
        let globs = Globs::new(
            [
                "crates/a/**",
                "crates/b/data/schema.json",
                "crates/b/assets/*.json",
                "crates/b/docs/**/*.md",
                "crates/c/src/lib.rs",
                "crates/d/src/*.{rs,toml}",
                "crates/e/src/**",
            ]
            .into_iter(),
        );
        assert_eq!(facts.cargo_packages("", &globs), vec!["a", "c", "d", "e"]);
    }
}
