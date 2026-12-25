use super::Tracking::{Tracked, Untracked};
use crate::config::{Find, LoadOptions, Loaded, load};
use std::time::Duration;

fn project(text: &str) -> Result<Loaded, Vec<fastgate_diag::Diagnostic>> {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("fastgate.toml");
    crate::config::migrate::write_test_project(&file, text).unwrap();
    load(&LoadOptions::files_only(Find::File(file)))
}

const APP: &str = r#"
[test]
budget = "10s"
[boundary.shared]
paths = ["lib/**"]
[boundary.ui]
paths = ["ui/**"]
uses = ["shared"]
[boundary.front]
paths = ["apps/web/**", "apps/admin/**"]
uses = ["ui", "shared"]
runner = "command"
command = ["echo", "ok"]
budget = "15s"
parallel = true
[target.admin]
boundary = "front"
[target.web]
boundary = "front"
command = ["echo", "web"]
budget = "20s"
parallel = false
"#;

#[test]
fn a_boundary_supplies_target_settings_without_overwriting_explicit_keys() {
    let loaded = project(APP).unwrap();
    let target = |name: &str| &loaded.project.target[name].value;
    assert_eq!(
        target("admin").command.as_ref().unwrap().value,
        ["echo", "ok"]
    );
    assert_eq!(
        target("web").command.as_ref().unwrap().value,
        ["echo", "web"]
    );
    assert!(target("admin").paths.is_empty());
    let run = |name: &str| &loaded.config.runs[name];
    assert_eq!(run("admin").budget, Some(Duration::from_secs(15)));
    assert_eq!(run("web").budget, Some(Duration::from_secs(20)));
    assert!(target("admin").parallel.as_ref().unwrap().value);
    assert!(!target("web").parallel.as_ref().unwrap().value);
}

#[test]
fn a_boundary_owns_each_path_once_and_uses_other_boundaries_transitively() {
    let loaded = project(APP).unwrap();
    let file = &loaded.project;
    let mut paths = super::paths(file, "web");
    paths.sort();
    assert_eq!(paths, ["apps/admin/**", "apps/web/**", "lib/**", "ui/**"]);
    assert_eq!(super::paths(file, "admin"), super::paths(file, "web"));
    let owners = super::Owners::new(file).unwrap();
    assert_eq!(owners.owners("ui/main.ts"), ["ui"]);
    assert!(owners.owners("misc/other.ts").is_empty());
    assert_eq!(owners.owners_of_dir("apps/web"), ["front"]);
}

#[test]
fn no_implicit_or_ambiguous_boundary_can_be_loaded() {
    let command = "[target.web]\nrunner='command'\ncommand=['echo']";
    let paths = "[boundary.ui]\npaths=['ui/**']";
    for text in [
        command.to_owned(),
        format!("{paths}\n{command}"),
        format!("{paths}\n{command}\nboundary='gone'"),
        format!("{paths}\n{command}\nboundary='ui'\nowns=['x']"),
        format!("{paths}\nuses=['gone']"),
        format!("{paths}\nuses=['lib']\n[boundary.lib]\npaths=['lib/**']\nuses=['ui']"),
        format!("{paths}\n[target.ui]\nboundary='ui'\nrunner='go'"),
        "[boundary.x]\npaths=[]".into(),
        "[boundary.x]\npaths=['../x']".into(),
        "[boundary.x]\npaths=['x/[']".into(),
    ] {
        assert!(project(&text).is_err(), "{text}");
    }
}

#[test]
fn boundary_warning_switches_are_independent_and_default_to_on() {
    let defaults = project(APP).unwrap().project.warnings;
    assert!(defaults.project_dir_check && defaults.other_boundary);
    assert!(defaults.outside_boundaries && defaults.unowned_code);
    assert!(defaults.tracked_ignored && defaults.force_include && defaults.ignored_read);
    let text = format!("{APP}\n[warnings]\nproject-dir-check=false\nunowned-code=false");
    let warnings = project(&text).unwrap().project.warnings;
    assert!(!warnings.project_dir_check && !warnings.unowned_code);
    assert!(warnings.outside_boundaries && warnings.other_boundary);
}

#[test]
fn documentation_names_do_not_hide_code_with_a_similar_name() {
    for path in [
        "README",
        "README.md",
        "guide.MD",
        "LICENSE",
        "CHANGELOG.rst",
        "docs/notes.txt",
        "docs/site.css",
        "app/docs/shot.png",
        "app/Docs/deep/page.mdx",
    ] {
        assert!(super::is_doc(path), "{path}");
        assert!(!super::is_code(path), "{path}");
    }
    for path in [
        "src/reader.rs",
        "src/readme.go",
        "docs_helper.py",
        "license.ts",
        "test.c",
        "app/docs/page.tsx",
        "runner/docs/tests.rs",
        "src/docs/test.py",
        "docs/main.go",
    ] {
        assert!(!super::is_doc(path), "{path}");
        assert!(super::is_code(path), "{path}");
    }
}

/// An app below `docs` has its settings there, and an edit to them moves its tests.
#[test]
fn a_project_file_below_docs_is_no_document() {
    for name in [
        "Cargo.toml",
        "pyproject.toml",
        "requirements.txt",
        "pytest.ini",
        "package.json",
        "bun.lock",
        "tsconfig.app.json",
        "go.mod",
        "CMakeLists.txt",
        "app.csproj",
    ] {
        assert!(!super::is_doc(&format!("web/docs/{name}")), "{name}");
    }
    for name in ["data.json", "book.toml", "index.yaml"] {
        assert!(super::is_doc(&format!("web/docs/{name}")), "{name}");
    }
}

fn overlapping() -> crate::config::Loaded {
    let text = format!(
        "ignore=['**/*.tmp']\ninclude=['ui/docs/required.md']\n{APP}
[boundary.second]
paths=['ui/**','ui/lib/**']
ignore=['ui/tmp/**']
include=['ui/special.tmp','ui/dist/data/**']
[target.second-tests]
boundary='second'
runner='go'"
    );
    project(&text).unwrap()
}

#[test]
fn overlapping_paths_keep_every_boundary_and_each_uses_its_own_filters() {
    let loaded = overlapping();
    let file = &loaded.project;
    let owners = super::Owners::new(file).unwrap();
    assert_eq!(owners.owners("ui/lib/x.ts"), ["second", "ui"]);
    let front = super::Scope::new(file, "web").unwrap();
    let other = super::Scope::new(file, "second-tests").unwrap();
    assert!(front.matches("ui/tmp/file.ts", Tracked));
    assert!(!other.matches("ui/tmp/file.ts", Tracked));
    assert!(!other.may_contain("ui/tmp"));
    assert!(!other.may_contain("ui/tmp/sub"));
    assert!(!front.matches("ui/special.tmp", Tracked));
    assert!(other.matches("ui/special.tmp", Tracked));
    assert!(front.matches("ui/docs/required.md", Tracked));
    assert!(other.matches("ui/docs/required.md", Tracked));
    assert!(!other.matches("ui/docs/other.md", Tracked));
}

/// Only entries that leave nothing of a folder prove that it holds no file of the boundary.
#[test]
fn a_folder_that_paths_take_back_whole_holds_nothing() {
    let text = "[boundary.one]\npaths=['a/**','!a/gen/**','!a/*','!a/names/*.js']\n\
                [target.t]\nboundary='one'\nrunner='go'";
    let one = super::Scope::new(&project(text).unwrap().project, "t").unwrap();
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
    let file = &overlapping().project;
    let front = super::Scope::new(file, "web").unwrap();
    let other = super::Scope::new(file, "second-tests").unwrap();
    assert!(other.explicitly_includes("ui/dist/data/file"));
    assert!(other.may_include("ui/dist"));
    assert!(other.may_include("ui/docs"));
    assert!(!other.may_include("ui/tmp"));
    assert!(!front.may_include("ui/dist"));
    assert!(other.may_contain("ui/dist"));
    assert!(!front.may_contain("ui/dist"));
    assert!(!other.matches("lib/x.ts", Tracked));
    assert!(front.matches("lib/x.ts", Tracked));
}

/// The reach is what a boundary in scope could own, its own and those it uses, whatever their
/// filters leave out. A glob with no wildcard reaches only itself.
#[test]
fn a_targets_reach_is_its_boundaries_paths_and_what_they_use() {
    let file = &overlapping().project;
    let front = super::Scope::new(file, "web").unwrap();
    let other = super::Scope::new(file, "second-tests").unwrap();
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
    let one = project(
        "[boundary.one]\npaths=['note','data/f.json','*.c','a/*/b/**']\n[target.t]\nboundary='one'\nrunner='go'",
    )
    .unwrap();
    let one = super::Scope::new(&one.project, "t").unwrap();
    for path in [
        "note",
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
        "note/x",
        "data/g.json",
        "data/f.json.bak",
        ".fastgate-settings/fastgate.toml",
        "src",
        "src/x.c",
        "a/any/c",
    ] {
        assert!(!one.reaches(path), "{path}");
    }
}

#[test]
fn ignored_folders_and_outputs_match_at_any_depth() {
    for path in [
        "apps/ui/node_modules/pkg/x.ts",
        "build/log",
        "obj/a",
        "x/.next/p",
        "a/cmake-build-debug/x",
        "t/__pycache__/a",
        ".vscode/x",
        "api/data.log",
        "CHANGELOG.md",
        "x/.DS_Store",
        "a/coverage/report",
        "docs/notes.txt",
    ] {
        assert!(super::default_ignored(path), "{path}");
    }
    for path in [
        "src/bin/command.rs",
        "x/build.rs",
        "web/targeted.ts",
        "src/old.log.rs",
    ] {
        assert!(!super::default_ignored(path), "{path}");
    }
}

#[test]
fn a_suite_inherits_a_word_and_reports_the_boundary_as_their_source() {
    let loaded = project(
        r#"
[go.test]
parallel = true
[boundary.api]
paths = ["apps/api/**"]
runner = "go"
parallel = false
packages = ["./pkg/..."]
env = { LEFT = "shared", RIGHT = "shared" }
[target.service]
boundary = "api"
packages = []
env = { RIGHT = "local" }
"#,
    )
    .unwrap();
    let run = &loaded.config.runs["service"];
    let crate::config::RunKind::Go(go) = &run.kind else {
        panic!("expected Go");
    };
    assert!(!go.parallel);
    assert_eq!(go.packages, ["./..."]);
    assert_eq!(run.env["LEFT"], "shared");
    assert_eq!(run.env["RIGHT"], "local");
    let report = loaded.target_settings_report("service").unwrap();
    assert_eq!(
        report.sources["parallel"].table.as_deref(),
        Some("[boundary.api] parallel")
    );
}

#[test]
fn boundary_filters_must_use_valid_project_globs() {
    for key in ["include", "ignore"] {
        for text in [
            format!("{key}=['../other']\n{APP}"),
            format!("{APP}\n[boundary.invalid]\npaths=['app/**']\n{key}=['broken/[']"),
        ] {
            assert!(project(&text).is_err(), "{text}");
        }
    }
}

/// Reaching every path counts each file a boundary in scope owns, as an include of everything
/// would, and still nothing outside the boundaries' paths.
#[test]
fn reaching_all_counts_every_owned_file_whatever_the_ignores_say() {
    let file = &overlapping().project;
    let front = super::Scope::new(file, "web").unwrap();
    let all = super::Scope::reaching_all(file, "web").unwrap();
    for path in ["ui/docs/other.md", "apps/web/dist/x.js", "lib/notes.log"] {
        assert!(!front.matches(path, Untracked), "{path}");
        assert!(all.matches(path, Untracked), "{path}");
    }
    assert!(all.may_contain("apps/web/dist"));
    assert!(!all.matches("api/x.ts", Tracked));
    assert!(!all.may_contain("api"));
}

/// Git tracking says a file is source, so the built-in names leave a tracked file out only when it
/// is a doc. A file Git does not track keeps the whole list.
#[test]
fn the_built_in_list_leaves_a_tracked_file_out_only_as_a_doc() {
    for path in [
        "web/vendor/a.js",
        "tools/bin/run.sh",
        "src/App/obj/x.cs",
        "dist/app.js",
        "x/build",
        "api/data.log",
        "ui/node_modules/pkg/x.js",
        "coverage.xml",
    ] {
        assert!(!super::default_ignored_as(path, Tracked), "{path}");
        assert!(super::default_ignored_as(path, Untracked), "{path}");
    }
    for path in [
        "README.md",
        "web/vendor/CHANGELOG.md",
        "docs/notes.txt",
        "LICENSE",
    ] {
        assert!(super::default_ignored_as(path, Tracked), "{path}");
        assert!(super::default_ignored_as(path, Untracked), "{path}");
    }
    for path in ["src/bin/command.rs", "web/targeted.ts"] {
        assert!(!super::default_ignored_as(path, Tracked), "{path}");
        assert!(!super::default_ignored_as(path, Untracked), "{path}");
    }
}

/// The config's own `ignore` and `include` are the project's statements, so they apply to a
/// tracked file as to any other.
#[test]
fn a_tracked_file_under_a_built_in_name_still_meets_the_configs_own_lists() {
    let file = &overlapping().project;
    let front = super::Scope::new(file, "web").unwrap();
    let other = super::Scope::new(file, "second-tests").unwrap();
    assert!(front.matches("ui/vendor/x.ts", Tracked));
    assert!(!front.matches("ui/vendor/x.ts", Untracked));
    assert!(other.matches("ui/dist/x.ts", Tracked));
    assert!(!other.matches("ui/dist/x.ts", Untracked));
    assert!(!front.matches("ui/vendor/x.tmp", Tracked));
    assert!(!other.matches("ui/tmp/vendor/x.ts", Tracked));
    assert!(!front.matches("ui/README.md", Tracked));
    assert!(other.matches("ui/dist/data/x", Untracked));
    let filter = super::Filter::new(file, "second").unwrap();
    assert!(!filter.ignored("ui/bin/run.sh", Tracked));
    assert!(filter.ignored("ui/bin/run.sh", Untracked));
    assert!(filter.ignored("ui/tmp/run.sh", Tracked));
    assert!(!filter.ignored("ui/special.tmp", Tracked));
}

/// A `*` stays in one name, so `families/*/vendor/**` can reach below `families/a/vendor` and no
/// other folder two names under `families`. A folder whose name differs from a literal name of the
/// glob is never entered for it, while a real match keeps its route.
#[test]
fn a_literal_name_after_a_wildcard_rules_out_other_folders() {
    let text = format!(
        "{APP}
[boundary.families]
paths=['families/*/vendor/**','deep/**/vendor/**','kits/{{x/y,z}}/**','pins/[^/]/node_modules/pkg/**','tags/[a/b]/x/**']
include=['families/*/vendor/**','deep/**/vendor/**','kits/{{x/y,z}}/**','pins/[^/]/node_modules/pkg/**','tags/[a/b]/x/**']
[target.families-tests]
boundary='families'
runner='go'"
    );
    let file = &project(&text).unwrap().project;
    let scope = super::Scope::new(file, "families-tests").unwrap();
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

/// Two targets of one boundary have scopes that hash alike, so their walks can be told to match;
/// another boundary, or the same one with one more include, hashes apart.
#[test]
fn scopes_hash_alike_only_for_the_same_boundary_rules() {
    use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
    let text = format!(
        "{APP}
[boundary.left]
paths=['left/**']
[boundary.right]
paths=['right/**']
[target.one]
boundary='left'
runner='go'
[target.two]
boundary='left'
runner='go'
[target.three]
boundary='right'
runner='go'"
    );
    let file = &project(&text).unwrap().project;
    let hash =
        |scope: &super::Scope| BuildHasherDefault::<DefaultHasher>::default().hash_one(scope);
    let scope = |target: &str| hash(&super::Scope::new(file, target).unwrap());
    assert_eq!(scope("one"), scope("two"));
    assert_ne!(scope("one"), scope("three"));
    let wider = hash(&super::Scope::reaching_all(file, "one").unwrap());
    assert_ne!(scope("one"), wider);
}
