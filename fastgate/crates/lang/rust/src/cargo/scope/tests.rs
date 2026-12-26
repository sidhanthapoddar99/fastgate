use super::{automatic_scope, service_path};
use fastgate_workspace::config::{Find, LoadOptions, load};
use fastgate_workspace::select::{Changes, select};
use std::fs;

#[test]
fn a_rust_target_with_a_recipe_has_no_automatic_scope() {
    let dir = tempfile::tempdir().expect("tempdir");
    let write = |rel: &str, text: &str| {
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    };
    write(
        "Cargo.toml",
        "[package]\nname = 'demo'\nversion = '0.1.0'\nedition = '2024'\n",
    );
    write("src/lib.rs", "");
    write(".fastgate/fastgate.yaml", "");
    write(".fastgate/recipes/gen.yaml", "run: ['true']\nreads: []\n");
    write(
        ".fastgate/boundaries/rust.yaml",
        "paths: ['**']\nlanguage: rust\nlint: false\nformat: false\ntypecheck: false\n\
         test:\n  stepped: { recipes: [gen] }\n  plain: {}\n",
    );
    let loaded =
        load(&LoadOptions::files_only(Find::Upward(dir.path().into()))).expect("config loads");
    let stepped = &loaded.config.runs["rust.stepped"];
    let plain = &loaded.config.runs["rust.plain"];
    assert!(automatic_scope(&loaded.config, "rust.stepped", stepped).is_none());
    assert!(automatic_scope(&loaded.config, "rust.plain", plain).is_some());
}

#[test]
fn service_path_detects_depended_reads_and_command_named_scripts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let write = |path: &str, text: &str| {
        let full = root.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, text).unwrap();
    };
    write(".fastgate/fastgate.yaml", "");
    write(
        ".fastgate/resources/database.yaml",
        "services:\n  server:\n    run: [sh, scripts/pg.sh]\n    reads: [db/init.sql]\n    \
         cleanup: ['true']\n  copy:\n    depends-on: [server]\n    run: ['true']\n    \
         reads: []\n    cleanup: ['true']\n",
    );
    write(
        ".fastgate/boundaries/api.yaml",
        "paths: ['api/**']\nresources: [database.copy]\nlanguage: rust\ntest:\n  unit:\n    \
         packages: [api]\n",
    );
    write("Cargo.toml", "[workspace]\nmembers = ['api']\n");
    write(
        "api/Cargo.toml",
        "[package]\nname = 'api'\nversion = '0.1.0'\nedition = '2021'\n",
    );
    write("api/src/lib.rs", "");
    write("db/init.sql", "select 1;\n");
    write("scripts/pg.sh", "exit 0\n");

    let loaded = load(&LoadOptions::files_only(Find::Upward(root.into()))).unwrap();
    let plan_for = |path: &str| {
        let changes = Changes {
            paths: vec![path.into()],
            ..Changes::default()
        };
        select(&loaded.compiled, &changes).unwrap()
    };
    for changed in ["db/init.sql", "scripts/pg.sh"] {
        let planned = plan_for(changed);
        assert_eq!(
            service_path(&loaded, &planned, "api.unit").as_deref(),
            Some(changed),
            "{changed}"
        );
    }
    let planned = plan_for("api/src/lib.rs");
    assert_eq!(service_path(&loaded, &planned, "api.unit"), None);
}
