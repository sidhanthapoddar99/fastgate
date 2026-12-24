//! What each copy and drop pays before its SQL runs: the client's start and its sign-in.

use super::*;

/// Each part takes a copy of its own, so they share one server.
#[test]
fn copies_of_one_server_get_names_and_logins_of_their_own_through_any_client() {
    let server = Generation::sealed("app_a app_b", "CREATE TABLE orders (id int)");
    only_the_helpers_own_login_is_hashed_once(&server);
    random_names_do_not_depend_on_ods_lines(&server);
    copies::a_projects_own_value_takes_the_place_of_the_copys(&server);
    copies::a_copy_uses_this_machines_psql(&server);
}

/// The server's password is random, so many hashing rounds protect nothing and every copy would
/// wait for them. The logins that a project's own client uses keep PostgreSQL's default, because
/// some clients refuse less.
fn only_the_helpers_own_login_is_hashed_once(server: &Generation) {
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

/// Debian and Ubuntu put a script in `/usr/bin` that looks for the newest client at every start.
#[test]
fn debians_script_in_front_of_psql_is_passed_by() {
    let debian = "rm /usr/local/bin/psql; cp fake /usr/bin/psql";
    let newest = client(debian, &["9.6", "16", "17", "nightly"]);
    assert_eq!(newest, "/usr/lib/postgresql/17/bin/psql");
    // A script with no such folder behind it is all there is.
    assert_eq!(client(debian, &[]), "/usr/bin/psql");
    // Any other client on PATH, a script or not, is the one the machine's owner chose.
    let own = "cp fake /usr/local/bin/psql";
    assert_eq!(client(own, &["17"]), "/usr/local/bin/psql");
    assert_eq!(client(":", &["17"]), "its own");
}

/// Systems write a different number of bytes on a line of `od`.
fn random_names_do_not_depend_on_ods_lines(server: &Generation) {
    let bin = server.dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let od = bin.join("od");
    let path = std::env::var("PATH").unwrap();
    std::fs::write(
        &od,
        format!("#!/bin/sh\nPATH='{path}' od \"$@\" | tr ' ' '\\t' | fold -w 9\n"),
    )
    .unwrap();
    run(Command::new("chmod").arg("+x").arg(&od));
    let mut copy = server.copy_command(2, &["copy", "SCHEMAS={schema:0} {schema:1}"]);
    run(copy.env("PATH", format!("{}:{path}", bin.display())));
    let one = exports(&server.output(2));
    let schemas = one["SCHEMAS"].split(' ');
    let names = schemas.map(|name| name.strip_prefix("test_").unwrap());
    let mut names: Vec<&str> = names.chain([one["PGPASSWORD"].as_str()]).collect();
    names.sort();
    names.dedup();
    assert_eq!(names.len(), 3, "{one:?}");
    assert!(names.iter().all(|name| name.len() == 32), "{one:?}");
}
