//! Which files a check counts of its own boundary and of those that this one uses.

use super::{T, one, overlapping, project};
use crate::boundary::Tracking::{Tracked, Untracked};
use crate::boundary::{Filter, Owners, Scope};

#[test]
fn overlapping_paths_keep_every_boundary_and_each_uses_its_own_list() {
    let loaded = overlapping(&[]);
    let file = &loaded.project;
    let owners = Owners::new(file).unwrap();
    assert_eq!(owners.owners("ui/lib/x.ts"), ["second", "ui"]);
    let front = Scope::new(file, "front.t").unwrap();
    let other = Scope::new(file, "second.t").unwrap();
    assert!(front.matches("ui/tmp/file.ts", Tracked));
    assert!(!other.matches("ui/tmp/file.ts", Tracked));
    assert!(!other.may_contain("ui/tmp"));
    assert!(!other.may_contain("ui/tmp/sub"));
    // The lines of `.fastignore` hold for both.
    for scope in [&front, &other] {
        assert!(!scope.matches("ui/other.tmp", Tracked));
        assert!(scope.matches("ui/special.tmp", Tracked));
        assert!(scope.matches("ui/docs/required.md", Tracked));
        assert!(!scope.matches("ui/docs/other.md", Tracked));
    }
}

/// Only entries that leave nothing of a folder prove that it holds no file of the boundary.
#[test]
fn a_folder_that_paths_take_back_whole_holds_nothing() {
    let loaded = one("'a/**', '!a/gen/**', '!a/*', '!a/names/*.js'");
    let one = Scope::new(&loaded.project, "one.t").unwrap();
    for (folder, file, holds) in [
        ("a/gen", "a/gen/x", false),
        ("a/gen/deep", "a/gen/deep/x", false),
        ("a", "a/any/x", true),
        ("a/any", "a/any/x", true),
        ("a/names", "a/names/x.ts", true),
    ] {
        assert_eq!(one.may_contain(folder), holds, "{folder}");
        assert_eq!(one.matches(file, Untracked), holds, "{file}");
    }
}

#[test]
fn overlapping_boundaries_visit_only_folders_that_can_supply_inputs() {
    let file = &overlapping(&[]).project;
    let front = Scope::new(file, "front.t").unwrap();
    let other = Scope::new(file, "second.t").unwrap();
    assert!(other.explicitly_includes("ui/dist/data/file"));
    assert!(!other.explicitly_includes("ui/dist/file"));
    assert!(other.may_include("ui/dist"));
    assert!(other.may_include("ui/docs"));
    assert!(!other.may_include("ui/tmp"));
    assert!(!front.may_include("apps/web/dist"));
    assert!(other.may_contain("ui/dist"));
    assert!(!front.may_contain("apps/web/dist"));
    assert!(!other.matches("lib/x.ts", Tracked));
    assert!(front.matches("lib/x.ts", Tracked));
}

/// The reach is what a boundary in scope could own, its own and those it uses, whatever is left
/// out. A name with no wildcard can be a folder, so it reaches itself and what lies below it.
#[test]
fn a_targets_reach_is_its_boundaries_paths_and_what_they_use() {
    let file = &overlapping(&[]).project;
    let front = Scope::new(file, "front.t").unwrap();
    let other = Scope::new(file, "second.t").unwrap();
    for path in [
        "apps/web/dist",
        "apps/admin/x.log",
        "ui/node_modules",
        "lib/.cache/x",
    ] {
        assert!(front.reaches(path), "{path}");
    }
    for path in ["ui", "ui/tmp", "ui/dist/data"] {
        assert!(other.reaches(path), "{path}");
    }
    for path in ["apps/other/dist", "api/x.log", "dist", "uix/a"] {
        assert!(!front.reaches(path), "{path}");
    }
    for path in ["apps/web/dist", "lib/x", "app"] {
        assert!(!other.reaches(path), "{path}");
    }
    let loaded = one("note, data/f.json, '*.c', 'a/*/b/**'");
    let one = Scope::new(&loaded.project, "one.t").unwrap();
    for path in [
        "note",
        "note/x",
        "data",
        "data/f.json",
        "x.c",
        "a/any",
        "a/any/b",
        "a/any/b/c/d",
    ] {
        assert!(one.reaches(path), "{path}");
    }
    // A `*` stays in one name: `*.c` reaches no folder, and `a/*/b/**` none beside `b`.
    for path in [
        "notes.md",
        "data/g.json",
        "data/f.json.bak",
        ".fastgate-settings/fastgate.yaml",
        "src",
        "src/x.c",
        "a/any/c",
    ] {
        assert!(!one.reaches(path), "{path}");
    }
}

/// Reaching every path counts each file a boundary in scope owns, whatever leaves it out, and still
/// nothing outside the boundaries' paths.
#[test]
fn reaching_all_counts_every_owned_file_whatever_the_ignores_say() {
    let file = &overlapping(&[]).project;
    let front = Scope::new(file, "front.t").unwrap();
    let all = Scope::reaching_all(file, "front.t").unwrap();
    for path in ["ui/docs/other.md", "apps/web/dist/x.js", "lib/notes.log"] {
        assert!(!front.matches(path, Untracked), "{path}");
        assert!(all.matches(path, Untracked), "{path}");
    }
    assert!(all.may_contain("apps/web/dist"));
    assert!(!all.matches("api/x.ts", Tracked));
    assert!(!all.may_contain("api"));
}

/// The lines of `.fastignore` are the project's own statement, so they apply to a tracked file as to
/// any other.
#[test]
fn a_tracked_file_under_a_built_in_name_still_meets_the_configs_own_lists() {
    let file = &overlapping(&[]).project;
    let front = Scope::new(file, "front.t").unwrap();
    let other = Scope::new(file, "second.t").unwrap();
    assert!(front.matches("ui/vendor/x.ts", Tracked));
    assert!(!front.matches("ui/vendor/x.ts", Untracked));
    assert!(other.matches("ui/dist/x.ts", Tracked));
    assert!(!other.matches("ui/dist/x.ts", Untracked));
    assert!(!front.matches("ui/vendor/x.tmp", Tracked));
    assert!(!other.matches("ui/tmp/vendor/x.ts", Tracked));
    assert!(!front.matches("ui/README.md", Tracked));
    assert!(other.matches("ui/dist/data/x", Untracked));
    let filter = Filter::new(file, "second").unwrap();
    assert!(!filter.ignored("ui/bin/run.sh", Tracked));
    assert!(filter.ignored("ui/bin/run.sh", Untracked));
    assert!(filter.ignored("ui/run.tmp", Tracked));
    assert!(!filter.ignored("ui/special.tmp", Tracked));
}

/// A `*` stays in one name, so `families/*/vendor/**` can reach below `families/a/vendor` and no
/// other folder two names under `families`. A folder whose name differs from a literal name of the
/// glob is never entered for it, while a real match keeps its route.
#[test]
fn a_literal_name_after_a_wildcard_rules_out_other_folders() {
    let families = format!(
        "paths:\n  - families/*/vendor/**\n  - deep/**/vendor/**\n  - 'kits/{{x/y,z}}/**'\n  \
         - 'pins/[^/]/node_modules/pkg/**'\n  - 'tags/[a/b]/x/**'\n{T}"
    );
    let back = "!/families/*/vendor/**\n!/deep/**/vendor/**\n!/kits/**\n\
                !/pins/*/node_modules/pkg/**\n!/tags/**\n";
    let files = [
        ("boundaries/families.yaml", families.as_str()),
        (".fastignore", back),
    ];
    let file = &project(&files).unwrap().project;
    let scope = Scope::new(file, "families.t").unwrap();
    for folder in [
        "families",
        "families/a",
        "families/a/vendor",
        "families/a/vendor/pkg",
    ] {
        assert!(scope.may_include(folder), "{folder}");
        assert!(scope.may_contain(folder), "{folder}");
    }
    assert!(scope.matches("families/a/vendor/pkg/x.js", Untracked));
    for folder in [
        "families/a/web",
        "families/a/web/node_modules",
        "families/a/web/node_modules/pkg",
        "families/a/vendors",
    ] {
        assert!(!scope.may_include(folder), "{folder}");
        assert!(!scope.may_contain(folder), "{folder}");
    }
    // A `**` before the literal name, or a brace or class that may hold a `/`, proves nothing.
    for (folder, file) in [
        ("deep/a/web/node_modules", "deep/a/web/vendor/x.js"),
        ("kits/x", "kits/x/y/f.js"),
        (
            "pins/a/node_modules/pkg",
            "pins/a/node_modules/pkg/index.js",
        ),
        ("tags/a", "tags/a/x/f.js"),
    ] {
        assert!(scope.may_include(folder), "{folder}");
        assert!(scope.may_contain(folder), "{folder}");
        assert!(scope.matches(file, Untracked), "{file}");
    }
}

/// Two checks of one boundary have scopes that hash alike, so their walks can be told to match;
/// another boundary, or a scope that reaches more than the boundary, hashes apart.
#[test]
fn scopes_hash_alike_only_for_the_same_boundary_rules() {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    let left = format!("paths: [left/**]\n{T}  more: {{ type: test, run: [other] }}\n");
    let right = format!("paths: [right/**]\n{T}");
    let loaded = overlapping(&[
        ("boundaries/left.yaml", &left),
        ("boundaries/right.yaml", &right),
    ]);
    let file = &loaded.project;
    let hash = |scope: &Scope| BuildHasherDefault::<DefaultHasher>::default().hash_one(scope);
    let scope = |target: &str| hash(&Scope::new(file, target).unwrap());
    assert_eq!(scope("left.t"), scope("left.more"));
    assert_ne!(scope("left.t"), scope("right.t"));
    let wider = hash(&Scope::reaching_all(file, "left.t").unwrap());
    assert_ne!(scope("left.t"), wider);
}
