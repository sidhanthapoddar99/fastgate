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
    jobs_left(steps, one, two, &["one", "two"])
}

/// The jobs of such a run when only the targets `left` still wait.
fn jobs_left(steps: &str, one: &str, two: &str, left: &[&str]) -> Result<usize, String> {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("fastgate.toml");
    let target = |name, needs| {
        format!(
            "[target.{name}]\nboundary = 'fixture'\nrunner = 'command'\ncommand = ['true']\nneeds = [{needs}]\n"
        )
    };
    let text = "[boundary.fixture]\npaths = ['**']\n".to_owned()
        + &target("one", one)
        + &target("two", two)
        + &target("three", "")
        + steps;
    fastgate_workspace::config::migrate::write_test_project(&file, text).unwrap();
    let loaded = load(&LoadOptions::files_only(Find::File(file))).expect("a valid config");
    let named = |names: &[&str]| {
        let names: Vec<String> = names.iter().map(|name| (*name).into()).collect();
        crate::runview::named(&loaded, &names).unwrap()
    };
    let (all, picked) = (named(&["one", "two", "three"]), named(left));
    let project = ProjectId::explicit("fixture").unwrap();
    let (run, checkout) = (RunId::generate(), Checkout::new(&loaded.root));
    let work = crate::commands::run::machine::Work {
        selection: &all.targets,
        ..work(&loaded, &project, &picked, &run, &checkout)
    };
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

/// A step belongs to the targets that still wait, so the step of one that a stored pass answered
/// starts nothing and holds nobody back.
#[test]
fn a_step_that_only_an_answered_target_needs_is_closed() {
    let outputs = STEPS.to_owned() + "outputs = ['out/**']\n";
    let every = jobs_left(&outputs, "'b'", "", &["one", "two", "three"]);
    let why = "serial execution preserves the shared preparation for b";
    assert_eq!(every, Err(why.into()));
    assert_eq!(jobs_left(&outputs, "'b'", "", &["two", "three"]), Ok(2));
}
