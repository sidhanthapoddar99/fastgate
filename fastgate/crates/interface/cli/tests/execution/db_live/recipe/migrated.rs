//! A project's database as `config migrate --databases` shows it does what the broker does: the
//! same hooks run in the same order, with the same arguments and variables.

use super::super::{database_sample, docker_host};
use super::*;
use crate::common::{commit, git, stdout};

/// What a hook or a test sees, a line for each call.
const NOTE: &str = r#"phase=$1; shift
echo "$phase [$*] url=$DATABASE_URL app=$APP_URL db=$FASTGATE_DB_URL all=$FASTGATE_DB_URLS base=$FASTGATE_DB_BASE_URL name=$FASTGATE_DB_NAME schemas=$FASTGATE_DB_SCHEMAS case=$FASTGATE_DB_CASE owner=${FASTGATE_DB_WRAPPER_PID:+set}${FASTGATE_DB_WRAPPER_BIRTH:+set}" >> "NOTES"
"#;

/// The broker's server can be on the machine's own network, where it publishes no port and its label
/// names it. Inside the container, an address with no port is the server's on either network.
const BUILD: &str = r#"port=${FASTGATE_DB_URL##*127.0.0.1:}; port=${port%%/*}
inside=$(echo "$FASTGATE_DB_URL" | sed 's/@127.0.0.1:[0-9]*/@127.0.0.1/')
server=$(docker ps -q --filter "publish=$port")
docker exec "${server:-$(docker ps -q --filter "label=fastgate.db.port=$port")}" psql -Xq "$inside" -c "CREATE TABLE $TABLE (id int)"
"#;

const HOOKS: &str = r#"[database.d]
image = "postgres:19.0-alpine"
schemas = ["app_a", "app_b", "app_c"]
inputs = ["build.sh"]
build-template = ["sh", "build.sh"]
build-env = { TABLE = "orders" }
env = { APP_URL = "{url:1}" }

[database.d.before-rename]
expand = "schema"
command = ["sh", "note.sh", "before-rename", "{schema}", "{database}"]

[database.d.after-copy]
command = ["sh", "note.sh", "after-copy", "{ literal }"]
cases = ["storage::*", "cases/one*", "whole"]

[database.d.before-drop]
expand = "copy"
command = ["sh", "note.sh", "before-drop", "{schema}"]
cases = ["*two*", "whole"]
"#;

const TARGETS: &str = r#"paths = ["**"]

[target.files]
runner = "command"
database = "d"
parallel = true
per-file = { files = ["cases/*.txt"], command = ["sh", "note.sh", "test", "{file}"] }

[target.native]
runner = "rust"
lib = true
database = "d"
parallel = true

[target.whole]
runner = "command"
database = "d"
command = ["sh", "note.sh", "test", "whole"]
"#;

const SOURCE: &str = r#"#[cfg(test)]
fn note(case: &str) {
    let ran = std::process::Command::new("sh").args(["note.sh", "test", case]).status();
    assert!(ran.unwrap().success());
}
mod storage {
    #[test] fn one() { super::note("storage::one") }
    #[test] fn two() { super::note("storage::two") }
}
mod http {
    #[test] fn list() { super::note("http::list") }
}
"#;

/// What each copy saw, in order, with its random parts named by where they first came up. Only the
/// broker gives its own names to the test too, and nothing documents them there.
fn by_copy(notes: &str, root: &Path) -> Vec<Vec<String>> {
    let random = regex::Regex::new(
        r"(?x) (?P<login>//)(?:fgc_|copy_)[^:]+:[0-9a-f]+@127\.0\.0\.1:\d+/
        | (?P<name>(?:fgc_|copy_)[0-9A-Za-z_-]+) | (?P<schema>test_[0-9a-f]{32})",
    )
    .unwrap();
    let database = regex::Regex::new(r" url=\S+@127\.0\.0\.1:\d+/([0-9A-Za-z_-]+)").unwrap();
    let mut copies: BTreeMap<String, (Vec<String>, Vec<String>)> = BTreeMap::new();
    for line in notes.lines() {
        let copy = database.captures(line).expect(line)[1].to_owned();
        let (schemas, lines) = copies.entry(copy).or_default();
        let plain = random.replace_all(line, |found: &regex::Captures<'_>| {
            if found.name("login").is_some() {
                return "//LOGIN/".to_owned();
            }
            let Some(schema) = found.name("schema") else {
                return "COPY".to_owned();
            };
            let held = schemas.iter().position(|held| held == schema.as_str());
            let at = held.unwrap_or_else(|| {
                schemas.push(schema.as_str().to_owned());
                schemas.len() - 1
            });
            format!("SCHEMA{at}")
        });
        let plain = plain.replace(&format!("{}/", root.display()), "");
        lines.push(match plain.starts_with("test ") {
            true => plain.split(" db=").next().unwrap().to_owned(),
            false => plain,
        });
    }
    let mut copies: Vec<_> = copies.into_values().map(|(_, lines)| lines).collect();
    copies.sort();
    copies
}

#[test]
fn a_migrated_database_runs_the_same_hooks_as_the_broker() {
    let (sample, _fixture) = database_sample();
    let root = sample.dir.path();
    let notes = sample.home.path().join("notes");
    let manifest = "[package]\nname = 'migrated'\nversion = '0.1.0'\nedition = '2024'\n";
    for (name, text) in [
        ("fastgate.toml", HOOKS),
        (
            "note.sh",
            &NOTE.replace("NOTES", &notes.display().to_string()),
        ),
        ("build.sh", BUILD),
        ("cases/one.txt", ""),
        ("cases/two.txt", ""),
        ("Cargo.toml", manifest),
        ("src/lib.rs", SOURCE),
        (".gitignore", "/target\n"),
        (".fastignore", "/target/\n"),
        (".fastgate/boundaries/all.toml", TARGETS),
    ] {
        sample.write(name, text);
    }
    crate::common::fixture::lock(root, "migrated");
    commit(root, "a database with hooks");
    let host = docker_host();
    let fastgate = |args: &[&str]| {
        let mut command = sample.kept_command();
        // Beside its servers the run still needs the memory of one compiler job.
        command.env("FG_TEST_COLD_MEMORY_MIB", "2048");
        let ran = command.env("DOCKER_HOST", &host).args(args).output();
        let ran = ran.unwrap();
        let errors = String::from_utf8_lossy(&ran.stderr);
        assert!(ran.status.success(), "{args:?}: {}{errors}", stdout(&ran));
    };
    let seen = || {
        fastgate(&["run", "files", "native", "whole"]);
        let text = std::fs::read_to_string(&notes).unwrap();
        std::fs::remove_file(&notes).unwrap();
        by_copy(&text, root)
    };
    let by_broker = seen();

    let (preview, out) = sample.json(&["config", "migrate", "--databases"]);
    assert!(out.status.success(), "{preview:#}");
    assert!(
        !root.join(".fastgate/resources").exists(),
        "a preview writes nothing"
    );
    let mut patch = String::new();
    for file in preview["files"].as_array().unwrap() {
        assert_eq!(file["written"], false);
        patch += file["diff"].as_str().unwrap();
        patch += if patch.ends_with('\n') { "" } else { "\n" };
    }
    // The release that reads these files for the first time is not this build's version yet.
    let patch = patch
        .replace("'0.5.0'", "'0.4.2'")
        .replace("\"0.5.0\"", "\"0.4.2\"")
        .replace("\"0.5.2\"", "\"0.4.2\"")
        .replace("'0.5.2'", "'0.4.2'");
    let saved = sample.home.path().join("patch");
    std::fs::write(&saved, patch).unwrap();
    git(root, &["apply", saved.to_str().unwrap()]);
    commit(root, "the converted project");
    let by_recipe = seen();
    fastgate(&["resources", "gc"]);

    assert_eq!(by_recipe, by_broker);
    // Three schemas are named for each of the six tests, and `cases` picks the other hooks.
    let hooks = |phase: &str| {
        let lines = by_broker.iter().flatten();
        lines.filter(|line| line.starts_with(phase)).count()
    };
    let ran = ["before-rename ", "after-copy ", "test ", "before-drop "].map(hooks);
    assert_eq!((by_broker.len(), ran), (6, [18, 4, 6, 3]), "{by_broker:#?}");
}
