mod inventory;

use super::template::{Bindings, Pattern};
use super::{ProjectRules, Report, applicable, check};
use fastgate_base::test_git::git;
use fastgate_workspace::config::build::inspect::Part::{Capture, Text};
use fastgate_workspace::config::{self, Find, InspectLevel, LoadOptions};
use fastgate_workspace::git::{Inherited, Repo};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn write(root: &Path, name: &str, text: &str) {
    let file = root.join(name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

fn project(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q"]);
    for (name, text) in files {
        write(dir.path(), name, text);
    }
    dir
}

fn load(root: &Path, text: &str) -> ProjectRules {
    write(root, ".fastgate/fastgate.yaml", "");
    write(root, ".fastgate/boundaries/app.yaml", "paths: ['**']");
    write(root, ".fastgate/rules/layout.yaml", text);
    let options = LoadOptions::files_only(Find::Upward(root.into()));
    config::load(&options).unwrap().config.project_rules
}

fn run(root: &Path, text: &str) -> Report {
    let rules = load(root, text);
    let repo = Repo::open_with(root, &Inherited::default()).unwrap();
    check(&repo, &rules).unwrap()
}

const LIMITS: &str = "limits:
  why: limits belong beside each manifest
  for-each: { file: 'apps/**/Cargo.toml' }
  needs: [./clippy.toml]";

#[test]
fn a_narrow_pattern_shows_three_of_the_other_folders_without_breaking_the_rule() {
    let dir = project(&[
        ("apps/x/Cargo.toml", ""),
        ("apps/x/clippy.toml", ""),
        ("apps/x/crates/y/Cargo.toml", ""),
        ("other/Cargo.toml", ""),
        ("tools/x/Cargo.toml", ""),
        ("tools/y/Cargo.toml", ""),
        ("other/prefix-Cargo.toml", ""),
    ]);
    let report = run(dir.path(), &LIMITS.replace("**", "*"));
    let row = &report.counts[0];
    assert_eq!((row.places, row.missed, row.broken), (1, 4, 0));
    assert_eq!(row.filename.as_deref(), Some("Cargo.toml"));
    assert_eq!(row.folders, ["apps/x/crates/y", "other", "tools/x"]);
}

#[test]
fn both_folder_rules_count_parents_and_check_each_direct_child_only_once() {
    let rules = "only:
  why: layout
  folder: 'pkg/<id>/'
  holds-only: [src/, README]
  except: [{ path: 'pkg/<id>/kept.rs', reason: example }]
never: { why: layout, folder: 'pkg/*/', holds-never: [tmp/, extra.rs] }";
    let dir = project(&[
        ("pkg/a/extra.rs", ""),
        ("pkg/a/kept.rs", ""),
        ("pkg/a/src/tmp/log", ""),
        ("pkg/a/tmp/1", ""),
        ("pkg/a/tmp/2", ""),
        ("pkg/a/tmp/fixtures/3", ""),
        ("pkg/b/README", ""),
        ("pkg/b/src", ""),
    ]);
    let report = run(dir.path(), rules);
    let found: Vec<_> = report
        .counts
        .iter()
        .map(|c| (c.rule.as_str(), c.places, c.broken))
        .collect();
    assert_eq!(found, [("never", 2, 1), ("only", 2, 2)]);
    let messages: Vec<_> = report.findings.iter().map(|f| f.says.as_str()).collect();
    assert_eq!(
        messages,
        [
            "found extra.rs, tmp/ here, this folder forbids tmp/, extra.rs. layout",
            "found extra.rs, tmp/ here, this folder allows only src/, README. layout",
            "found src here, this folder allows only src/, README. layout",
        ]
    );
    assert_eq!(report.findings[1].at.file, Path::new("pkg/a"));
    assert_eq!(report.findings[2].at.file, Path::new("pkg/b"));
}

#[test]
fn a_hint_fails_with_no_places_but_an_unused_exception_keeps_its_level() {
    let rules = "empty: { why: tidy, folder: gone/, holds-only: [ok] }
skipped:
  why: tidy
  folder: src/
  holds-only: [ok]
  except: [{ path: src/, reason: temporary }]
visible:
  why: tidy
  folder: src/
  holds-only: [ok]
  except:
    - { path: src/allowed, reason: input }
    - { path: src/removed, reason: output }";
    let dir = project(&[("src/ok", ""), ("src/allowed", "")]);
    let report = run(dir.path(), rules);
    assert_eq!(report.counts[1].excepted, 1);
    assert_eq!(report.findings.len(), 3);
    for finding in &report.findings[..2] {
        assert_eq!(finding.level, InspectLevel::Fail);
        assert!(finding.says.contains("guards nothing"));
    }
    let unused = &report.findings[2];
    assert_eq!(unused.level, InspectLevel::Hint);
    assert!(unused.says.contains("src/removed"));
    assert_eq!(unused.at.line, Some(13));
}

#[test]
fn captures_agree_across_paths_and_values_and_never_span_a_slash() {
    let source = vec![
        Text("pkg/**/".into()),
        Capture("id".into()),
        Text(".json".into()),
    ];
    let reads = vec![
        Capture("id".into()),
        Text(".".into()),
        Capture("key".into()),
    ];
    let file = Pattern::path(&source).unwrap();
    let reads = Pattern::value(&reads).unwrap();
    for (path, text, expected) in [
        ("pkg/a.json", "a.red", Some("red")),
        ("pkg/m/n/été.json", "été.blue", Some("blue")),
        ("pkg/a.json", "b.red", None),
        ("pkg/a.json", "axred", None),
        ("pkg/a.json", "a.red/blue", None),
        ("pkg/.json", ".red", None),
    ] {
        let matched = file
            .bind(path, &Bindings::new())
            .and_then(|v| reads.bind(text, &v));
        assert_eq!(
            matched.as_ref().map(|v| v["key"].as_str()),
            expected,
            "{path} {text}"
        );
    }
}

#[test]
fn one_finding_groups_the_missing_paths_for_one_value_across_data_formats() {
    let rule = "guide:
  why: each item needs a guide
  level: fail
  instead: add a guide
  for-each: { file: 'index/*', value: module.id, reads: '<group>.<id>' }
  needs: [./<id>.md, src/<id>/, 'tests/<group>/<id>.*']
  except: [{ path: index/red.md, reason: archived }]";
    let dir = project(&[
        (
            "index/a.json",
            r#"{"module":{"id":["web.blue","web.red"]}}"#,
        ),
        ("index/b.toml", "module.id = 'app.green'"),
        ("index/c.yaml", "module: { id: web.red }"),
        ("src/blue/code", ""),
        ("src/red/code", ""),
        ("src/green", ""),
        ("tests/web/red.rs", ""),
    ]);
    let report = run(dir.path(), rule);
    assert_eq!((report.counts[0].places, report.counts[0].broken), (3, 2));
    assert!(report.unread.is_empty());
    let first = &report.findings[0];
    assert!(first.says.contains("index/blue.md, tests/web/blue.*"));
    assert!(first.says.contains("each item needs a guide"));
    assert_eq!(first.way_out, "add a guide");
    assert_eq!(first.level, InspectLevel::Fail);
    assert!(
        report.findings[1]
            .says
            .contains("index/green.md, src/green/, tests/app/green.*")
    );
}

#[test]
fn invalid_values_are_findings_but_unreadable_data_is_never_counted() {
    let rule = "guide:
  why: one guide per item
  for-each: { file: 'data/*', value: id, reads: 'item.<id>' }
  needs: [docs/<id>.md]
  except: [{ path: docs/private.md, reason: internal }]";
    let dir = project(&[
        ("data/one.json", "{}"),
        ("data/two.json", r#"{"id":[]}"#),
        ("data/three.json", r#"{"id":[1,2,"other"]}"#),
        ("data/bad.json", "{"),
        ("data/.env.dummy.json", ""),
    ]);
    let report = run(dir.path(), rule);
    assert_eq!((report.counts[0].places, report.counts[0].broken), (3, 4));
    for name in ["one", "two", "three"] {
        let path = format!("data/{name}.json");
        assert!(report.findings.iter().any(|f| {
            f.at.file == Path::new(&path) && f.says.contains("expected text or a list of texts")
        }));
    }
    assert!(
        report
            .findings
            .iter()
            .any(|f| f.says.contains("does not fit"))
    );
    assert_eq!(report.unread.len(), 2);
    assert!(report.unread.iter().all(|u| u.blocking));
    assert!(report.unread[0].reason.contains("protected"));
    assert!(report.unread[1].reason.contains("invalid JSON"));
}

#[test]
fn proposed_paths_cover_nested_folders_and_neighbours_in_the_right_parent() {
    let rules = format!(
        "{LIMITS}
layout:
  why: tidy
  folder: pkg/<id>/
  holds-only: [src/]
  except: [{{ path: pkg/<id>/old/, reason: archive }}]
guide:
  why: documented
  for-each: {{ file: 'index/<group>/list.json', value: name, reads: '<id>' }}
  needs: [./<group>-<id>.md, examples/<id>/, docs/<id>/<id>.md]
overlap:
  why: each input has a peer
  for-each: {{ file: 'data/<source>.json', value: name, reads: '<item>' }}
  needs: ['data/<item>.json']
  except: [{{ path: 'data/<source>.json', reason: inputs }}]
nested:
  why: every level
  folder: 'src/**/'
  holds-never: [b]
  except: [{{ path: src/gen/, reason: generated }}]"
    );
    let dir = tempfile::tempdir().unwrap();
    let rules = load(dir.path(), &rules);
    for (path, expected) in [
        ("apps/a/crates/b/clippy.toml", vec![("limits", None)]),
        ("elsewhere/clippy.toml", vec![]),
        ("pkg/a/old/deep/file", vec![("layout", Some("archive"))]),
        ("index/x/x-item.md", vec![("guide", None)]),
        ("index/x/y-item.md", vec![]),
        ("index/x/list.json", vec![("guide", None)]),
        ("docs/red/blue.md", vec![]),
        ("data/red.json", vec![("overlap", None)]),
        ("examples/a/new.rs", vec![("guide", None)]),
        ("src/gen/b", vec![("nested", Some("generated"))]),
        ("src/gen/a/b", vec![("nested", None)]),
    ] {
        assert_eq!(applicable(&rules, path).unwrap(), expected, "{path}");
    }
}
