//! Which selections run side by side, and why the others share one serial lease.

use super::select;
use crate::commands::queue::project::Checkout;
use crate::commands::run::gate::work;
use fastgate_base::RunId;
use fastgate_store::ProjectId;
use fastgate_workspace::config::{Find, LoadOptions, load};

/// The jobs of a run of `one` and `two` in a project with `more` in its config, or why it runs in
/// series.
fn jobs(more: &str) -> Result<usize, String> {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("fastgate.toml");
    let target = |name| {
        format!("[target.{name}]\nboundary = 'fixture'\nrunner = 'command'\ncommand = ['true']\n")
    };
    let text =
        "[boundary.fixture]\npaths = ['**']\n".to_owned() + &target("one") + &target("two") + more;
    fastgate_workspace::config::migrate::write_test_project(&file, text).unwrap();
    let loaded = load(&LoadOptions::files_only(Find::File(file))).expect("a valid config");
    let picked = crate::runview::named(&loaded, &["one".into(), "two".into()]).unwrap();
    let project = ProjectId::explicit("fixture").unwrap();
    let (run, checkout) = (RunId::generate(), Checkout::new(&loaded.root));
    let work = work(&loaded, &project, &picked, &run, &checkout);
    let selected = select(&work).map(|graph| graph.nodes().count());
    assert_eq!(super::super::graph(&work).is_some(), selected.is_ok());
    selected
}

#[test]
fn two_targets_run_side_by_side() {
    assert_eq!(jobs(""), Ok(2));
}

#[test]
fn a_target_with_an_external_resource_runs_in_series() {
    let external = "[external.shared]\nroot = '/usr'\ntargets = ['two']\n";
    let why = "serial execution preserves the shared external resources";
    assert_eq!(jobs(external), Err(why.into()));
}
