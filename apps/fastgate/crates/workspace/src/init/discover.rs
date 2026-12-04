//! Read manifest data without invoking a build tool, a package manager, or a test script.

use super::{Target, members, name_targets, unreadable};
use fastgate_diag::{Diagnostic, Location, codes::config as code};
use serde::{Deserialize, de::DeserializeOwned};
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

const CARGO: &str = "Cargo.toml";
const NODE: &str = "package.json";
const PYTHON: &str = "pyproject.toml";

/// Discover Rust, JavaScript and Python targets in the given project root.
pub fn targets(root: &Path) -> Result<Vec<Target>, Vec<Diagnostic>> {
    let mut targets = Vec::new();
    cargo(root, &mut targets)?;
    javascript(root, &mut targets)?;
    python(root, &mut targets)?;
    name_targets(&mut targets);
    Ok(targets)
}

#[derive(Deserialize)]
struct Package {
    name: String,
}

#[derive(Default, Deserialize)]
struct Workspace {
    #[serde(default, alias = "packages")]
    members: Vec<String>,
    #[serde(default)]
    exclude: Vec<String>,
}

#[derive(Deserialize)]
struct Cargo {
    package: Option<Package>,
    workspace: Option<Workspace>,
}

fn cargo(root: &Path, targets: &mut Vec<Target>) -> Result<(), Vec<Diagnostic>> {
    let path = root.join(CARGO);
    let Some(manifest) = toml::<Cargo>(&path)? else {
        return Ok(());
    };
    if let Some(package) = manifest.package {
        targets.push(Target::rust(package.name, CARGO.into()));
    }
    if let Some(workspace) = manifest.workspace {
        for dir in members::find(root, &path, &workspace.members, &workspace.exclude)? {
            let relative = dir.join(CARGO);
            let member_path = root.join(&relative);
            let Some(member) = toml::<Cargo>(&member_path)? else {
                if members::explicitly_listed(&workspace.members, &dir) {
                    return Err(vec![unreadable(
                        &member_path,
                        "Cargo workspace member has no manifest",
                    )]);
                }
                continue;
            };
            let package = member.package.ok_or_else(|| {
                vec![unreadable(
                    &member_path,
                    "Cargo workspace member has no package",
                )]
            })?;
            targets.push(Target::rust(package.name, relative));
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Node {
    name: Option<String>,
    package_manager: Option<String>,
    workspaces: Option<NodeWorkspaces>,
    scripts: Option<Scripts>,
}

#[derive(Deserialize)]
struct Scripts {
    test: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum NodeWorkspaces {
    List(Vec<String>),
    Object(Workspace),
}

impl NodeWorkspaces {
    fn patterns(self) -> (Vec<String>, Vec<String>) {
        let (declared, mut excluded) = match self {
            Self::List(list) => (list, Vec::new()),
            Self::Object(workspace) => (workspace.members, workspace.exclude),
        };
        let mut include = Vec::new();
        for pattern in declared {
            if let Some(rest) = pattern.strip_prefix('!') {
                excluded.push(rest.to_owned());
            } else {
                include.push(pattern);
            }
        }
        (include, excluded)
    }
}

fn javascript(root: &Path, targets: &mut Vec<Target>) -> Result<(), Vec<Diagnostic>> {
    let path = root.join(NODE);
    let Some(mut manifest) = json::<Node>(&path)? else {
        return Ok(());
    };
    let manager = package_manager(root, manifest.package_manager.as_deref(), &path)?;
    let workspace = manifest.workspaces.take();
    node_target(targets, root, Path::new("."), manifest, manager);
    let Some(workspace) = workspace else {
        return Ok(());
    };
    let (include, exclude) = workspace.patterns();
    for dir in members::find(root, &path, &include, &exclude)? {
        if let Some(node) = json::<Node>(&root.join(&dir).join(NODE))? {
            node_target(targets, root, &dir, node, manager);
        }
    }
    Ok(())
}

fn node_target(targets: &mut Vec<Target>, root: &Path, dir: &Path, node: Node, manager: &str) {
    if node
        .scripts
        .and_then(|scripts| scripts.test)
        .is_some_and(|script| !script.trim().is_empty())
    {
        let name = node.name.unwrap_or_else(|| folder_name(&root.join(dir)));
        targets.push(Target::command(
            "js",
            name,
            dir.to_owned(),
            &[manager, "run", "test"],
            dir.join(NODE),
        ));
    }
}

fn package_manager(
    root: &Path,
    declared: Option<&str>,
    manifest: &Path,
) -> Result<&'static str, Vec<Diagnostic>> {
    const LOCKS: &[(&str, &str)] = &[
        ("bun.lock", "bun"),
        ("bun.lockb", "bun"),
        ("pnpm-lock.yaml", "pnpm"),
        ("yarn.lock", "yarn"),
        ("package-lock.json", "npm"),
        ("npm-shrinkwrap.json", "npm"),
    ];
    if let Some(raw) = declared {
        let name = raw.split('@').next().unwrap_or_default();
        return ["npm", "bun", "pnpm", "yarn"]
            .into_iter()
            .find(|known| *known == name)
            .ok_or_else(|| {
                vec![unreadable(
                    manifest,
                    format!("unsupported packageManager {raw:?}"),
                )]
            });
    }
    let mut managers = std::collections::BTreeSet::new();
    for (file, manager) in LOCKS {
        if root
            .join(file)
            .try_exists()
            .map_err(|e| vec![unreadable(manifest, e)])?
        {
            managers.insert(*manager);
        }
    }
    if managers.len() > 1 {
        return Err(vec![unreadable(
            manifest,
            "several package managers have lockfiles; set packageManager",
        )]);
    }
    Ok(managers.first().copied().unwrap_or("npm"))
}

#[derive(Deserialize)]
struct Python {
    project: Option<Package>,
    tool: Option<PythonTool>,
}

#[derive(Deserialize)]
struct PythonTool {
    poetry: Option<Poetry>,
}

#[derive(Deserialize)]
struct Poetry {
    name: Option<String>,
}

fn python(root: &Path, targets: &mut Vec<Target>) -> Result<(), Vec<Diagnostic>> {
    if let Some(manifest) = toml::<Python>(&root.join(PYTHON))? {
        let name = manifest
            .project
            .map(|package| package.name)
            .or_else(|| manifest.tool?.poetry?.name)
            .unwrap_or_else(|| folder_name(root));
        targets.push(Target::command(
            "py",
            name,
            ".".into(),
            &["python", "-m", "pytest"],
            PYTHON.into(),
        ));
    }
    Ok(())
}

fn folder_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("project")
        .to_owned()
}

fn toml<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, Vec<Diagnostic>> {
    parse(path, &code::TOML_SYNTAX, |s| {
        toml::from_str(s).map_err(|e| e.to_string())
    })
}

fn json<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, Vec<Diagnostic>> {
    parse(path, &code::JSON_SYNTAX, |s| {
        serde_json::from_str(s).map_err(|e| e.to_string())
    })
}

fn parse<T>(
    path: &Path,
    code: &'static fastgate_diag::Code,
    decode: impl FnOnce(&str) -> Result<T, String>,
) -> Result<Option<T>, Vec<Diagnostic>> {
    let Some(text) = read(path)? else {
        return Ok(None);
    };
    decode(&text).map(Some).map_err(|why| {
        vec![
            Diagnostic::error(code, format!("could not read {}: {why}", path.display()))
                .at(Location::file(path))
                .next("fastgate init --help"),
        ]
    })
}

fn read(path: &Path) -> Result<Option<String>, Vec<Diagnostic>> {
    const LIMIT: u64 = 8 << 20;
    let file = match open_manifest(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(vec![unreadable(path, e)]),
    };
    if !file
        .metadata()
        .map_err(|e| vec![unreadable(path, e)])?
        .is_file()
    {
        return Err(vec![unreadable(path, "manifest is not a regular file")]);
    }
    let mut text = String::new();
    file.take(LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(|e| vec![unreadable(path, e)])?;
    if text.len() as u64 > LIMIT {
        return Err(vec![unreadable(path, "manifest exceeds the size limit")]);
    }
    Ok(Some(text))
}

#[cfg(unix)]
fn open_manifest(path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags};

    // NONBLOCK lets the type check above reject a FIFO without waiting for a writer.
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    Ok(File::from(rustix::fs::open(path, flags, Mode::empty())?))
}

#[cfg(windows)]
fn open_manifest(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;

    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}
