//! What each copy and drop pays before its SQL runs: the client's start and its sign-in.

use super::*;

/// The server's password is random, so many hashing rounds protect nothing and every copy would
/// wait for them. The logins that a project's own client uses keep PostgreSQL's default, because
/// some clients refuse less.
#[test]
fn only_the_helpers_own_login_is_hashed_once() {
    let server = Generation::sealed("app_a", "CREATE TABLE orders (id int)");
    let one = server.copy(1, &[]);
    let rounds = "SELECT string_agg(split_part(split_part(rolpassword, '$', 2), ':', 1), ' '
        ORDER BY rolname) FROM pg_authid WHERE rolpassword IS NOT NULL";
    assert_eq!(
        server.admin(rounds),
        "4096 4096 1",
        "builder, copy, postgres"
    );

    let secret = &one["PGPASSWORD"];
    let schema = one["PGOPTIONS"].rsplit_once("test_").unwrap().1;
    for random in [secret.as_str(), schema] {
        let hex = random.bytes().all(|b| b.is_ascii_hexdigit());
        assert!(hex && random.len() == 32, "{one:?}");
    }
    assert_ne!(secret, schema);
}

/// The client that the helper starts on a machine where `on_path` made the `psql` on PATH, and
/// Debian's folder of each version's own programs holds these versions.
fn client(on_path: &str, installed: &[&str]) -> String {
    let recipes = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../../plugins/fastgate/skills/fastgate/recipes")
        .canonicalize()
        .unwrap();
    let mut setup = String::from(
        "set -e; mkdir /tmp/copy; cd /tmp
        printf 'box\\n5432\\nsecret\\n\\n' > copy/server
        printf '#!/bin/sh\\ncat > /dev/null; echo \"$0\" >> /tmp/used\\n' > fake; chmod +x fake\n",
    );
    for version in installed {
        let bin = format!("/usr/lib/postgresql/{version}/bin");
        setup.push_str(&format!("mkdir -p {bin}; cp fake {bin}/psql\n"));
    }
    // The image's own client finds no server, so the drop fails there and no fake was used.
    setup.push_str(&format!(
        "{on_path}\nsh /recipes/postgres.sh drop 2> /dev/null || true\n\
         cat used 2> /dev/null || echo its own"
    ));
    let mount = format!(
        "type=bind,source={},target=/recipes,readonly",
        recipes.display()
    );
    text(&run(Command::new("docker")
        .args(["run", "--rm", "--network", "none", "--mount", &mount])
        .args(["-e", "FASTGATE_ID=x", "-e", "FASTGATE_DIR=/tmp/copy"])
        .args(["--entrypoint", "sh", IMAGE, "-c", &setup])))
}

/// Debian and Ubuntu put a script on PATH that looks for the newest client at every start.
#[test]
fn a_script_in_front_of_psql_is_passed_by() {
    let script = "cp fake /usr/local/bin/psql";
    let newest = client(script, &["9.6", "16", "17"]);
    assert_eq!(newest, "/usr/lib/postgresql/17/bin/psql");
    // A script with no such folder behind it is all there is.
    assert_eq!(client(script, &[]), "/usr/local/bin/psql");
    // A program on PATH is the one the machine's owner chose.
    assert_eq!(client(":", &["17"]), "its own");
}
