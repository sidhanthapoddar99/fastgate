//! A project's database as `config migrate --databases` shows it does what the broker does: the
//! same hooks run in the same order, with the same arguments and variables.

use super::super::{database_sample, docker_host};
use super::*;
use crate::common::{commit, stdout};

/// What a hook or a test sees, a line for each call.
const NOTE: &str = r#"phase=$1; shift
echo "$phase [$*] url=$DATABASE_URL app=$APP_URL db=$FASTGATE_DB_URL all=$FASTGATE_DB_URLS base=$FASTGATE_DB_BASE_URL name=$FASTGATE_DB_NAME schemas=$FASTGATE_DB_SCHEMAS case=$FASTGATE_DB_CASE owner=${FASTGATE_DB_WRAPPER_PID:+set}${FASTGATE_DB_WRAPPER_BIRTH:+set}" >> "${NOTES:-/dev/null}"
"#;

const BUILD: &str = r#"port=${FASTGATE_DB_URL##*127.0.0.1:}; port=${port%%/*}
inside=$(echo "$FASTGATE_DB_URL" | sed 's/@127.0.0.1:[0-9]*/@127.0.0.1:5432/')
docker exec "$(docker ps -q --filter "publish=$port")" psql -Xq "$inside" -c "CREATE TABLE $TABLE (id int)"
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
cases = ["other", "cases/*"]

[database.d.before-drop]
expand = "copy"
command = ["sh", "note.sh", "before-drop", "{schema}"]
"#;

/// The words of a flow list, as the converter writes them, with the doubled braces undone.
fn words(list: &str) -> Vec<String> {
    let mut rest = list;
    let mut out = Vec::new();
    while !rest.is_empty() {
        let mut quoted = serde_json::Deserializer::from_str(rest).into_iter::<String>();
        let (word, used) = match rest.starts_with('"') {
            true => (quoted.next().unwrap().unwrap(), quoted.byte_offset()),
            false => {
                let end = rest.find(", ").unwrap_or(rest.len());
                (rest[..end].to_owned(), end)
            }
        };
        out.push(word.replace("{{", "{").replace("}}", "}"));
        rest = rest[used..].trim_start_matches(", ");
    }
    out
}

/// One step: the helper's words and the step's variables.
type Step = (Vec<String>, Vec<(String, String)>);

/// The steps of one phase.
fn steps(file: &str, phase: &str) -> Vec<Step> {
    let lines = file.lines().skip_while(|line| *line != format!("{phase}:"));
    let lines = lines.skip(1).take_while(|line| line.starts_with(' '));
    let mut out: Vec<Step> = Vec::new();
    for line in lines {
        if let Some(run) = line.strip_prefix("  - run: [") {
            let words = words(run.strip_suffix(']').unwrap());
            assert_eq!(
                words[..2],
                ["sh", ".fastgate/resources/scripts/postgres.sh"]
            );
            out.push((words[2..].to_vec(), Vec::new()));
        } else if let Some(env) = line.strip_prefix("    env: { ") {
            for pair in env.strip_suffix(" }").unwrap().split("\", ") {
                let (key, value) = pair.split_once(": ").unwrap();
                let value = value.trim_matches('"').to_owned();
                out.last_mut().unwrap().1.push((key.to_owned(), value));
            }
        }
    }
    out
}

/// The notes with the random parts named by where they first came up.
fn plain(notes: &str) -> String {
    let random = regex::Regex::new(
        r"(?x) (?P<login>//)(?:fgc_|copy_)[^:]+:[0-9a-f]+@127\.0\.0\.1:\d+/
        | (?P<name>(?:fgc_|copy_)[0-9A-Za-z_-]+) | (?P<schema>test_[0-9a-f]{32})",
    )
    .unwrap();
    let mut schemas: Vec<String> = Vec::new();
    let plain = random.replace_all(notes, |found: &regex::Captures<'_>| {
        if found.name("login").is_some() {
            return "//LOGIN/".to_owned();
        }
        let Some(schema) = found.name("schema") else {
            return "COPY".to_owned();
        };
        let schema = schema.as_str().to_owned();
        let at = schemas.iter().position(|held| *held == schema);
        let at = at.unwrap_or_else(|| {
            schemas.push(schema);
            schemas.len() - 1
        });
        format!("SCHEMA{at}")
    });
    plain.into_owned()
}

#[test]
fn a_migrated_database_runs_the_same_hooks_as_the_broker() {
    let (sample, _fixture) = database_sample();
    let root = sample.dir.path();
    let notes = root.join("home-notes");
    let target = "paths = [\"**\"]\n\n[target.files]\nrunner = \"command\"\ndatabase = \"d\"\n\
        cache-inputs = \"never\"\n\
        per-file = { files = [\"cases/*.txt\"], command = [\"sh\", \"note.sh\", \"test\", \"{file}\"] }\n";
    let files = [
        ("fastgate.toml", HOOKS),
        ("note.sh", NOTE),
        ("build.sh", BUILD),
        ("cases/one.txt", ""),
        (".gitignore", "/home-notes\n"),
        (".fastgate/boundaries/all.toml", target),
    ];
    for (name, text) in files {
        sample.write(name, text);
    }
    commit(root, "a database with hooks");
    let host = docker_host();
    let mut broker = sample.kept_command();
    broker.env("DOCKER_HOST", &host).env("NOTES", &notes);
    let ran = broker.args(["run", "files"]).output().unwrap();
    assert!(ran.status.success(), "{}", stdout(&ran));
    let by_broker = std::fs::read_to_string(&notes).unwrap();
    std::fs::remove_file(&notes).unwrap();

    let (preview, out) = sample.json(&["config", "migrate", "--databases"]);
    assert!(out.status.success(), "{preview:#}");
    let shown = |path: &str| {
        let files = preview["files"].as_array().unwrap();
        let file = files.iter().find(|file| {
            assert_eq!(file["written"], false);
            file["path"].as_str().unwrap().ends_with(path)
        });
        let diff = file.unwrap()["diff"].as_str().unwrap();
        let added = diff.lines().filter(|line| !line.starts_with("+++"));
        let added = added.filter_map(|line| line.strip_prefix('+'));
        added.map(|line| format!("{line}\n")).collect::<String>()
    };
    let bound = shown("boundaries/all.toml");
    assert_eq!(bound, "resources = [\"d\"]\n");
    assert!(
        !root.join(".fastgate/resources").exists(),
        "a preview writes nothing"
    );

    let file = shown("resources/d.yaml");
    let server = Generation::new("");
    let play = |phase: &str, copy: Option<u32>| {
        for (words, env) in steps(&file, phase) {
            let words: Vec<&str> = words
                .iter()
                .map(|word| if word == "{identity}" { IMAGE } else { word })
                .collect();
            let mut command = match copy {
                None => server.shared(&words),
                Some(n) => server.copy_command(n, &words),
            };
            command
                .current_dir(root)
                .env_remove("SCHEMAS")
                .env("NOTES", &notes)
                .env("FASTGATE_CASE", "cases/one.txt")
                .env("FASTGATE_OWNER_PID", "7")
                .env("FASTGATE_OWNER_BIRTH", "8")
                .envs(env);
            run(&mut command);
        }
    };
    play("prepare", None);
    play("start", Some(1));
    let mut test = Command::new("sh");
    test.args(["note.sh", "test", "cases/one.txt"])
        .current_dir(root);
    run(test.envs(exports(&server.output(1))).env("NOTES", &notes));
    play("stop", Some(1));
    let by_recipe = std::fs::read_to_string(&notes).unwrap();
    // Only the broker gives its own names to the test too, and nothing documents them there.
    let hooks = |notes: &str| -> Vec<String> {
        let plain = plain(notes).replace(&format!("{}/", root.display()), "");
        let lines = plain.lines().map(|line| match line.starts_with("test ") {
            true => line.split(" db=").next().unwrap().to_owned(),
            false => line.to_owned(),
        });
        lines.collect()
    };
    assert_eq!(hooks(&by_recipe), hooks(&by_broker));
    assert_eq!(hooks(&by_broker).len(), 6, "{by_broker}");

    // The core runs the converted files. It takes no `per-file` target yet and names no test, so the
    // target runs once and the hook with `cases` runs for every test.
    let cases = "    env: { CASES: \"other cases/*\" }\n";
    assert_eq!(file.matches(cases).count(), 1, "{file}");
    sample.write(".fastgate/resources/d.yaml", &file.replace(cases, ""));
    let helper = ".fastgate/resources/scripts/postgres.sh";
    sample.write(helper, &shown(helper));
    sample.write("fastgate.toml", "");
    let once = "runner = \"command\"\ncommand = [\"sh\", \"note.sh\", \"test\"]\n";
    let bound =
        format!("paths = [\"**\"]\n\n[target.files]\n{once}cache-inputs = \"never\"\n{bound}");
    sample.write(".fastgate/boundaries/all.toml", &bound);
    commit(root, "the converted project");
    for args in [&["run", "files"][..], &["resources", "gc"]] {
        let mut converted = sample.kept_command();
        converted.env("DOCKER_HOST", &host).args(args);
        let ran = converted.output().unwrap();
        assert!(ran.status.success(), "{}", stdout(&ran));
    }
}
