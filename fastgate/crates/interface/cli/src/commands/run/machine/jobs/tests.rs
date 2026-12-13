//! Which selections run side by side, and why the others share one serial lease.

use super::select;
use crate::commands::queue::project::Checkout;
use crate::commands::run::gate::work;
use fastgate_base::RunId;
use fastgate_store::ProjectId;
use fastgate_workspace::config::{Find, LoadOptions, load};

const STEPS: &str = "[step.a]\ncommand = ['true']\n[step.b]\ncommand = ['true']\n";

/// The jobs of a run of `one` and `two`, which need the steps named, or why it runs in series.
fn jobs(steps: &str, one: &str, two: &str) -> Result<usize, String> {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("fastgate.toml");
    let target = |name, needs| {
        format!("[target.{name}]\nrunner = 'command'\ncommand = ['true']\nneeds = [{needs}]\n")
    };
    let text = target("one", one) + &target("two", two) + steps;
    std::fs::write(&file, text).unwrap();
    let loaded = load(&LoadOptions::files_only(Find::File(file))).expect("a valid config");
    let picked = crate::runview::named(&loaded, &["one", "two"].map(str::to_owned)).unwrap();
    let project = ProjectId::explicit("fixture").unwrap();
    let (run, checkout) = (RunId::generate(), Checkout::new(&loaded.root));
    let work = work(&loaded, &project, &picked, &run, &checkout);
    let selected = select(&work).map(|graph| graph.nodes().count());
    assert_eq!(super::super::graph(&work).is_some(), selected.is_ok());
    selected
}

#[test]
fn different_recipes_run_side_by_side() {
    assert_eq!(jobs(STEPS, "'a'", "'b', 'a'"), Ok(2));
    assert_eq!(jobs(STEPS, "", ""), Ok(2), "no recipe at all");
}

#[test]
fn one_shared_recipe_runs_in_series() {
    let why = "serial execution preserves the shared preparation for a, b";
    assert_eq!(jobs(STEPS, "'b', 'a'", "'b', 'a'"), Err(why.into()));
}

#[test]
fn a_step_with_outputs_runs_in_series_and_external_resources_are_named_first() {
    let outputs = STEPS.to_owned() + "outputs = ['out/**']\n";
    let why = "serial execution preserves the shared preparation for a, b";
    assert_eq!(jobs(&outputs, "'a'", "'b'"), Err(why.into()));
    let external = outputs + "[external.shared]\nroot = '/usr'\ntargets = ['two']\n";
    let why = "serial execution preserves the shared external resources";
    assert_eq!(jobs(&external, "'a'", "'b'"), Err(why.into()));
}
