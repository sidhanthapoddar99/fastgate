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

#[test]
fn a_recipe_service_and_check_all_lose_the_same_inherited_path_folder() {
    let files = [
        (
            ".fastgate/fastgate.yaml",
            "checks: { path: { remove: ['ROOT/unneeded'] } }\n",
        ),
        (
            ".fastgate/boundaries/api.yaml",
            "paths: ['**']\ncustom:\n  a:\n    type: test\n    run: [sh, probe, check]\n    reads: [probe]\n    recipes: [prep]\n    resources: [places]\n",
        ),
        (
            ".fastgate/recipes/prep.yaml",
            "run: [sh, probe, recipe]\nreads: [probe]\n",
        ),
        (
            ".fastgate/resources/places.yaml",
            "services:\n  default:\n    run: [sh, probe, service]\n    cleanup: [sh, probe, cleanup]\n    reads: [probe]\n    env: { READY: ok }\n    export: [READY]\n",
        ),
        ("probe", "echo \"$PATH\" > 'ROOT/'\"$1\"\n"),
    ];
    with_files(&files, |p, state, env| {
        let removed = state.join("unneeded");
        fs::create_dir(&removed).unwrap();
        fs::write(removed.join("helper"), "text").unwrap();
        let path = format!("{}:/usr/bin:/bin", removed.display());
        let shell = [("PATH", path.as_str())];
        let shell = [env, &shell].concat();
        passed(p, &["run", "api.a", "--json"], &shell);
        // The service stays up after the check until the fixture reclaims it.
        passed(p, GC, &shell);
        for step in ["recipe", "service", "check", "cleanup"] {
            let seen =
                fs::read_to_string(state.join(step)).unwrap_or_else(|why| panic!("{step}: {why}"));
            assert!(!seen.contains("unneeded"), "{step}: {seen}");
        }
    });
}
