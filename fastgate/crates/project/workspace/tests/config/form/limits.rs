//! How long something may take: a text that is no duration is refused where it stands, also when no
//! check uses it.

use super::Project;

/// A project where `0s` stands on the last line of `text` in `file`, and nothing else is wrong.
fn refused(file: &str, text: &str, key: &str) {
    let line = text.lines().count();
    let faults = Project::new(&[(file, text)]).faults();
    let place = format!("{file}:{line}: `{key}`: `0s` is not a duration: ");
    assert!(
        faults.len() == 1 && faults[0].contains(&place),
        "{place}: {faults:?}"
    );
}

#[test]
fn a_limit_that_is_no_duration_is_refused_where_it_stands() {
    let main = ".fastgate/fastgate.yaml";
    refused(main, "checks:\n  limit: 0s\n", "checks.limit");
    refused(main, "checks:\n  case-limit: 0s\n", "checks.case-limit");
    for language in [
        "rust",
        "python",
        "typescript",
        "javascript",
        "go",
        "c",
        "csharp",
    ] {
        let file = format!(".fastgate/languages/{language}.yaml");
        let key = format!("languages.{language}.case-limit");
        refused(&file, "case-limit: 0s\n", &key);
    }
    let boundary = |text: &str, key: &str| {
        let text = format!("paths: ['**']\n{text}");
        refused(".fastgate/boundaries/api.yaml", &text, key);
    };
    boundary("limit: 0s\n", "api.limit");
    boundary("case-limit: 0s\n", "api.case-limit");
    let own = "custom:\n  page:\n    type: test\n    run: [make]\n";
    boundary(&format!("{own}    limit: 0s\n"), "api.custom.page.limit");
    let group = "language: rust\ntest:\n  unit:\n";
    boundary(&format!("{group}    limit: 0s\n"), "api.test.unit.limit");
    let case = format!("{group}    case-limit: 0s\n");
    boundary(&case, "api.test.unit.case-limit");
}

#[test]
fn a_limit_of_a_recipe_or_a_service_that_nothing_uses_is_refused_too() {
    let recipe = ".fastgate/recipes/wasm.yaml";
    let run = "run: [[make]]\nreads: [src]\nwrites: [out]\nlimit: 0s\n";
    refused(recipe, run, "recipes.wasm.limit");
    let block = "blocks:\n  one:\n    run: [[make]]\n    reads: [src]\n    writes: [out]\n    \
                 limit: 0s\n";
    refused(recipe, block, "recipes.wasm.blocks.one.limit");
    let service = "services:\n  web:\n    run: [serve]\n    reads: []\n    limit: 0s\n";
    let file = ".fastgate/resources/web.yaml";
    refused(file, service, "resources.web.services.web.limit");
}

/// The project has a good value over it, and still nobody should keep the bad one.
#[test]
fn a_limit_of_this_computer_is_refused_in_its_own_file() {
    let good = (".fastgate/fastgate.yaml", "checks:\n  limit: 5m\n");
    let home = [("fastgate.yaml", "checks:\n  limit: 0s\n")];
    let faults = Project::new(&[good]).home(&home).faults();
    let place = "/fastgate.yaml:2: `checks.limit`: `0s` is not a duration: ";
    assert!(faults.len() == 1 && faults[0].contains(place), "{faults:?}");
}
