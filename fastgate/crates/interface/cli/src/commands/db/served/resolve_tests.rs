use super::{build_program, names_container};
use fastgate_db::ident::Identity;
use fastgate_db::server::Spec;
use fastgate_db::{Database, template};
use fastgate_workspace::config::{Find, LoadOptions, migrate::write_test_project};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// An executable file at `path` that prints `text`: its permissions are those of this test's own
/// program, so it is one on every system.
fn tool(path: &Path, text: &str) {
    std::fs::write(path, format!("#!/bin/sh\necho {text}\n")).unwrap();
    let this = std::fs::metadata(std::env::current_exe().unwrap()).unwrap();
    std::fs::set_permissions(path, this.permissions()).unwrap();
}

fn database(root: &Path, search: String) -> Database {
    Database {
        project_id: "p".into(),
        name: "d".into(),
        project_root: root.into(),
        server: Spec {
            image: "postgres:19".into(),
            initdb_args: Vec::new(),
            settings: Vec::new(),
            container_named: false,
            shards: 1,
            max_connections: 100,
            memory: "1g".into(),
            tmpfs: "1g".into(),
        },
        schemas: vec!["s".into()],
        inputs: vec!["m.sql".into()],
        build: vec!["migrate".into(), "up".into()],
        build_env: BTreeMap::from([("PATH".to_owned(), search)]),
        build_program: None,
        env: BTreeMap::new(),
        before_rename: None,
        after_copy: None,
        before_drop: None,
        connections_per_case: 16,
        idle_stop: std::time::Duration::ZERO,
    }
}

/// The build's migration tool is the file its own search path finds, with its placeholders
/// expanded as the build expands them, so a tool in the checkout that is changed in place builds
/// a new template although a tool of the same name comes later on the path.
#[test]
fn the_build_program_is_the_file_the_build_starts() {
    let root = tempfile::tempdir().unwrap();
    let later = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("m.sql"), "one").unwrap();
    std::fs::create_dir(root.path().join("tools")).unwrap();
    let named = format!("migrate{}", std::env::consts::EXE_SUFFIX);
    let own = root.path().join("tools").join(&named);
    tool(&own, "own");
    tool(&later.path().join(&named), "later");
    let search = [PathBuf::from("{root}").join("tools"), later.path().into()];
    let search = std::env::join_paths(search).unwrap().into_string().unwrap();
    let mut db = database(root.path(), search);
    let identity = Identity::new("sha256:1", &[], &[], &[]);
    let key = |db: &mut Database| {
        db.build_program = build_program(db);
        template::key(db, &identity).unwrap()
    };
    let built = key(&mut db);
    assert_eq!(db.build_program, Some(own.clone()));
    tool(&own, "own, upgraded in place");
    assert_ne!(key(&mut db), built);
}

/// A session's private folder that comes first on the search path and holds no such tool does not
/// hide the tool. The template's key and a case's pass hold the tool, so both stay the same for
/// agents that take turns in one checkout.
#[test]
fn a_private_folder_without_the_build_program_does_not_hide_it() {
    let root = tempfile::tempdir().unwrap();
    let tools = tempfile::tempdir().unwrap();
    let own = (tools.path()).join(format!("migrate{}", std::env::consts::EXE_SUFFIX));
    tool(&own, "own");
    let private = tools.path().join(".cswap").join("bin");
    std::fs::create_dir_all(&private).unwrap();
    let found = |search: &[&Path]| {
        let search = std::env::join_paths(search).unwrap().into_string().unwrap();
        build_program(&database(root.path(), search))
    };
    assert_eq!(found(&[tools.path()]), Some(own.clone()));
    assert_eq!(found(&[&private, tools.path()]), Some(own));
}

/// Wherever a table names its server's container, something joins the server there, so the broker
/// keeps PostgreSQL on its own port inside it.
#[test]
fn a_table_names_its_servers_container_in_any_value() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("fastgate.toml");
    let names = |build: &str, line: &str| {
        let table = format!(
            "[boundary.all]\npaths = ['**']\n[database.d]\nimage = 'postgres:19'\nschemas = ['s']\ninputs = ['*.sql']\nbuild-template = ['{build}']\n{line}\n"
        );
        write_test_project(&file, &table).unwrap();
        let project = LoadOptions::files_only(Find::File(file.clone()));
        let loaded = fastgate_workspace::config::load(&project).unwrap();
        names_container(&loaded.project.database["d"].value)
    };
    for quiet in [
        "description = 'Its container is {container}.'",
        "env = { APP_URL = '{url}' }",
        "after-copy = { command = ['sh', 'seed.sh'] }",
    ] {
        assert!(!names("migrate", quiet), "{quiet}");
    }
    assert!(names("{container}", ""));
    for named in [
        "env = { APP_URL = '{url}', SERVER = '{container}' }",
        "build-env = { SERVER = 'container:{container}' }",
        "before-rename = { command = ['sh', '{container}'] }",
        "after-copy = { command = ['sh', '{container}'] }",
        "before-drop = { command = ['sh', '{container}'] }",
    ] {
        assert!(names("migrate", named), "{named}");
    }
}
