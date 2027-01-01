//! The settings of this computer alone, for a command that acts on the machine rather than on one
//! project, such as `queue`.

use super::found::Found;
use super::resolved::follows;
use super::{add_new, form, with_warnings};
use crate::config::build::check;
use crate::config::de::{Sink, read};
use crate::config::form::keys::home::Home;
use crate::config::tree::Node;
use fastgate_diag::Diagnostic;
use std::path::{Path, PathBuf};

/// The settings of this computer, read.
#[derive(Debug, Clone)]
pub struct LoadedGlobal {
    /// The file, which may not exist.
    pub file: PathBuf,
    /// The typed file. A key that it does not set is empty or has its normal value.
    pub global: Home,
    /// The file's tree, which has the place of each key it sets, but for its `checks`.
    pub tree: Node,
    /// The normal values that it gives every project, its `checks` among them.
    pub base: Node,
    pub warnings: Vec<Diagnostic>,
}

/// Loads the settings of this computer in the home at `home`. A missing file gives the defaults. On
/// failure, every diagnostic found, warnings included.
pub fn load_global(home: &Path) -> Result<LoadedGlobal, Vec<Diagnostic>> {
    load_found(home, Found::default())
}

/// The settings of this computer in the home at `home`, with each file's text given in place of the
/// disk's.
pub fn load_global_given(
    home: &Path,
    given: Vec<(PathBuf, String)>,
) -> Result<LoadedGlobal, Vec<Diagnostic>> {
    load_found(home, Found::given_texts(given))
}

/// Whether this machine looks for a newer fastgate, as `check-updates` says. A file that does not
/// load is a no, because it may hold the key that turns the look off.
pub fn check_updates(home: &Path) -> bool {
    let set = load_global(home).map(|loaded| loaded.global.check_updates);
    set.is_ok_and(|set| set.is_none_or(|set| set.value))
}

/// Whether a run may ask to report a fault of fastgate itself, as `ask-to-report` says. A file that
/// does not load is a no, because it may hold the key that turns the question off.
pub fn asks_to_report(home: &Path) -> bool {
    let set = load_global(home).map(|loaded| loaded.global.ask_to_report);
    set.is_ok_and(|set| set.is_none_or(|set| set.value))
}

/// An explicit fallback cannot silently turn into graph reuse.
pub(super) fn retired_graph(setting: &str, value: Option<&str>) -> Diagnostic {
    let why = format!("the run graph always decides reuse now, remove {setting}");
    let code = &fastgate_diag::codes::config::UNKNOWN_KEY;
    if value == Some("decide") {
        Diagnostic::warning(code, why).about(setting)
    } else {
        Diagnostic::error(code, why)
    }
}

fn load_found(home: &Path, mut found: Found) -> Result<LoadedGlobal, Vec<Diagnostic>> {
    let mut held = form::read_home(home, form::Wanted::All, &mut found);
    let layer = held.layers.pop();
    let tree = layer.map_or_else(Node::empty_table, |layer| layer.tree);
    let mut whole = tree.clone();
    if let Some(checks) = held.base.entry(&["checks"]) {
        whole.put(&["checks"], checks.clone());
    }
    let sink = Sink::default();
    let global = read(&whole, "", &sink).unwrap_or_default();
    let mut faults = found.faults;
    add_new(&mut faults, check::global_layer(&tree));
    let fresh = sink.into_diagnostics().into_iter();
    let fresh = fresh.filter(|fault| !follows(fault, &faults)).collect();
    add_new(&mut faults, fresh);
    if !faults.is_empty() {
        return Err(with_warnings(faults, &found.warnings));
    }
    Ok(LoadedGlobal {
        file: form::home_file(home),
        global,
        tree,
        base: held.base,
        warnings: found.warnings,
    })
}
