//! Which selections run side by side.

use super::select;
use crate::commands::queue::project::Checkout;
use crate::commands::run::gate::work;
use fastgate_base::RunId;
use fastgate_store::ProjectId;
use fastgate_workspace::config::{Find, LoadOptions, load, test_project};

/// The jobs of a run of the checks `one` and `two`, which need the recipes named, or why it runs in
/// series.
fn jobs(one: &str, two: &str) -> Result<usize, String> {
    let root = tempfile::tempdir().unwrap();
    let check = |name, recipes| {
        format!("  {name}: {{ type: test, run: ['true'], reads: [], recipes: [{recipes}] }}\n")
    };
    let app = format!(
        "paths: ['**']\ncustom:\n{}{}",
        check("one", one),
        check("two", two)
    );
    let files = [
        ("boundaries/app.yaml", &*app),
        ("recipes/a.yaml", "run: ['true']\nwrites: [made/a]\n"),
        ("recipes/b.yaml", "run: ['true']\nwrites: [made/b]\n"),
    ];
    test_project::write(root.path(), &files);
    let options = LoadOptions::files_only(Find::Upward(root.path().into()));
    let loaded = load(&options).expect("a valid config");
    let names = ["app.one", "app.two"].map(str::to_owned);
    let picked = crate::runview::named(&loaded, &names).unwrap();
    let project = ProjectId::explicit("fixture").unwrap();
    let (run, checkout) = (RunId::generate(), Checkout::new(&loaded.root));
    let work = work(&loaded, &project, &picked, &run, &checkout);
    let selected = select(&work).map(|graph| graph.nodes().count());
    assert_eq!(super::super::graph(&work).is_some(), selected.is_ok());
    selected
}

#[test]
fn checks_run_side_by_side_whatever_recipes_they_need() {
    assert_eq!(jobs("", ""), Ok(2), "no recipe at all");
    assert_eq!(jobs("a", "b, a"), Ok(2), "different recipes");
    assert_eq!(jobs("b, a", "b, a"), Ok(2), "the same recipes");
}
