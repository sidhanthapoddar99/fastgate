//! The skill's resource files as they ship, run by `fastgate run`. Only the project's own migration
//! and the image of the live tests take the place of the example's.

use super::super::{database_sample, docker_host};
use super::*;
use crate::common::{Sample, commit, stdout};
use std::collections::BTreeSet;

/// `ask <url> <sql>` over TCP, from inside the server's container.
const ASK: &str = r#"ask() {
  port=${1##*127.0.0.1:}; port=${port%%/*}
  inside=$(echo "$1" | sed 's/@127.0.0.1:[0-9]*/@127.0.0.1:5432/')
  docker exec "$(docker ps -q --filter "publish=$port")" psql -XAtq -v ON_ERROR_STOP=1 "$inside" -c "$2"
}
"#;

/// Every test adds a row, so a database that two tests share holds more than the migration's one.
const TEST: &str = r#"set -eu
. ./ask.sh
for url in $DATABASE_URL ${WORKER_DATABASE_URLS:-}; do
  ask "$url" "INSERT INTO orders VALUES (2)"
  echo "$url $(ask "$url" "SELECT count(*) FROM orders")" >> seen
done
"#;

const MIGRATION: &str = "[sqlx, migrate, run, --source, migrations]";
const HELPER: &str = "[sh, .fastgate/resources/scripts/postgres.sh, ";

/// A project whose `targets` take the resource file `recipe`, with `step` as its migration.
fn project(recipe: &str, step: &str, targets: &[&str], keys: &str) -> (Sample, impl Drop + use<>) {
    let shipped = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../plugins/fastgate/skills/fastgate/recipes");
    let read = |name: &str| std::fs::read_to_string(shipped.join(name)).unwrap();
    let mut resource = read(recipe);
    for (old, new) in [
        (step, step.replace(&MIGRATION[1..], "sh, migrate.sh]")),
        ("\"migrations/*.sql\"", "migrate.sh, ask.sh".to_owned()),
        // The live tests all run on one image, which a machine has to pull.
        ("\"postgres:19.0\"", format!("\"{IMAGE}\"")),
    ] {
        assert_eq!(resource.matches(old).count(), 1, "{recipe}: {old}");
        resource = resource.replace(old, &new);
    }
    let targets = targets.iter().map(|name| {
        format!("\n[target.{name}]\nrunner = \"command\"\nresources = [\"orders\"]\n{keys}cache-inputs = \"never\"\ncommand = [\"sh\", \"test.sh\"]\n")
    });
    let boundary = format!("paths = [\"**\"]\n{}", targets.collect::<String>());
    let (sample, fixture) = database_sample();
    let migrate = ". ./ask.sh\nask \"$DATABASE_URL\" \"CREATE TABLE orders (id int); INSERT INTO orders VALUES (1)\"\n";
    for (name, text) in [
        ("fastgate.toml", ""),
        ("ask.sh", ASK),
        ("migrate.sh", migrate),
        ("test.sh", TEST),
        (".gitignore", "/seen\n"),
        (".fastgate/resources/orders.yaml", &resource),
        (
            ".fastgate/resources/scripts/postgres.sh",
            &read("postgres.sh"),
        ),
        (".fastgate/boundaries/all.toml", &boundary),
    ] {
        sample.write(name, text);
    }
    commit(sample.dir.path(), "a project with the recipe");
    (sample, fixture)
}

fn fastgate(sample: &Sample, args: &[&str]) {
    let mut command = sample.kept_command();
    let out = command
        .env("DOCKER_HOST", docker_host())
        .args(args)
        .output();
    let out = out.unwrap();
    let errors = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{args:?}: {}{errors}", stdout(&out));
}

/// Each database that a test saw, by its server's port. None may hold another test's row.
fn seen(sample: &Sample) -> Vec<(String, String)> {
    let seen = std::fs::read_to_string(sample.dir.path().join("seen")).unwrap();
    let rows = seen.lines().map(|line| {
        let url = line.strip_suffix(" 2").expect(line);
        let at = url.split_once("@127.0.0.1:").unwrap().1;
        let (port, database) = at.split_once('/').unwrap();
        (port.to_owned(), database.to_owned())
    });
    rows.collect()
}

fn listening(port: &str) -> bool {
    std::net::TcpStream::connect(format!("127.0.0.1:{port}")).is_ok()
}

#[test]
fn the_shipped_recipe_keeps_one_server_for_the_copies_of_two_runs() {
    let (sample, _fixture) = project("postgres.yaml", MIGRATION, &["a", "b"], "");
    fastgate(&sample, &["run", "a", "b"]);
    fastgate(&sample, &["run", "a", "b"]);
    let seen = seen(&sample);
    let ports: BTreeSet<_> = seen.iter().map(|(port, _)| port).collect();
    let databases: BTreeSet<_> = seen.iter().map(|(_, database)| database).collect();
    assert_eq!((ports.len(), databases.len()), (1, 4), "{seen:?}");
    let kept = seen[0].0.as_str();
    assert!(listening(kept), "the server stays for the next run");
    fastgate(&sample, &["resources", "gc"]);
    assert!(!listening(kept), "its release removes it");
}

#[test]
fn the_shipped_pool_gives_the_runner_and_each_worker_a_server() {
    let each = format!("{HELPER}each, {}", &MIGRATION[1..]);
    let (sample, _fixture) = project("postgres-workers.yaml", &each, &["a"], "parallel = true\n");
    fastgate(&sample, &["run", "a"]);
    let seen = seen(&sample);
    let ports: BTreeSet<_> = seen.iter().map(|(port, _)| port).collect();
    assert_eq!((seen.len(), ports.len()), (3, 3), "{seen:?}");
    assert!(!ports.into_iter().any(|port| listening(port)));
}
