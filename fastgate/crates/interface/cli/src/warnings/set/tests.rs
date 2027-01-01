//! Where an entry stands, and where that is kept.

use super::*;
use fastgate_analytics::insights::track::{FINDING, WARNING, key_of};
use fastgate_store::{Located, Source};
use std::path::PathBuf;

const OUTSIDE: &str = "FG2044";

struct World {
    dir: tempfile::TempDir,
    home: Home,
    project: ProjectId,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        let located = Located {
            path: dir.path().join("home"),
            source: Source::Variable,
        };
        Self {
            home: Home::open(&located).expect("a home"),
            project: ProjectId::explicit("demo").expect("an id"),
            dir,
        }
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("work")
    }

    fn set(
        &self,
        named: Named<'_>,
        status: Status,
        reason: Option<&str>,
    ) -> Result<Tracked, String> {
        std::fs::create_dir_all(self.root().join(".fastgate")).expect("a project");
        let root = self.root();
        let place = (&self.home, &self.project, Some(root.as_path()));
        set(place, named, Choice { status, reason }).map_err(|fault| fault.cause)
    }

    /// The project's list, or `None` without one.
    fn file(&self) -> Option<String> {
        std::fs::read_to_string(self.root().join(IGNORED)).ok()
    }
}

#[test]
fn an_ignored_warning_stands_in_the_projects_file_and_goes_from_it_again() {
    let world = World::new();
    let key = key_of(OUTSIDE, WARNING, "", Some("tools"));
    let reason = Some("scripts nobody tests");
    let now = world.set(Named::Key(&key), Status::Ignored, reason);
    let now = now.expect("ignored");
    assert!(now.is_ignored());
    let file = world.file().expect("a file");
    for says in [&now.id, OUTSIDE, "scripts nobody tests"] {
        assert!(file.contains(says), "{file}");
    }
    let back = world.set(Named::Id(&now.id), Status::NotStarted, None);
    assert!(!back.expect("open").is_ignored());
    assert_eq!(world.file(), None, "an empty list leaves no file");
}

#[test]
fn what_is_about_this_computer_is_kept_in_the_home() {
    let world = World::new();
    let key = key_of(codes::run::RAM_BUDGET_UNUSED.id, FINDING, "", None);
    let now = world.set(Named::Key(&key), Status::Ignored, Some("a small computer"));
    assert!(now.expect("ignored").is_ignored());
    assert_eq!(world.file(), None);
}

#[test]
fn a_code_ignores_its_kind_and_one_of_them_names_the_way_back() {
    let world = World::new();
    world
        .set(Named::Code(OUTSIDE), Status::Ignored, Some("known"))
        .expect("the kind");
    let key = key_of(OUTSIDE, WARNING, "", Some("tools"));
    let one = world.set(Named::Key(&key), Status::NotStarted, None);
    assert!(
        one.expect_err("its kind is ignored")
            .contains("every FG2044")
    );
    let fixed = world.set(Named::Code(OUTSIDE), Status::Fixed, None);
    assert!(fixed.is_err(), "a kind is ignored or not");
    let kind = world.set(Named::Code(OUTSIDE), Status::NotStarted, None);
    assert!(!kind.expect("open").is_ignored());
    assert_eq!(world.file(), None);
}

#[test]
fn nobody_ignores_without_a_reason_or_what_makes_a_result_doubtful() {
    let world = World::new();
    let silent = world.set(Named::Code(OUTSIDE), Status::Ignored, Some("  "));
    assert!(silent.expect_err("no reason").contains("needs a reason"));
    let code = codes::run::NOT_RUN.id;
    let doubtful = world.set(Named::Code(code), Status::Ignored, Some("known"));
    assert!(doubtful.expect_err("always shown").contains("always shown"));
    let reason = world.set(Named::Code(OUTSIDE), Status::NotStarted, Some("why"));
    assert!(reason.is_err(), "only `ignored` takes a reason");
    let unknown = world.set(Named::Code("FG0000"), Status::Ignored, Some("known"));
    assert!(unknown.expect_err("no such code").contains("FG0000"));
    let unknown = world.set(Named::Id("00000000"), Status::Ignored, Some("known"));
    assert!(unknown.expect_err("no such id").contains("00000000"));
    assert_eq!(world.file(), None);
}
