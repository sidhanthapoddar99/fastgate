//! The old config, read with the old loader: every value in force with its place, before a name in
//! it is resolved.

use crate::config::Config;
use crate::config::form::facts::Facts;
use crate::config::keys::project::ProjectFile;
use crate::config::keys::resource::SCRIPTS;
use crate::config::load::{Find, LoadOptions, Loaded, load_old, load_old_global};
use crate::config::migrate::form::comments::Comments;
use crate::config::migrate::form::databases::{self, Databases};
use crate::config::migrate::form::own::blank;
use crate::config::tree::source::Source;
use crate::config::tree::{Node, toml_doc};
use crate::git::run_git;
use fastgate_diag::{Diagnostic, codes};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// What each program reads beyond its own folder, in the old form.
pub(super) const READS: &str = ".fastgate/reads.toml";

/// The old config as fastgate understood it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Before {
    pub root: PathBuf,
    pub project: ProjectFile,
    pub databases: Databases,
    pub config: Config,
    /// Every file of the project that Git does not ignore, with `/` between folders.
    pub paths: Vec<String>,
}

pub(super) struct Old {
    pub root: PathBuf,
    pub project: ProjectFile,
    pub databases: Databases,
    /// Every value that a file set, merged.
    pub tree: Node,
    /// `.fastgate/reads.toml`.
    pub reads: Option<Node>,
    /// The old files of the project with their text, from the main folder.
    pub files: BTreeMap<PathBuf, String>,
    /// Files outside the project that the config included.
    pub outside: Vec<PathBuf>,
    /// Every file of the project that Git does not ignore, with `/` between folders.
    pub paths: Vec<String>,
    /// Old files that a new one has taken the place of. Their text comes from Git.
    pub gone: BTreeSet<PathBuf>,
    pub before: Option<Before>,
}

impl Old {
    /// Reads the project whose `fastgate.toml` lies in `root`, without the files that a person keeps
    /// for themselves.
    pub(crate) fn read(root: &Path) -> Result<Self, Vec<Diagnostic>> {
        Self::with(root, blank(root))
    }

    /// The same with those files.
    pub(crate) fn whole(root: &Path) -> Result<Self, Vec<Diagnostic>> {
        Self::with(root, Vec::new())
    }

    fn with(root: &Path, mut given: Vec<(PathBuf, String)>) -> Result<Self, Vec<Diagnostic>> {
        let options = LoadOptions::files_only(Find::File(root.join("fastgate.toml")));
        let replaced = replaced(root)?;
        let left_out: Vec<PathBuf> = given.iter().map(|(file, _)| file.clone()).collect();
        given.extend(
            replaced
                .iter()
                .map(|(file, text)| (root.join(file), text.clone())),
        );
        let loaded = load_old(&options, given).map_err(too_old)?;
        Self::of(loaded, replaced, &left_out)
    }

    fn of(
        loaded: Loaded,
        replaced: BTreeMap<PathBuf, String>,
        left_out: &[PathBuf],
    ) -> Result<Self, Vec<Diagnostic>> {
        let root = loaded.root.clone();
        let mut files = BTreeMap::new();
        let mut outside = Vec::new();
        let named = loaded.layers.iter().filter_map(|layer| layer.file.clone());
        let found = loaded.consulted_files.keys().cloned().chain(named);
        let found = found.chain([root.join(READS)]);
        for file in found.filter(|file| !left_out.contains(file)) {
            let Ok(text) = std::fs::read_to_string(&file) else {
                continue;
            };
            match file.strip_prefix(&root) {
                Ok(inside) => {
                    files.insert(inside.to_owned(), text);
                }
                Err(_) if !outside.contains(&file) => outside.push(file),
                Err(_) => {}
            }
        }
        let gone = replaced.keys().cloned().collect();
        files.extend(replaced);
        let reads = match files.get(Path::new(READS)) {
            Some(text) => Some(toml_doc::parse(text, Path::new(READS))?),
            None => None,
        };
        let paths = paths(&root);
        let databases = Databases::read(&loaded.tree)?;
        Ok(Self {
            before: Some(Before {
                root: root.clone(),
                project: loaded.project.clone(),
                databases: databases.clone(),
                config: loaded.config,
                paths: paths.clone(),
            }),
            paths,
            root,
            gone,
            project: loaded.project,
            databases,
            tree: loaded.tree,
            reads,
            files,
            outside,
        })
    }

    /// The folder of the Cargo workspace that holds the package in `folder`, or the folder itself.
    pub(crate) fn workspace(&self, folder: &str) -> String {
        Facts::new(&self.root).cargo_workspace(folder)
    }

    /// The home file in `home`. It has no boundaries, so only its tree counts.
    pub(crate) fn home(home: &Path) -> Result<Self, Vec<Diagnostic>> {
        let loaded = load_old_global(home)?;
        let mut files = BTreeMap::new();
        let mut tree = loaded.tree;
        if let Ok(text) = std::fs::read_to_string(&loaded.file) {
            databases::put_home(&mut tree, &text, &loaded.file)?;
            files.insert(PathBuf::from("fastgate.toml"), text);
        }
        inside(&mut tree, home);
        Ok(Self {
            root: home.to_owned(),
            project: ProjectFile::default(),
            databases: Databases::default(),
            tree,
            reads: None,
            files,
            outside: Vec::new(),
            paths: Vec::new(),
            gone: BTreeSet::new(),
            before: None,
        })
    }

    /// The scripts of the old resources, which move too.
    pub(crate) fn scripts(&self) -> impl Iterator<Item = PathBuf> {
        let from = format!("{SCRIPTS}/");
        let ours = self
            .paths
            .iter()
            .filter(move |path| path.starts_with(&from));
        ours.map(PathBuf::from)
    }

    pub(crate) fn comments(&self) -> Comments {
        let mut comments = Comments::default();
        for (file, text) in &self.files {
            if file.extension().is_some_and(|e| e == "toml" || e == "yaml") {
                comments.add(file, text);
            }
        }
        comments
    }

    /// The line of the file that `source` names, without the space around it.
    pub(crate) fn line(&self, source: &Source) -> String {
        let Source::File { file, line, .. } = source else {
            return String::new();
        };
        let text = self.files.get(file).map_or("", String::as_str);
        let line = text.lines().nth((*line as usize).saturating_sub(1));
        masked(line.unwrap_or_default().trim())
    }

    /// Whether some file set the value at `path`, so it is no default.
    pub(crate) fn sets(&self, path: &[&str]) -> bool {
        self.tree.at(path).is_some()
    }
}

/// The old text of each resource file that holds a new one already, because an earlier call was
/// interrupted or its old files are still to go.
fn replaced(root: &Path) -> Result<BTreeMap<PathBuf, String>, Vec<Diagnostic>> {
    let mut texts = BTreeMap::new();
    let folder = Path::new(".fastgate/resources");
    let entries = std::fs::read_dir(root.join(folder))
        .into_iter()
        .flatten()
        .flatten();
    for name in entries.map(|entry| folder.join(entry.file_name())) {
        let yaml = name.extension().is_some_and(|ending| ending == "yaml");
        let text = std::fs::read_to_string(root.join(&name)).unwrap_or_default();
        if yaml
            && is_new(&text)
            && let Some(old) = earlier(root, &name)?
        {
            texts.insert(name, old);
        }
    }
    Ok(texts)
}

/// Whether a resource file has the new form, whose services stand below one key.
fn is_new(text: &str) -> bool {
    text.lines().any(|line| line.starts_with("services:"))
}

/// The last text of the old form that Git holds for the file.
fn earlier(root: &Path, file: &Path) -> Result<Option<String>, Vec<Diagnostic>> {
    const BACK: &str = "20";
    let name = file.to_string_lossy().replace('\\', "/");
    let told = |args: &[&str]| run_git(root, args, &[1, 128]).map_err(|fault| vec![*fault]);
    let commits = told(&["log", "-n", BACK, "--format=%H", "--", &name])?.stdout;
    for commit in String::from_utf8_lossy(&commits).lines() {
        let held = told(&["show", &format!("{commit}:./{name}")])?;
        let text = String::from_utf8_lossy(&held.stdout).into_owned();
        if held.code == Some(0) && !is_new(&text) {
            return Ok(Some(text));
        }
    }
    Ok(None)
}

/// A config from before the last form has one answer, whatever else is wrong with it.
fn too_old(faults: Vec<Diagnostic>) -> Vec<Diagnostic> {
    let old = [&codes::config::OLD_LAYOUT, &codes::config::OLD_CONFIG];
    let first = faults.iter().find(|fault| old.contains(&fault.code));
    let Some(place) = first.map(|fault| fault.location.clone()) else {
        return faults;
    };
    let why = "this config is older than the ones of fastgate 0.8, which are the only ones that \
               are converted here. Run `fastgate config migrate` of fastgate 0.8.1 first";
    let mut fault = Diagnostic::error(&codes::config::OLD_CONFIG, why);
    fault.location = place;
    vec![fault]
}

/// Names each file from `root`, as the files of a project are named.
fn inside(node: &mut Node, root: &Path) {
    let short = |source: &mut Source| {
        if let Source::File { file, .. } = source
            && let Ok(inside) = file.strip_prefix(root)
        {
            *file = inside.to_owned();
        }
    };
    short(&mut node.source);
    if let Some(table) = node.table_mut() {
        for entry in table.entries.values_mut() {
            short(&mut entry.key_source);
            inside(&mut entry.node, root);
        }
    }
}

/// The value of a variable whose name looks like a secret is not shown.
fn masked(line: &str) -> String {
    match line.split_once('=') {
        Some((name, _)) if fastgate_base::secret::is_secret_name(name.trim().trim_matches('"')) => {
            format!("{name}= {}", fastgate_base::secret::MASK)
        }
        _ => line.to_owned(),
    }
}

fn paths(root: &Path) -> Vec<String> {
    let walk = ignore::WalkBuilder::new(root)
        .hidden(false)
        .filter_entry(|entry| entry.file_name() != ".git")
        .build();
    let files = walk.filter_map(|entry| {
        let entry = entry.ok()?;
        let file = entry.file_type()?.is_file();
        let path = entry.path().strip_prefix(root).ok()?;
        file.then(|| path.to_string_lossy().replace('\\', "/"))
    });
    files.collect()
}
