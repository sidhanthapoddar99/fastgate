//! What `fastgate check` says about the lines of a service, and what a run says about a name of
//! `export` that never got a value.

use super::Project;

const ENDS: &str = "cleanup: ['true'], reads: []";
const RUN: &str = "run: ['true'], export: [A], env: { A: x }";

fn project() -> Project {
    Project::new(&[
        (
            ".fastgate/fastgate.yaml",
            "gate: { without: [lint, typecheck] }\n",
        ),
        ("api/code", "1"),
    ])
}

/// The services `s` and `t` of one file with these keys, and one check that uses all of them.
fn write(project: &Project, services: &[String], check: &str) {
    let services = ["s", "t"].iter().zip(services);
    let services: String = services
        .map(|(name, keys)| format!("  {name}: {{ {keys} }}\n"))
        .collect();
    project.write(
        ".fastgate/resources/db.yaml",
        &format!("services:\n{services}"),
    );
    project.write(
        ".fastgate/boundaries/api.yaml",
        &format!(
            "paths: [api/**]\ncustom:\n  \
             t: {{ type: test, run: ['true'], reads: [], resources: [db]{check} }}\n"
        ),
    );
}

/// The exit of `fastgate check`, and what it says about the services.
fn checked(project: &Project) -> (i32, Vec<String>) {
    let (report, exit) = project.ask(&["check"]);
    let told = report["diagnostics"].as_array().into_iter().flatten();
    let told = told.filter_map(|told| told["cause"].as_str());
    (exit, told.map(str::to_owned).collect())
}

#[test]
fn a_line_that_cannot_work_is_an_error() {
    let project = project();
    let whole = || format!("{RUN}, {ENDS}");
    let two = vec![whole(), whole()];
    let builds = vec![format!("{}, recipes: [types]", whole())];
    for (services, check, expected) in [
        (two, "", "`db.s` and `db.t` both give the tests `A`"),
        (
            vec![whole()],
            ", env: { B: '{C}' }",
            "nothing gives `{C}` a value",
        ),
        (builds, "", "unknown key `resources.db.services.s.recipes`"),
    ] {
        write(&project, &services, check);
        let (exit, said) = checked(&project);
        assert!(
            exit == 2 && said.concat().contains(expected),
            "{expected}: {exit}, {said:?}"
        );
    }
}

#[test]
fn what_will_surprise_the_author_of_a_service_is_told() {
    let project = project();
    let compose = |name: &str| {
        format!("run: [docker, compose{name}, up], {ENDS}, export: [A], env: {{ A: x }}")
    };
    let shared =
        "`docker compose` of `db.s` has no `-p`, so two worktrees would share its containers";
    for (service, expected) in [
        (format!("{RUN}, {ENDS}"), None),
        (
            format!("{RUN}, reads: []"),
            Some("nothing ends what `run` of `db.s` started: give it a `cleanup`"),
        ),
        (
            format!("run: ['true'], {ENDS}"),
            Some("`db.s` has no `export`, so the tests get no variable of it"),
        ),
        (compose(""), Some(shared)),
        (compose(", '-p', a"), None),
        (compose(", '--project-name=a'"), None),
        (
            compose("").replace("A: x", "A: x, COMPOSE_PROJECT_NAME: a"),
            None,
        ),
    ] {
        write(&project, std::slice::from_ref(&service), "");
        let (exit, said) = checked(&project);
        let expected: Vec<_> = expected.into_iter().map(str::to_owned).collect();
        assert_eq!((exit, said), (0, expected), "{service}");
    }
}

#[test]
fn a_name_that_no_command_gave_a_value_stops_the_check() {
    let project = project();
    let service = format!("run: [sh, start], export: [TOKEN], {ENDS}");
    write(&project, &[service], "");
    let why = "`TOKEN` stands in `export` of `db.s`, and no command set it";
    for (name, told, expected) in [("OTHER", true, 3), ("TOKEN", false, 0)] {
        project.write("start", &format!("echo {name}=1 >> \"$FASTGATE_ENV\"\n"));
        let (report, exit) = project.ask(&["run", "api.t"]);
        assert_eq!(
            (report.to_string().contains(why), exit),
            (told, expected),
            "{report:#}"
        );
    }
}
