//! Gathers a project in the form of `.fastgate/`: the home file, the project's files, the files of
//! this checkout alone, and the variables and flags above them. Each level is one tree. The merged
//! tree becomes the model, which stands as one layer beside the machine's own.

mod counted;
mod home;
mod over;
mod spots;
mod whose;

pub(super) use home::{HomeFiles, file as home_file, read as read_home};
pub(super) use spots::written;

use super::layers::{Found, read_ignored, shown};
use super::{
    ConfigFile, Enter, FASTIGNORE, Gathered, Layer, LayerKind, LoadOptions, Made, PROJECT_FOLDER,
};
use crate::config::form::facts::{Facts, Seen};
use crate::config::form::files::{self, Listings};
use crate::config::form::{lower, tree, typed};
use crate::config::tree::merge::{Policy, merge};
use crate::config::tree::source::Source;
use crate::config::tree::{Node, yaml_doc};
use fastgate_base::config_files::MAIN;
use fastgate_diag::{Diagnostic, Location, codes};
use std::path::{Path, PathBuf};

/// Whether `file` is the main file of the new form.
pub(super) fn is_main(file: &Path) -> bool {
    file.ends_with(Path::new(PROJECT_FOLDER).join(MAIN))
}

/// Whether this program still reads the form of fastgate 0.8. Only a debug build does, for the
/// fixtures of the tests that write it.
pub(super) fn reads_old() -> bool {
    cfg!(debug_assertions) && std::env::var_os("FG_TEST_OLD_FORM").is_none_or(|v| v != "refuse")
}

/// The fault of a project that has only the files of the old form.
pub(super) fn old_form(file: &Path) -> Diagnostic {
    Diagnostic::error(
        &codes::config::OLD_LAYOUT,
        "this config has the form of fastgate 0.8. Run `fastgate config migrate`, read what it \
         shows, then run it with `--write`",
    )
    .at(Location::file(file.to_owned()))
}

/// What a project's own files were read from, beside the files with a text.
#[derive(Debug, Clone)]
pub(crate) struct Sources {
    /// The merged files, in their own words.
    pub(crate) tree: Node,
    /// What they were merged from, the lowest first: the home, the project, this checkout alone, the
    /// variables and the flags.
    pub(crate) levels: Vec<Node>,
    listings: Listings,
    code: Seen,
    names: lower::Names,
    /// The checks that a boundary doesn't have although nobody wrote so.
    pub(super) absent: Vec<lower::Absent>,
}

impl Sources {
    /// The checks that lint, format or type-check a boundary's code, for each that `wanted` takes
    /// by the boundary's name and the kind.
    pub(super) fn checks<'a>(
        &'a self,
        wanted: impl Fn(&str, &str) -> bool + 'a,
    ) -> impl Iterator<Item = &'a str> {
        let named = self.names.iter().filter(move |(own, _)| {
            let Some((boundary, own)) = own.split_once('.') else {
                return false;
            };
            // One more run of a check has its name behind the kind.
            let kind = own.split_once('-').map_or(own, |(kind, _)| kind);
            wanted(boundary, kind)
        });
        named.flat_map(|(_, names)| names).map(String::as_str)
    }

    /// Whether another load would list the same files and find the same code.
    pub(super) fn unchanged(&self) -> bool {
        self.listings.unchanged() && self.code.unchanged()
    }
}

/// The levels of a project's own files.
struct Levels {
    project: Node,
    local: Node,
    paths: Vec<PathBuf>,
    listings: Listings,
}

/// Every layer of the project, with its files in the model's words. The faults of all files come
/// back together.
pub(super) fn gather(
    (options, enter): (&LoadOptions, Enter),
    (root, file): (&Path, &Path),
    user_home: Option<&Path>,
    found: &mut Found,
) -> Result<Gathered, Vec<Diagnostic>> {
    let mut over = over::Over::new(options);
    let choice = over.machine_layers();
    let home = options.home.as_deref();
    let folder = super::machine::choose(root, home, user_home, &choice, found);
    let machine = super::machine_layers(folder.as_ref(), home, found);
    let levels = levels(root, found)?;
    if let Some(old) = needs_newer(&levels.project, options) {
        return Err(vec![old]);
    }
    let mut merged = machine.base.clone();
    let mut layers = machine.layers;
    for level in [&levels.project, &levels.local] {
        if level.is_empty_table() {
            continue;
        }
        found.faults.extend(typed::faults(level));
        if merged.is_empty_table() {
            merged = level.clone();
        } else {
            merge(&mut merged, level.clone(), Policy::Over, &mut Vec::new());
        }
    }
    over.put(&mut merged);
    layers.extend(over.reserve());
    found.faults.append(&mut over.faults);
    let [variables, flags] = over.named;
    if merged.source == Source::Default {
        merged.source = levels.project.source.clone();
    }
    let form = match typed::whole(&merged) {
        Ok(form) if found.faults.is_empty() => form,
        Ok(_) => return Err(std::mem::take(&mut found.faults)),
        Err(more) => {
            let mut faults = std::mem::take(&mut found.faults);
            let fresh = more.into_iter().filter(|d| !super::follows(d, &faults));
            let fresh = fresh.filter(|d| !misspelt(d, &faults)).collect();
            super::add_new(&mut faults, fresh);
            return Err(faults);
        }
    };
    enter.early(root, &form)?;
    let facts = Facts::new(root);
    let lowered = lower::lower(form, &merged, &facts, &mut found.faults);
    found
        .warnings
        .extend(super::with_root(lowered.warnings, root));
    layers.push(Layer {
        kind: LayerKind::Project,
        file: Some(file.to_owned()),
        tree: lowered.tree,
    });
    layers.extend(ignored(root, found));
    Ok(Gathered {
        layers,
        machine_folder: folder,
        includes: levels.paths,
        folder_globs: Vec::new(),
        made: Made {
            recipes: lowered.recipes,
            resources: lowered.resources,
            sources: Some(Sources {
                tree: merged,
                levels: vec![machine.base, levels.project, levels.local, variables, flags],
                listings: levels.listings,
                code: facts.into_seen(),
                names: lowered.names,
                absent: lowered.absent,
            }),
        },
    })
}

/// Whether `fault` misses a key beside one that nobody knows, which is most likely the same key.
fn misspelt(fault: &Diagnostic, faults: &[Diagnostic]) -> bool {
    let table = |fault: &Diagnostic| {
        let key = fault.location.as_ref()?.key.as_ref()?;
        Some(key.rsplit_once('.')?.0.to_owned())
    };
    let unknown = |other: &&Diagnostic| *other.code == codes::config::UNKNOWN_KEY;
    *fault.code == codes::config::MISSING_KEY
        && faults
            .iter()
            .filter(unknown)
            .any(|other| table(other) == table(fault))
}

/// The lines of `.fastignore`, as a layer of their own.
fn ignored(root: &Path, found: &mut Found) -> Option<Layer> {
    let file = root.join(FASTIGNORE);
    if !found.optional_present(&file)? {
        return None;
    }
    let tree = read_ignored(root, &file, found)?;
    Some(Layer {
        kind: LayerKind::Include,
        file: Some(file),
        tree,
    })
}

/// Reads every file of the project's folder. One that cannot be read never hides the others.
fn levels(root: &Path, found: &mut Found) -> Result<Levels, Vec<Diagnostic>> {
    let folder = root.join(PROJECT_FOLDER);
    let mut listed = files::list(&folder).map_err(|e| {
        let code = &codes::config::UNREADABLE;
        vec![Diagnostic::io(code, &folder, "listed", &e)]
    })?;
    for (path, _) in &found.instead {
        let known = listed.files.iter().any(|file| file.path == *path);
        listed
            .files
            .extend(files::of(&folder, path).filter(|_| !known));
    }
    for (path, why) in &listed.strays {
        let shown = shown(root, path);
        let why = format!("`{}` is no config file: {why}", shown.display());
        let stray = Diagnostic::error(&codes::config::UNKNOWN_KEY, why);
        found.faults.push(stray.at(Location::file(shown)));
    }
    let mut levels = Levels {
        project: Node::empty_table(),
        local: Node::empty_table(),
        paths: Vec::new(),
        listings: listed.folders,
    };
    let parsed = read_and_parse(root, &listed.files, found);
    for (file, held) in listed.files.iter().zip(parsed) {
        if let Some(held) = held {
            let level = match file.local {
                true => &mut levels.local,
                false => &mut levels.project,
            };
            if let Err(fault) = held.and_then(|node| tree::place(level, file, node)) {
                found.faults.push(*fault);
            }
        }
        if file.local || file.kind != files::Kind::Project {
            levels.paths.push(file.path.clone());
        }
    }
    twice(&levels, found);
    Ok(levels)
}

/// Reads and parses every YAML config file, in parallel only when total input is large enough to
/// pay for worker threads.
fn read_and_parse(
    root: &Path,
    files: &[files::Found],
    found: &mut Found,
) -> Vec<Option<fastgate_diag::Result<Node>>> {
    let mut texts = Vec::with_capacity(files.len());
    let mut total_bytes = 0usize;
    for file in files {
        found.files.insert(file.path.clone(), ConfigFile::Required);
        let text = found.read_file(&file.path);
        total_bytes += text.as_ref().map_or(0, String::len);
        texts.push(text);
    }
    let parse_one = |(file, text): (&files::Found, &Option<String>)| {
        text.as_deref()
            .map(|text| yaml_doc::parse_file(text, &shown(root, &file.path)))
    };
    let pairs: Vec<_> = files.iter().zip(&texts).collect();
    if pairs.len() < 16 || total_bytes < 64 * 1024 {
        return pairs.into_iter().map(parse_one).collect();
    }
    let threads = fastgate_base::threads::own_or_one().min(8);
    let results = fastgate_base::parallel::ordered(&pairs, threads, |pair| parse_one(*pair));
    results.into_iter().map(Option::unwrap_or_default).collect()
}

/// Two boundaries whose names differ only in case are one file on some computers.
fn twice(levels: &Levels, found: &mut Found) {
    let mut seen: Vec<(String, &Source, &String)> = Vec::new();
    for (name, node) in typed::named(&levels.project, files::Shelf::Boundaries) {
        let plain = name.to_lowercase();
        if let Some((_, first, other)) = seen.iter().find(|(held, ..)| *held == plain) {
            let why = format!("boundary `{name}` has the name of `{other}`, which is in {first}");
            let fault = Diagnostic::error(&codes::config::BAD_NAME, why);
            found.faults.push(node.source.place(fault, name));
        }
        seen.push((plain, &node.source, name));
    }
}

/// The fault of a project that wants a newer fastgate, before any other word about its files.
fn needs_newer(project: &Node, options: &LoadOptions) -> Option<Diagnostic> {
    let entry = project.entry(&["min-version"])?;
    let mut general = Node::empty_table();
    general.put(&["general", "min-version"], entry.clone());
    // No file of this form is too old yet, so a number from before the form asks nothing. The release
    // that stops reading one of its keys names `OLDEST_CONFIG` here.
    super::versions::check(&general, options.running_version.as_deref(), None)
}
