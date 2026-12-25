//! Which variables a test beside a service sees.
use super::*;

/// The names of PostgreSQL keep a test away from the database that the shell of a person leads to.
/// What the config itself says is no such thing, and always arrives.
#[test]
fn what_the_config_sets_reaches_a_test_beside_a_postgresql_service() {
    let boundary = "\
paths: ['**']
custom:
  a:
    type: test
    run: [sh, -c, 'env > \"$SEEN\"']
    reads: []
    env:
      SEEN: 'ROOT/seen'
      PGTZ: UTC
      SECOND_DATABASE_URL: 'postgres://db.example/second'
    resources: [places]
";
    let service = "\
services:
  default:
    request: { NAME: name }
    env: { DATABASE_URL: 'postgres://localhost/{NAME}' }
    run: [sh, -c, 'true']
    ready: [sh, -c, 'true']
    cleanup: [sh, -c, 'true']
    reads: []
    export: [DATABASE_URL]
";
    project(boundary, &[], |p, state, env| {
        let root = p.dir.path();
        common::write(root, ".fastgate/resources/places.yaml", service);
        common::write(
            root,
            ".fastgate/fastgate.yaml",
            "checks: { env: { PGAPPNAME: tests } }\n",
        );
        common::commit(root, "a service with an address");
        let shell = [("PGHOST", "real"), ("REAL_DATABASE_URL", "postgres://real")];
        let (doc, out) = p.json(&["run", "api.a", "--json"], &[env, &shell].concat());
        assert!(out.status.success(), "{doc:#}");
        let seen = fs::read_to_string(state.join("seen")).unwrap();
        let has = |line: &str| seen.lines().any(|seen| seen.starts_with(line));
        for line in [
            "DATABASE_URL=postgres://localhost/",
            "PGTZ=UTC",
            "SECOND_DATABASE_URL=postgres://db.example/second",
            "PGAPPNAME=tests",
        ] {
            assert!(has(line), "{line}: {seen}");
        }
        assert!(!has("PGHOST") && !has("REAL_DATABASE_URL"), "{seen}");
    });
}
