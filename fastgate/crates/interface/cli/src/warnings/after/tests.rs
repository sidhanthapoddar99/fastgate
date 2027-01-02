//! What the end of a run or a gate says of warnings.

use super::*;
use crate::runview::costs::sample_command;
use crate::warnings::{Choice, Named, set};
use fastgate_analytics::insights::track::Status;
use fastgate_diag::codes::config;
use fastgate_store::{Located, Source as From};
use std::path::Path;

struct World {
    home: Home,
    project: ProjectId,
    place: Place,
}

fn world(dir: &Path) -> World {
    let located = Located {
        path: dir.join("home"),
        source: From::Variable,
    };
    let root = dir.join("work");
    std::fs::create_dir_all(root.join(".fastgate")).expect("a project");
    let home = Home::open(&located).expect("a home");
    let project = ProjectId::explicit("demo").expect("an id");
    World {
        place: Place {
            store: Some((home.clone(), project.clone())),
            root,
        },
        home,
        project,
    }
}

/// A diagnostic of a document, about one folder.
fn outside(folder: &str, files: u64) -> Value {
    let warning = Diagnostic::warning(
        &config::OUTSIDE_BOUNDARIES,
        format!("`{folder}` is outside"),
    )
    .about(folder)
    .costs(Cost::Files(files));
    json!(crate::frame::render::json(&warning))
}

fn document(diagnostics: &[Value]) -> Value {
    json!({ "diagnostics": diagnostics })
}

fn subjects(doc: &Value) -> Vec<&str> {
    let warnings = doc["warnings"].as_array().expect("a list");
    let named = warnings.iter().map(|one| one["subject"].as_str());
    named.map(|subject| subject.expect("a subject")).collect()
}

#[test]
fn a_command_says_each_of_its_warnings_once_with_its_id() {
    let mut doc = document(&[outside("b", 1), outside("a", 1), outside("a", 3)]);
    let rows = doc["diagnostics"].as_array_mut().expect("a list");
    rows.extend([outside("a", 2), outside("c", 1)]);
    let error = json!({"code": "FG2002", "severity": "error", "cause": "no"});
    doc["diagnostics"]
        .as_array_mut()
        .expect("a list")
        .push(error);
    let warned = after(&mut doc, None, None);
    assert_eq!(subjects(&doc), ["a", "b", "c"]);
    let first = &doc["warnings"][0];
    assert_eq!(first["cost"], json!({"files": 3}), "the largest one");
    assert_eq!(first["level"], "warning");
    assert_eq!(first["id"], track::id(&warned.held[0].key));
    assert_eq!(doc["warnings_ignored"], 0);
}

#[test]
fn what_the_projects_file_ignores_is_counted_and_shows_no_more() {
    let dir = tempfile::tempdir().expect("a folder");
    let world = world(dir.path());
    let place = &world.place;
    let warned = after(&mut document(&[outside("a", 1)]), Some(place), None);
    let choice = Choice {
        status: Status::Ignored,
        reason: Some("generated"),
    };
    let of = (&world.home, &world.project, Some(place.root.as_path()));
    set(of, Named::Key(&warned.held[0].key), choice).expect("ignored");
    let mut doc = document(&[outside("a", 1), outside("b", 1)]);
    after(&mut doc, Some(place), None);
    assert_eq!(subjects(&doc), ["b"]);
    assert_eq!(doc["warnings_ignored"], 1);
    assert_eq!(doc["diagnostics"][0]["ignored"], true);
    assert!(doc["diagnostics"][1]["ignored"].is_null());
}

#[test]
fn a_list_that_cannot_be_read_ignores_nothing_and_is_a_warning() {
    let dir = tempfile::tempdir().expect("a folder");
    let world = world(dir.path());
    let place = &world.place;
    std::fs::write(place.root.join(IGNORED), "- no list of ours\n").expect("a file");
    let mut doc = document(&[outside("a", 1)]);
    after(&mut doc, Some(place), None);
    assert_eq!(subjects(&doc), [IGNORED, "a"]);
}

/// Keeps what a run found, as the end of that run does.
fn keep(home: &Home, command: &Command, warned: &Warned) {
    let mut store = fastgate_analytics::Store::open(home).expect("a store");
    let ended = fastgate_analytics::commands::Ended {
        command: Some(command),
        warned: Some(warned),
        ..Default::default()
    };
    fastgate_analytics::commands::record_ended(&mut store, ended).expect("kept");
}

fn held(subject: &str, kind: &str, code: &str, check: Option<&str>) -> Held {
    Held {
        key: track::key_of(code, kind, check.unwrap_or_default(), None),
        told: Some(Told {
            check: check.map(str::to_owned),
            subject: subject.to_owned(),
            cause: "It was so.".into(),
            ..Told::default()
        }),
    }
}

#[test]
fn a_warning_of_a_check_holds_until_that_check_runs_again() {
    let dir = tempfile::tempdir().expect("a folder");
    let world = world(dir.path());
    let place = &world.place;
    let now = i64::try_from(now_ms()).expect("a time");
    let mut command = sample_command(1_000);
    command.project = world.project.as_str().to_owned();
    command.started_ms = now - 60_000;
    let warned = Warned {
        held: vec![held(
            "api",
            WARNING,
            config::OUTSIDE_BOUNDARIES.id,
            Some("api"),
        )],
        ran: ["api".to_owned()].into(),
        ..Warned::default()
    };
    keep(&world.home, &command, &warned);
    let mut doc = document(&[]);
    // It starts `web.tests` alone.
    command.started_ms = now;
    after(&mut doc, Some(place), Some(&command));
    assert_eq!(subjects(&doc), ["api"]);
    command.targets[0].target = "api".into();
    after(&mut doc, Some(place), Some(&command));
    assert!(subjects(&doc).is_empty(), "it ran and gave none: {doc}");
}

#[test]
fn a_run_that_built_in_ram_ends_the_findings_about_the_budget() {
    let dir = tempfile::tempdir().expect("a folder");
    let world = world(dir.path());
    let place = &world.place;
    let now = i64::try_from(now_ms()).expect("a time");
    let mut command = sample_command(1_000);
    command.project = world.project.as_str().to_owned();
    command.started_ms = now - 60_000;
    let code = run::RAM_BUDGET_UNUSED.id;
    let warned = Warned {
        held: vec![held("this computer", track::FINDING, code, None)],
        ..Warned::default()
    };
    keep(&world.home, &command, &warned);
    command.started_ms = now;
    let mut doc = document(&[]);
    after(&mut doc, Some(place), Some(&command));
    assert_eq!(subjects(&doc), ["this computer"]);
    let target = &mut command.targets[0];
    target.placement = Some(("ram".into(), None));
    let built = Some(Duration::from_secs(1));
    target.phases.as_mut().expect("its phases").build = built;
    let warned = after(&mut doc, Some(place), Some(&command));
    assert!(subjects(&doc).is_empty(), "{doc}");
    assert_eq!(warned.ended.len(), 2);
}
