use super::*;
use fastgate_db::server::keep_version;
use fastgate_workspace::config::{Find, LoadOptions, load, migrate};

const CONFIG: &str = r#"
[boundary.all]
paths = ["**"]
[target.api]
boundary = "all"
runner = "command"
command = ["true"]
database = "app"
[target.jobs]
boundary = "all"
runner = "command"
command = ["true"]
database = "other"
[target.plain]
boundary = "all"
runner = "command"
command = ["true"]
[database.app]
image = "postgres:18-alpine"
schemas = ["test_app"]
inputs = ["m.sql"]
build-template = ["true"]
[database.other]
image = "postgres:18"
schemas = ["test_other"]
inputs = ["m.sql"]
build-template = ["true"]
"#;

/// The image's name and its servers' own words. A target whose image never started here is not
/// guessed at, and a new image in the config is another one at once.
#[test]
fn a_target_is_known_by_the_words_of_its_images_last_server() {
    let dir = tempfile::tempdir().unwrap();
    let home = Home::fixture(dir.path());
    let known = |config: &str| {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("fastgate.toml");
        migrate::write_test_project(&file, config).unwrap();
        let loaded = load(&LoadOptions::files_only(Find::File(file))).unwrap();
        let known = known_databases(&home, &loaded).into_iter();
        known
            .map(|one| [one.target, one.image, one.version])
            .collect::<Vec<_>>()
    };
    assert!(known(CONFIG).is_empty());

    let db = home.path(Area::Db);
    keep_version(&db, "postgres:18-alpine", "an older server");
    keep_version(&db, "postgres:18-alpine", "PostgreSQL 18.7 on musl");
    let api = ["api", "postgres:18-alpine", "PostgreSQL 18.7 on musl"];
    assert_eq!(known(CONFIG), [api]);
    let moved = CONFIG.replace("postgres:18-alpine", "postgres:18.7");
    assert!(known(&moved).is_empty());
}
