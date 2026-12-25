//! `vulnerabilities`: the project says what its gate does, and the home how this computer keeps the
//! lists. Neither takes the other's keys.

use crate::config::form::{MAIN, Project};
use fastgate_workspace::config::load_global;

const API: (&str, &str) = (".fastgate/boundaries/api.yaml", "paths: ['**']\n");
const HOME: &str = "fastgate.yaml";

#[test]
fn each_file_takes_only_its_own_keys() {
    let machine = "vulnerabilities: { refresh-days: 3 }\n";
    let faults = Project::new(&[API, (MAIN, machine)]).faults();
    let place = format!("{MAIN}:1: unknown key `vulnerabilities.refresh-days`");
    assert!(
        faults.len() == 1 && faults[0].starts_with(&place),
        "{faults:?}"
    );
    for rule in [
        "fail-on: high",
        "exclude: ['**']",
        "development: false",
        "accept: [{ id: CVE-1, reason: r, until: 2099-01-01 }]",
    ] {
        let text = format!("vulnerabilities: {{ {rule} }}\n");
        let project = Project::new(&[API]).home(&[(HOME, &text)]);
        let faults = project.load().map(|_| ()).expect_err(rule);
        assert_eq!(faults.len(), 1, "{rule}: {faults:?}");
        assert_eq!(faults[0].code.id, "FG2018", "{rule}");
        let why = "can change a result, so it belongs in the project";
        assert!(faults[0].cause.contains(why), "{}", faults[0].cause);
    }
}

#[test]
fn the_machines_keys_have_their_defaults_and_their_range() {
    let machine = |text: &str| {
        let project = Project::new(&[API]).home(&[(HOME, text)]);
        load_global(project.home.path())
    };
    let kept = machine("").expect("loads").global.vulnerabilities;
    assert!(kept.enabled && !kept.npm_malware);
    assert_eq!(kept.refresh_days, 1);
    let kept = machine("vulnerabilities: { refresh-days: 3 }\n");
    assert_eq!(kept.expect("loads").global.vulnerabilities.refresh_days, 3);
    let faults = machine("vulnerabilities: { refresh-days: 31 }\n").expect_err("out of range");
    assert!(
        faults[0].cause.contains("use 0 to 30"),
        "{}",
        faults[0].cause
    );
}

#[test]
fn a_fault_of_an_accepted_advisory_stands_at_the_advisory() {
    let entry = |id: usize, bad: usize| {
        let reason = if id == bad { "[]" } else { "r" };
        format!("    - {{ id: CVE-{id}, reason: {reason}, until: 2099-01-01 }}\n")
    };
    for bad in [0, 1] {
        let list = format!("{}{}", entry(0, bad), entry(1, bad));
        let text = format!("vulnerabilities:\n  accept:\n{list}");
        let faults = Project::new(&[API, (MAIN, &text)]).faults();
        let place = format!(
            "{MAIN}:{}: `vulnerabilities.accept[{bad}].reason`: ",
            bad + 3
        );
        assert!(
            faults.len() == 1 && faults[0].starts_with(&place),
            "{faults:?}"
        );
    }
}
