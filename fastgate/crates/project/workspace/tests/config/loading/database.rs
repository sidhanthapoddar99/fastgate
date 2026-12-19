//! A target's test database selects it: a change to a path that builds or serves the database
//! selects every target that names it, wherever the path lies and whoever owns it.

use crate::config::common::*;
use fastgate_workspace::config::Loaded;
use fastgate_workspace::select::{Changes, Why, select};

/// A narrow lane for the target with the database, and another lane, of an unrelated target,
/// that owns the database's files. `hooks` are added to the database's table.
fn project(hooks: &str) -> String {
    format!(
        "[boundary.lane-api]\npaths = ['api/**']\n\
         [boundary.lane-store]\npaths = ['db/**', 'scripts/**', 'tools/**']\n\
         [target.api]\nboundary = 'lane-api'\nrunner = 'rust'\ndatabase = 'd'\n\
         [target.store]\nboundary = 'lane-store'\nrunner = 'command'\ncommand = ['true']\n\
         [database.d]\nimage = 'postgres:19.0-alpine'\nschemas = ['test_d']\n\
         inputs = ['db/migrations/*.sql', 'db/seed.sql', 'db/**.sql']\n\
         build-template = ['sh', './scripts/build.sh', '--flag']\n{hooks}"
    )
}

const HOOKS: &str = "after-copy = { command = ['sh', 'scripts/hooks/after.sh'] }\n\
     before-drop = { command = ['sh', 'scripts/x/../hooks/drop.sh', '../outside.sh'] }\n\
     before-rename = { command = ['sh', 'scripts/[odd].sh', 'scripts/load$seed.sh'] }\n";

fn load(text: &str) -> Loaded {
    Setup::new(&[("fastgate.toml", text), ("Cargo.toml", "")], &[])
        .load(&[], &[])
        .expect("loads")
}

/// The project with `text` as its config, where `{root}` stands for the checkout's own path.
fn load_rooted(text: &str) -> Loaded {
    let setup = Setup::new(&[("Cargo.toml", "")], &[]);
    let root = setup.project.path().canonicalize().expect("the root");
    let text = text.replace("{root}", root.to_str().expect("a UTF-8 root"));
    write(setup.project.path(), &[("fastgate.toml", &text)]);
    setup.load(&[], &[]).expect("loads")
}

/// The targets that a change of `paths` selects, which hold added and deleted paths alike.
fn selected(loaded: &Loaded, paths: &[&str]) -> Vec<String> {
    let changes = Changes {
        paths: paths.iter().map(|path| (*path).to_owned()).collect(),
        ..Changes::default()
    };
    let plan = select(&loaded.compiled, &changes).expect("selection succeeds");
    plan.run_names().map(str::to_owned).collect()
}

#[test]
fn a_path_that_builds_or_serves_the_database_selects_its_target() {
    let loaded = load(&project(HOOKS));
    let both = ["api", "store"];
    for path in [
        "db/seed.sql",
        "db/migrations/0002_added.sql",
        "db/migrations/0001_deleted.sql",
        "scripts/build.sh",
        "scripts/hooks/after.sh",
        "scripts/hooks/drop.sh",
        "scripts/[odd].sh",
    ] {
        assert_eq!(selected(&loaded, &[path]), both, "{path}");
    }
    for path in [
        "scripts/other.sh",
        "db/migrations/nested/0003.sql",
        "scripts/o.sh",
    ] {
        assert_eq!(selected(&loaded, &[path]), ["store"], "{path}");
    }
}

/// The broker hashes `db/**.sql` as the files directly under `db/`, and a hook's argument
/// reaches its program as written, `$` and all, so selection holds both as the broker does.
#[test]
fn an_input_glob_and_a_command_word_select_as_the_broker_reads_them() {
    let loaded = load(&project(HOOKS));
    for path in ["db/002.sql", "scripts/load$seed.sh"] {
        assert_eq!(selected(&loaded, &[path]), ["api", "store"], "{path}");
    }
    // A move into the glob and a move out of it each have one end that matches.
    let moves = [
        ("scripts/002.sql", "db/002.sql"),
        ("db/002.sql", "scripts/002.sql"),
    ];
    for (from, to) in moves {
        assert_eq!(selected(&loaded, &[from, to]), ["api", "store"], "{from}");
    }
}

/// A hook or a build that names its script by the checkout's own absolute path hashes that
/// script, so the script's project path selects the target. A sibling folder whose name starts
/// with the checkout's is outside it.
#[test]
fn an_absolute_path_under_the_checkout_selects_as_its_project_path() {
    let text = project("").replace(
        "build-template = ['sh', './scripts/build.sh', '--flag']",
        "build-template = ['{root}/tools/build.sh']\n\
         after-copy = { command = ['sh', '{root}/tools/seed.sh', '{root}-other/tools/x.sh'] }",
    );
    let loaded = load_rooted(&text);
    for path in ["tools/build.sh", "tools/seed.sh"] {
        assert_eq!(selected(&loaded, &[path]), ["api", "store"], "{path}");
    }
    assert_eq!(selected(&loaded, &["tools/x.sh"]), ["store"]);
}

#[test]
fn the_reason_names_the_database_the_glob_and_its_key() {
    let loaded = load(&project(HOOKS));
    let changes = Changes {
        paths: vec!["db/seed.sql".into()],
        ..Changes::default()
    };
    let plan = select(&loaded.compiled, &changes).expect("selection succeeds");
    let api = plan.run.iter().find(|t| t.name == "api").expect("api runs");
    let [reason] = api.reasons.as_slice() else {
        panic!("one reason: {:?}", api.reasons);
    };
    let Why::Database { database, pattern } = &reason.why else {
        panic!("a database path: {reason:?}");
    };
    assert_eq!(database, "d");
    assert_eq!(pattern.glob, "db/seed.sql");
    assert_eq!(pattern.source.key.as_deref(), Some("database.d.inputs"));
    let hook = loaded
        .compiled
        .database_read("api", "scripts/hooks/after.sh")
        .expect("the hook's script");
    assert_eq!(
        hook.source.key.as_deref(),
        Some("database.d.after-copy.command")
    );
}

#[test]
fn a_target_without_a_database_has_no_database_paths() {
    let loaded = load(&project(""));
    let model = loaded.compiled.model();
    assert_eq!(model.targets["store"].database, None);
    assert_eq!(model.targets["api"].database.as_deref(), Some("d"));
    let paths = &model.databases["d"];
    let globs: Vec<_> = paths.globs.iter().map(|p| p.glob.as_str()).collect();
    assert_eq!(globs, ["db/migrations/*.sql", "db/seed.sql", "db/**.sql"]);
    let files: Vec<_> = paths.files.iter().map(|p| p.glob.as_str()).collect();
    assert_eq!(files, ["sh", "scripts/build.sh", "--flag"]);
    assert_eq!(loaded.compiled.database_read("store", "db/seed.sql"), None);
    // Without the database the narrow lane holds the target to its own files.
    let text = project("").replace("database = 'd'\n", "");
    assert_eq!(selected(&load(&text), &["db/seed.sql"]), ["store"]);
}
