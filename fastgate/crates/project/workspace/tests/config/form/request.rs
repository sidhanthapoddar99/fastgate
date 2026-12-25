//! `request` in a group of tests and in `custom`: who may name its values, and who may not.

use super::Project;

fn tools(more: &str) -> Project {
    let text = format!(
        "paths: [tool]\ncustom:\n  serve:\n    type: check\n    run: [serve, \"{{PORT}}\"]\n{more}"
    );
    Project::new(&[
        ("tool", ""),
        (
            ".fastgate/fastgate.yaml",
            "checks: { env: { PORT: \"1\" } }\n",
        ),
        (".fastgate/boundaries/tools.yaml", &text),
    ])
}

#[test]
fn what_names_a_request_waits_for_the_program_and_the_rest_does_not() {
    let more = "    request: { PORT: port, DIR: folder }\n    \
                env: { URL: \"http://h:{PORT}\", PLAIN: a }\n";
    let loaded = tools(more).loaded();
    let run = &loaded.config.runs["tools.serve"];
    assert_eq!(Vec::from_iter(run.requests.asked.keys()), ["DIR", "PORT"]);
    assert_eq!(run.requests.env["URL"], "http://h:{PORT}");
    let env: Vec<_> = run.env.iter().collect();
    assert_eq!(env, [(&"PLAIN".to_owned(), &"a".to_owned())]);
}

#[test]
fn a_name_that_cannot_be_asked_for_is_a_fault() {
    let twice = "`PORT` stands in `request` and has another value too";
    for (more, why) in [
        ("    request: { PORT: port }\n    env: { PORT: a }\n", twice),
        (
            "    request: { PORT: port }\n    args: { PORT: a }\n",
            twice,
        ),
        (
            "    request: { PORT: port, PATH: folder }\n",
            "`PATH` cannot be asked for: the name has another use",
        ),
        (
            "    request: { PORTS: port }\n",
            "nothing gives `{PORT}` a value",
        ),
    ] {
        let faults = tools(more).faults();
        assert!(faults.len() == 1 && faults[0].contains(why), "{faults:?}");
    }
}
