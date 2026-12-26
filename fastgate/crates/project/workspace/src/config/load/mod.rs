//! Finds and loads a project's config from every layer, lowest first: built-in defaults, this
//! computer's settings, the project's files, the files of this checkout alone, `FASTGATE_*`
//! variables and flags. Each layer is a tree with the source of every value; the layers merge
//! into one tree, and the typed config is read from that.

mod discover;
mod enter;
mod folded;
pub(in crate::config) mod folder;
mod form;
mod found;
mod global;
mod inherit;
mod lenient;
mod loaded;
mod machine;
mod options;
pub(in crate::config) mod path;
pub mod process;
mod resolved;
mod rules;
mod versions;

pub use discover::{find, root_of};
pub use enter::{Enter, Named};
pub use folder::{
    BOUNDARIES, FASTIGNORE, LOCAL_FOLDER, PROJECT_FOLDER, in_project_folder, is_config_file,
    is_home as folder_is_home, is_private_file,
};
pub(in crate::config) use found::read_regular;
pub use global::{LoadedGlobal, check_updates, load_global, load_global_given, run_graph};
pub use loaded::{ConfigFile, Layer, LayerKind, Loaded};
pub use machine::MachineFolder;
pub use options::{Find, LoadOptions};
pub(in crate::config) use resolved::shared;
pub use versions::OLDEST_CONFIG;

use crate::config::build::reserve::AdmissionReserve;
use crate::config::build::resolve::Config;
use crate::config::build::{recipes, resources, skips};
use crate::config::de::Sourced;
use crate::config::keys::project::ProjectFile;
use crate::config::keys::recipe::BlockDef;
use crate::config::keys::resource::ResourceDef;
use crate::select::Compiled;
use fastgate_diag::Diagnostic;
use found::Found;
use resolved::{check_and_resolve, follows};
use rules::LoadedRules;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// Loads the project config. On failure, every diagnostic found, warnings included.
pub fn load(options: &LoadOptions) -> Result<Loaded, Vec<Diagnostic>> {
    after_environment(options, Enter::NOTHING)
}

/// The `id` written in the project's main file or `.fastgate/local/fastgate.yaml`, read without
/// checking boundaries or other files. `None` when absent, non-string or unreadable.
pub fn project_id_hint(root: &Path, file: &Path) -> Option<String> {
    let read_id = |path: &Path| {
        let text = std::fs::read_to_string(path).ok()?;
        let node = crate::config::tree::yaml_doc::parse_file(&text, path).ok()?;
        let id = node.at(&["id"])?.text()?.trim();
        (!id.is_empty()).then(|| id.to_owned())
    };
    let local = root
        .join(LOCAL_FOLDER)
        .join(fastgate_base::config_files::MAIN);
    read_id(&local).or_else(|| read_id(file))
}

/// A command may need to restart with its selected environment. Resolve those
/// settings before asking Git, so only the final process asks about the index.
pub fn after_environment(options: &LoadOptions, enter: Enter) -> Result<Loaded, Vec<Diagnostic>> {
    load_found(options, Found::default(), enter)
}

/// Loads the project config with each file's text given in place of the disk's, whatever it holds,
/// so a writer can check what it would write before it writes it. Each path is absolute, as a layer
/// names it.
pub fn load_given(
    options: &LoadOptions,
    given: Vec<(PathBuf, String)>,
) -> Result<Loaded, Vec<Diagnostic>> {
    load_found(options, Found::given_texts(given), Enter::NOTHING)
}

fn load_found(
    options: &LoadOptions,
    mut found: Found,
    enter: Enter,
) -> Result<Loaded, Vec<Diagnostic>> {
    fastgate_base::trace::record_config_load();
    let _span = fastgate_base::trace::span("config_load");
    let (root, file) = place(options, &mut found)?;
    let user_home = std::env::home_dir();
    let user_home = user_home.as_deref();
    let gathered = match form::is_main(&file) {
        true => form::gather((options, enter), (&root, &file), user_home, &mut found),
        false => Err(vec![form::old_form(&file)]),
    };
    let gathered = gathered.map_err(|d| with_warnings(with_root(d, &root), &found.warnings))?;
    let Gathered {
        layers,
        machine_folder,
        includes,
        mut made,
    } = gathered;
    let faults = std::mem::take(&mut found.faults);
    let resolved = check_and_resolve((&layers, &mut made), &root, user_home, faults);
    let (tree, mut project, mut config) = resolved.map_err(|faults| told(faults, &root, &found))?;
    (enter.whole)(&root, &config)?;
    let rules = ruled(&root, (&mut project, &mut config), &mut found)?;
    // The checks that need the whole model: every name, glob and cover. A model that fails them
    // cannot select, so no command gets it.
    let compiled = Compiled::new(Arc::clone(&config.model));
    let compiled = compiled.map_err(|faults| told(faults, &root, &found))?;
    Ok(Loaded {
        rule_index: rules.rule_index,
        missing_rule: rules.missing_rule,
        reserve: AdmissionReserve::from_layers(&layers)?,
        root,
        machine_folder,
        file,
        layers,
        includes,
        sources: made.sources,
        counted: OnceLock::new(),
        target_dirs: OnceLock::new(),
        consulted_files: found.files,
        contents: found.contents,
        boundaries: found.boundaries,
        options: options.clone(),
        tree,
        project,
        config,
        setting_sources: OnceLock::new(),
        compiled,
        service_memory: BTreeMap::new(),
        warnings: found.warnings,
    })
}

/// The root and the main file of the project, with every place that was looked at on the way.
fn place(options: &LoadOptions, found: &mut Found) -> Result<(PathBuf, PathBuf), Vec<Diagnostic>> {
    let unwritten = found.unwritten();
    let missing = |path: &Path, absent: discover::Absent| match absent {
        discover::Absent::Config => {
            found.files.insert(path.to_owned(), ConfigFile::Optional);
            found.absent(path);
        }
        discover::Absent::Boundary => found.boundaries.push(path.to_owned()),
    };
    discover::find_with(&options.find, &unwritten, missing).map_err(|fault| vec![*fault])
}

/// Reads the ignore rules into the config, and notes what the whole of it leaves unused.
fn ruled(
    root: &Path,
    (project, config): (&mut ProjectFile, &mut Config),
    found: &mut Found,
) -> Result<LoadedRules, Vec<Diagnostic>> {
    let rules = rules::load(root, found).map_err(|fault| vec![*fault])?;
    if !found.faults.is_empty() {
        let faults = std::mem::take(&mut found.faults);
        return Err(told(faults, root, found));
    }
    project.fastignore = rules.fastignore.clone();
    Arc::make_mut(&mut config.model).fastignore = rules.fastignore.clone();
    let unused = [
        resources::surprises(project),
        recipes::unnamed(project),
        skips::over(&config.runs),
    ];
    for warnings in unused {
        found.warnings.extend(with_root(warnings, root));
    }
    Ok(rules)
}

/// What one gathering of the project's files and all that stands around them gives.
struct Gathered {
    layers: Vec<Layer>,
    machine_folder: Option<MachineFolder>,
    includes: Vec<PathBuf>,
    made: Made,
}

/// What the files of `.fastgate/` give beside the layers.
struct Made {
    recipes: BTreeMap<String, Sourced<BlockDef>>,
    resources: BTreeMap<String, Sourced<ResourceDef>>,
    sources: form::Sources,
}

/// Adds each diagnostic not already in `all`. A fault in the top layer is found both by the
/// layer's own check and by the merged read.
fn add_new(all: &mut Vec<Diagnostic>, more: Vec<Diagnostic>) {
    for d in more {
        if !all.contains(&d) {
            all.push(d);
        }
    }
}

/// `faults` of a load that ends with them, as a person gets them.
fn told(faults: Vec<Diagnostic>, root: &Path, found: &Found) -> Vec<Diagnostic> {
    let faults = folded::tell(faults, root, &found.contents);
    with_warnings(with_root(faults, root), &found.warnings)
}

/// Paths in faults are relative to the project root, so the first fault names the root once,
/// and the path can be opened from any folder.
fn with_root(mut faults: Vec<Diagnostic>, root: &Path) -> Vec<Diagnostic> {
    if let Some(first) = faults.first_mut() {
        *first = first.clone().note(format!(
            "paths are relative to the project root {}",
            root.display()
        ));
    }
    faults
}

fn with_warnings(mut faults: Vec<Diagnostic>, warnings: &[Diagnostic]) -> Vec<Diagnostic> {
    faults.extend(warnings.iter().cloned());
    faults
}
