//! Checks every layer, merges them into one tree, reads it as the typed config and resolves it.

use super::{Layer, LayerKind, Made, add_new, form, inherit};
use crate::config::build::check;
use crate::config::build::read::read_project;
use crate::config::build::resolve::{Config, resolve};
use crate::config::de::Sink;
use crate::config::keys::project::ProjectFile;
use crate::config::tree::Node;
use crate::config::tree::merge::merge;
use fastgate_diag::Diagnostic;
use std::path::Path;

/// The merged tree, the typed file, and the run's config.
type Resolved = (Node, ProjectFile, Config);

/// Checks each layer on its own, so an override never hides a bad value below it, then reads
/// the merged tree and resolves it for what only the whole shows, such as required keys and names.
/// Every check runs on what read cleanly, so one fault never hides another; a fault the whole
/// shows about a key that already has a fault is left out, because it follows from that fault.
/// Every fault comes back once.
pub(super) fn check_and_resolve(
    (layers, made): (&[Layer], &mut Made),
    root: &Path,
    user_home: Option<&Path>,
    mut faults: Vec<Diagnostic>,
) -> Result<Resolved, Vec<Diagnostic>> {
    for layer in layers {
        add_new(&mut faults, check_layer(layer));
    }
    let mut tree = stack(layers);
    inherit::apply(&mut tree);
    let sink = Sink::of_files();
    let mut project = read_project(&tree, &sink);
    project.recipe = std::mem::take(&mut made.recipes);
    project.resource = std::mem::take(&mut made.resources);
    let fresh = sink.into_diagnostics().into_iter();
    let fresh = fresh.filter(|d| !follows(d, &faults)).collect();
    add_new(&mut faults, fresh);
    let rules = crate::config::build::inspect::read(&made.sources.tree, &mut faults);
    // A failed parse can hide the boundary declarations. Report the missing section only
    // after reading every layer successfully.
    if project.boundary.is_empty() && faults.is_empty() {
        faults.push(no_boundary(layers));
    }
    match resolve(&project, layers, root, user_home) {
        Ok(mut config) if faults.is_empty() => {
            config.project_rules = rules;
            Ok((tree, project, config))
        }
        Ok(_) => Err(faults),
        Err(more) => {
            let fresh = more.into_iter().filter(|d| !follows(d, &faults)).collect();
            add_new(&mut faults, fresh);
            Err(faults)
        }
    }
}

fn no_boundary(layers: &[Layer]) -> Diagnostic {
    let error = Diagnostic::error(
        &fastgate_diag::codes::config::BOUNDARY_BAD,
        "the project has no boundary; write each one's `paths` in \
         `.fastgate/boundaries/<name>.yaml`",
    );
    match layers.iter().find(|layer| layer.kind == LayerKind::Project) {
        Some(layer) => layer.tree.source.place(error, "boundary"),
        None => error,
    }
}

/// Whether `d` is about a value that, or whose parent, already has a fault. A key names one value
/// across every file, except one of a joined list: `skip[0]` is the first entry of its own file, so
/// its key names the same value only in the same file.
pub(super) fn follows(d: &Diagnostic, faults: &[Diagnostic]) -> bool {
    let Some(at) = &d.location else {
        return false;
    };
    let Some(key) = &at.key else {
        return false;
    };
    faults.iter().filter_map(|f| f.location.as_ref()).any(|f| {
        let Some(fk) = &f.key else {
            return false;
        };
        let under =
            key == fk || key.starts_with(&format!("{fk}.")) || key.starts_with(&format!("{fk}["));
        let joined = ["skip[", "vulnerabilities.accept["];
        let joined = joined.iter().any(|list| key.starts_with(list));
        under && (!joined || f.file == at.file)
    })
}

fn check_layer(layer: &Layer) -> Vec<Diagnostic> {
    match layer.kind {
        LayerKind::Global | LayerKind::Reserve => check::global_layer(&layer.tree),
        LayerKind::Project => form::written(check::project_layer(&layer.tree), &layer.tree),
        LayerKind::Include => check::project_layer(&layer.tree),
    }
}

/// Merges the layers into one tree, the project's own over the machine's.
fn stack(layers: &[Layer]) -> Node {
    let mut tree = Node::empty_table();
    let mut over = |top: Node| {
        if tree.is_empty_table() {
            tree = top;
        } else if !top.is_empty_table() {
            merge(&mut tree, top);
        }
    };
    for layer in layers {
        match layer.kind {
            LayerKind::Global => over(shared(&layer.tree)),
            LayerKind::Reserve => {}
            LayerKind::Project | LayerKind::Include => over(layer.tree.clone()),
        }
    }
    tree
}

/// What the settings of this computer say for a project beside its checks, in the model's words.
pub(in crate::config) fn shared(home: &Node) -> Node {
    const INSIGHTS: &str = "show-insights";
    let mut out = Node::empty_table();
    if let Some(log) = home.entry(&["log"]) {
        out.put(&["log"], log.clone());
    }
    if let Some(entry) = home.entry(&[INSIGHTS]) {
        let mut entry = entry.clone();
        entry.node.original_key = Some(INSIGHTS.to_owned());
        out.put(&["general", INSIGHTS], entry);
    }
    out
}
