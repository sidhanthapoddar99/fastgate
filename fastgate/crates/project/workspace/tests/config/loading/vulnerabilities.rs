//! `[vulnerabilities]`: a project's files say what its gate does, and the machine's file how the
//! lists are kept. Neither takes the other's keys, and no personal file takes a project's.

use crate::config::common::{Setup, TARGET};
use fastgate_workspace::config::load_global;

const RULE: &str = "[vulnerabilities]\nfail-on = \"high\"\n";
const MACHINE: &str = "[vulnerabilities]\nrefresh-days = 3\n";
const ACCEPT: &str =
    "[[vulnerabilities.accept]]\nid = \"CVE-1\"\nreason = \"r\"\nuntil = 2099-01-01\n";

#[test]
fn each_file_takes_only_its_own_keys() {
    let project = format!("{MACHINE}{TARGET}");
    for (files, global, place) in [
        (
            vec![("fastgate.toml", project.as_str())],
            "",
            "the global fastgate.toml",
        ),
        (
            vec![("fastgate.toml", TARGET), ("fastgate.local.toml", RULE)],
            "",
            "a file it includes",
        ),
        (
            vec![("fastgate.toml", TARGET), ("fastgate.local.toml", ACCEPT)],
            "",
            "a file it includes",
        ),
        (
            vec![
                ("fastgate.toml", TARGET),
                (
                    "fastgate.extra.json",
                    r#"{"vulnerabilities": {"exclude": ["**"]}}"#,
                ),
            ],
            "",
            "a file it includes",
        ),
        (vec![("fastgate.toml", TARGET)], RULE, "fastgate.toml"),
    ] {
        let s = Setup::new(&files, &[("fastgate.toml", global)]);
        let faults = s.load(&[], &[]).expect_err("a key of another file");
        assert_eq!(faults.len(), 1, "{files:?}: {faults:?}");
        assert_eq!(faults[0].code.id, "FG2018", "{files:?}");
        assert!(faults[0].cause.ends_with(place), "{}", faults[0].cause);
    }
}

#[test]
fn accepted_advisories_of_an_included_file_join_the_projects_own() {
    let main = format!("[general]\ninclude = [\"part.toml\"]\n{RULE}{ACCEPT}{TARGET}");
    let part = ACCEPT.replace("CVE-1", "CVE-2");
    let s = Setup::new(&[("fastgate.toml", &main), ("part.toml", &part)], &[]);
    let loaded = s.load(&[], &[]).expect("loads");
    let accepted = loaded.config.vulnerabilities.accept.iter();
    let ids: Vec<_> = accepted.map(|accept| accept.id.as_str()).collect();
    assert_eq!(ids, ["CVE-1", "CVE-2"]);
}

#[test]
fn the_machines_keys_have_their_defaults_and_their_range() {
    let machine = |text: &str| {
        let s = Setup::new(&[("fastgate.toml", TARGET)], &[("fastgate.toml", text)]);
        load_global(s.home.path())
    };
    let kept = machine("").expect("loads").global.vulnerabilities;
    assert!(kept.enabled && !kept.npm_malware);
    assert_eq!(kept.refresh_days, 1);
    let kept = machine(MACHINE).expect("loads").global.vulnerabilities;
    assert_eq!(kept.refresh_days, 3);
    let faults = machine("[vulnerabilities]\nrefresh-days = 31\n").expect_err("out of range");
    assert!(
        faults[0].cause.contains("use 0 to 30"),
        "{}",
        faults[0].cause
    );
}
