//! `.fastignore` is the one list of what counts nowhere, and it holds for every boundary alike.

use super::Project;
use fastgate_workspace::boundary::Tracking::{Tracked, Untracked};
use fastgate_workspace::boundary::{Owners, Scope, counts_nowhere};
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::{Changes, select};

/// `web` uses `ui`, and `second` has some files of `ui` too.
fn loaded(ignored: &str) -> Loaded {
    let boundary =
        |head: &str| format!("{head}\ncustom:\n  unit: {{ type: test, run: [make], reads: [] }}\n");
    let web = boundary("paths: [web/**]\nuses: [ui]");
    let ui = boundary("paths: [ui/**]");
    let second = boundary("paths: [ui/**, ui/lib/**]");
    let project = Project::new(&[
        (".fastignore", ignored),
        (".fastgate/boundaries/web.yaml", web.as_str()),
        (".fastgate/boundaries/ui.yaml", ui.as_str()),
        (".fastgate/boundaries/second.yaml", second.as_str()),
    ]);
    project.loaded()
}

const IGNORED: &str = "\
*.tmp
/ui/tmp/
!/ui/special.tmp
!/ui/docs/required.md
!/ui/dist/data/
";

fn scope(loaded: &Loaded, target: &str) -> Scope {
    Scope::new(&loaded.project, target).expect("the boundary is there")
}

/// A line that takes a file back counts also a file that Git ignores. The built-in names leave a
/// tracked file out only when it is a doc.
#[test]
fn each_boundary_that_has_a_file_follows_the_one_list() {
    let loaded = loaded(IGNORED);
    let owners = Owners::new(&loaded.project).expect("the globs are read");
    assert_eq!(owners.owners("ui/lib/x.ts"), ["second", "ui"]);
    let scopes = ["web.unit", "second.unit"].map(|name| scope(&loaded, name));
    for (path, tracking, counts) in [
        ("ui/a.ts", Tracked, true),
        ("ui/tmp/a.ts", Tracked, false),
        ("ui/a.tmp", Tracked, false),
        ("ui/special.tmp", Tracked, true),
        ("ui/docs/required.md", Tracked, true),
        ("ui/docs/other.md", Tracked, false),
        ("ui/README.md", Tracked, false),
        ("ui/dist/a.js", Tracked, true),
        ("ui/dist/a.js", Untracked, false),
        ("ui/dist/data/a.js", Untracked, true),
    ] {
        for scope in &scopes {
            assert_eq!(scope.matches(path, tracking), counts, "{path} {tracking:?}");
        }
        let nowhere = counts_nowhere(&loaded.project.fastignore, path, tracking);
        assert_eq!(nowhere, !counts, "{path} {tracking:?}");
    }
}

/// A walk enters a folder that the built-in list leaves out only for a line that takes a file in
/// it back.
#[test]
fn a_walk_enters_only_folders_that_can_supply_inputs() {
    let loaded = loaded(IGNORED);
    let web = scope(&loaded, "web.unit");
    assert!(web.takes_back("ui/dist/data/a.js"));
    for folder in ["ui/dist", "ui/dist/data", "ui/docs"] {
        assert!(web.may_take_back_below(folder), "{folder}");
        assert!(web.may_contain(folder), "{folder}");
    }
    for folder in ["ui/tmp", "web/dist", "other/dist"] {
        assert!(!web.may_take_back_below(folder), "{folder}");
    }
    assert!(!web.may_contain("web/dist") && !web.may_contain("other"));
}

/// Reaching every file counts what a boundary in scope has, whatever the list says, and still
/// nothing outside the boundaries' paths.
#[test]
fn a_target_that_reaches_all_counts_every_file_of_its_boundaries() {
    let loaded = loaded(IGNORED);
    let own = scope(&loaded, "web.unit");
    let all = Scope::reaching_all(&loaded.project, "web.unit").expect("the boundary is there");
    for path in ["ui/docs/other.md", "ui/a.tmp", "web/dist/a.js"] {
        assert!(!own.matches(path, Untracked), "{path}");
        assert!(
            all.matches(path, Untracked) && all.takes_back(path),
            "{path}"
        );
    }
    assert!(all.may_contain("web/dist"));
    assert!(!all.matches("api/a.ts", Tracked) && !all.may_contain("api"));
}

/// A `*` stays in one name, so a folder whose name differs from a literal name of the glob is never
/// entered for it. A `**` before the literal name proves nothing.
#[test]
fn a_literal_name_after_a_wildcard_rules_out_other_folders() {
    let boundary = "paths: ['families/*/vendor/**', 'deep/**/vendor/**']\n\
                    custom:\n  unit: { type: test, run: [make], reads: [] }\n";
    let files = [(".fastgate/boundaries/kits.yaml", boundary)];
    let loaded = Project::new(&files).loaded();
    let all = Scope::reaching_all(&loaded.project, "kits.unit").expect("the boundary is there");
    for (folder, holds) in [
        ("families", true),
        ("families/a", true),
        ("families/a/vendor", true),
        ("families/a/vendor/pkg", true),
        ("families/a/web", false),
        ("families/a/web/node_modules/pkg", false),
        ("families/a/vendors", false),
        ("deep/a/web/node_modules", true),
    ] {
        assert_eq!(all.may_contain(folder), holds, "{folder}");
        assert_eq!(all.may_take_back_below(folder), holds, "{folder}");
    }
}

/// An edit to a doc selects the checks of its boundary only where a line takes the doc back.
#[test]
fn selection_follows_the_list() {
    let selects = |ignored: &str, path: &str| {
        let changes = Changes {
            paths: vec![path.to_owned()],
            ..Changes::default()
        };
        let plan = select(&loaded(ignored).compiled, &changes).expect("a plan");
        let names = plan.run.into_iter().map(|planned| planned.name);
        names.collect::<Vec<_>>()
    };
    let doc = "ui/docs/guide.md";
    assert_eq!(selects("", doc), Vec::<String>::new());
    let every = ["second.unit", "ui.unit", "web.unit"];
    assert_eq!(selects("!/ui/docs/\n", doc), every);
    assert_eq!(selects("", "ui/a.ts"), every);
    assert_eq!(selects("/ui/a.ts\n", "ui/a.ts"), Vec::<String>::new());
}
