//! Finds a project's lockfiles by name, and the manifests that no lockfile covers.

use super::{Format, kind};
use crate::language::Language;
use std::path::Path;

/// The longest manifest read to see whether it names a package.
const LONGEST_MANIFEST: usize = 4 << 20;

/// A lockfile of the project, by its path from the project's folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub(crate) path: String,
    pub(crate) language: Language,
    pub(crate) format: Format,
}

/// A file that names the packages a project needs, without their exact versions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Manifest {
    pub(crate) path: String,
    pub(crate) language: Language,
}

/// The files of a project that say what it installs.
#[derive(Debug, Default)]
pub(crate) struct Files {
    pub(crate) lockfiles: Vec<Found>,
    pub(crate) manifests: Vec<Manifest>,
    /// How many lockfiles are in folders of other people's code. They say what those projects
    /// install for themselves, not what this one does.
    pub(crate) of_others: usize,
}

/// The lockfiles and the manifests among `files`.
pub(crate) fn find(files: &[String]) -> Files {
    let mut all = Files::default();
    for path in files {
        let name = path.rsplit('/').next().unwrap_or(path);
        let lockfile = kind(path);
        let manifest = manifest(name);
        if lockfile.is_none() && manifest.is_none() {
            continue;
        }
        if folder(path)
            .split('/')
            .any(|part| matches!(part, "node_modules" | "vendor"))
        {
            let of_packages = lockfile.is_some_and(|(language, _)| !language.is_ci());
            all.of_others += usize::from(of_packages);
            continue;
        }
        if let Some((language, format)) = lockfile {
            let path = path.clone();
            all.lockfiles.push(Found {
                path,
                language,
                format,
            });
        }
        if let Some(language) = manifest {
            let path = path.clone();
            all.manifests.push(Manifest { path, language });
        }
    }
    all
}

fn manifest(name: &str) -> Option<Language> {
    match name {
        "Cargo.toml" => Some(Language::Rust),
        "package.json" => Some(Language::Npm),
        "pyproject.toml" | "Pipfile" => Some(Language::Python),
        // `go.mod` is its own lockfile.
        _ => {
            let project = [".csproj", ".fsproj", ".vbproj"];
            let name = name.to_ascii_lowercase();
            let project = project.iter().any(|end| name.ends_with(end));
            project.then_some(Language::Dotnet)
        }
    }
}

/// The folder of a path, empty for the project's own.
pub(super) fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

impl Manifest {
    /// Whether the lockfile at `lockfile` can hold this manifest's packages: it is of the same
    /// language, in the same folder or one above, and names the manifest's folder when it names
    /// its members.
    pub(crate) fn covered_by(&self, lockfile: &Found, members: Option<&[String]>) -> bool {
        let (own, above) = (folder(&self.path), folder(&lockfile.path));
        let below = match own.strip_prefix(above) {
            _ if self.language != lockfile.language => return false,
            Some(below) if above.is_empty() || below.is_empty() || below.starts_with('/') => below,
            _ => return false,
        };
        let below = below.trim_start_matches('/');
        // Every .NET project has a lockfile of its own.
        let alone = self.language == Language::Dotnet;
        if below.is_empty() {
            return true;
        }
        !alone && members.is_none_or(|members| members.iter().any(|member| member == below))
    }

    /// Whether it names a package from a registry. One that cannot be read may.
    pub(crate) fn needs_packages(&self, root: &Path) -> bool {
        let read = fastgate_base::fs::regular::read(&root.join(&self.path), LONGEST_MANIFEST);
        let bytes = match read {
            Ok(Some(bytes)) => bytes,
            // It was deleted, and Git does not know yet.
            Ok(None) => return false,
            Err(_) => return true,
        };
        let text = String::from_utf8_lossy(&bytes);
        match self.language {
            Language::Npm => serde_json::from_str(&text).map_or(true, |file: serde_json::Value| {
                let fields = ["dependencies", "devDependencies", "optionalDependencies"];
                super::npm::names(&file, &fields).next().is_some()
            }),
            Language::Rust | Language::Python => toml::from_str(&text)
                .map_or(true, |file: toml::Table| {
                    names_a_package(&file, self.language)
                }),
            Language::Dotnet => text.contains("<PackageReference"),
            Language::Go | Language::GithubActions => true,
        }
    }
}

/// Whether a table of dependencies in a `Cargo.toml` or a `pyproject.toml` holds one.
fn names_a_package(file: &toml::Table, language: Language) -> bool {
    let holds = |value: &toml::Value| match value {
        // Poetry names the Python it needs as if it were a package.
        toml::Value::Table(table) => {
            (table.keys()).any(|name| language != Language::Python || name != "python")
        }
        toml::Value::Array(list) => !list.is_empty(),
        _ => false,
    };
    let at = |path: &[&str]| {
        let mut value = file.get(path[0])?;
        for step in &path[1..] {
            value = value.get(step)?;
        }
        Some(value)
    };
    let direct: &[&[&str]] = match language {
        Language::Rust => &[
            &["dependencies"],
            &["dev-dependencies"],
            &["build-dependencies"],
            &["workspace", "dependencies"],
            &["target"],
        ],
        _ => &[
            &["project", "dependencies"],
            &["project", "optional-dependencies"],
            &["dependency-groups"],
            &["tool", "poetry", "dependencies"],
            &["tool", "poetry", "group"],
            &["tool", "poetry", "dev-dependencies"],
            // A Pipfile.
            &["packages"],
            &["dev-packages"],
        ],
    };
    direct.iter().filter_map(|path| at(path)).any(holds)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn lockfiles_are_found_anywhere_but_in_other_peoples_code() {
        let files = paths(&[
            ".github/workflows/actions.lock",
            ".github/workflows/ci.yaml",
            ".github/workflows/more/ci.yml",
            "Cargo.lock",
            "Cargo.toml",
            "node_modules/a/action.yml",
            "node_modules/a/package-lock.json",
            "requirements-dev.txt",
            "src/main.rs",
            "tool/action.yml",
            "tool/sub/.github/workflows/ci.yml",
            "vendor/b/Cargo.lock",
            "web/bun.lock",
            "web/package.json",
        ]);
        let Files {
            lockfiles: found,
            manifests,
            of_others,
        } = find(&files);
        let found: Vec<_> = found.iter().map(|f| (f.path.as_str(), f.format)).collect();
        let expected = [
            (".github/workflows/actions.lock", Format::ActionsLock),
            (".github/workflows/ci.yaml", Format::Uses),
            ("Cargo.lock", Format::Cargo),
            ("requirements-dev.txt", Format::Requirements),
            ("tool/action.yml", Format::Uses),
            ("web/bun.lock", Format::Bun),
        ];
        assert_eq!(found, expected);
        let manifests: Vec<_> = manifests.iter().map(|m| m.path.as_str()).collect();
        assert_eq!(manifests, ["Cargo.toml", "web/package.json"]);
        assert_eq!(of_others, 2, "only the lockfiles");
    }

    #[test]
    fn a_lockfile_covers_its_members_and_never_a_stranger() {
        let Files {
            lockfiles: found,
            manifests,
            ..
        } = find(&paths(&[
            "app/bun.lock",
            "app/package.json",
            "app/lib/package.json",
            "app/other/package.json",
            "application/package.json",
            "app/Cargo.toml",
        ]));
        let members = paths(&["", "lib"]);
        let covered: Vec<_> = (manifests.iter())
            .map(|m| m.covered_by(&found[0], Some(&members)))
            .collect();
        assert_eq!(covered, [true, true, false, false, false]);
        assert!(
            manifests[2].covered_by(&found[0], None),
            "it names no members"
        );
    }

    #[test]
    fn a_manifest_without_packages_needs_no_lockfile() {
        let root = tempfile::tempdir().expect("a folder");
        let needs = |name: &str, text: &str| {
            std::fs::write(root.path().join(name), text).expect("written");
            let manifests = find(&paths(&[name])).manifests;
            manifests[0].needs_packages(root.path())
        };
        assert!(!needs(
            "package.json",
            r#"{ "name": "a", "dependencies": {} }"#
        ));
        assert!(needs(
            "package.json",
            r#"{ "devDependencies": { "b": "1" } }"#
        ));
        assert!(needs("package.json", "{"));
        assert!(!needs("pyproject.toml", "[tool.ruff]\nline-length = 100\n"));
        assert!(!needs(
            "pyproject.toml",
            "[tool.poetry.dependencies]\npython = \"3\"\n"
        ));
        assert!(needs(
            "pyproject.toml",
            "[project]\ndependencies = [\"web\"]\n"
        ));
        assert!(needs("Cargo.toml", "[dependencies]\nweb = \"1\"\n"));
        assert!(!needs("Cargo.toml", "[package]\nname = \"a\"\n"));
        assert!(needs("a.csproj", "<PackageReference Include=\"Web\" />"));
    }
}
