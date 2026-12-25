//! The files of the config. A value that is the normal one is not written, so most boundaries have
//! two or three lines.

use super::links::Lane;
use super::project_folder::NewFile;
use super::tools::{Kind, usual_tests};
use super::{Found, Part, Scan, Suite, Tests};
use crate::config::form::SINCE;
use crate::config::form::facts::{Facts, Globs};
use crate::config::form::keys::boundary::TestTool;
use crate::config::form::yaml::{Comment, Map, Yaml, document};
use crate::config::keys::target::Runner;
use fastgate_base::version::{parse_semver, running};
use std::collections::BTreeSet;

pub(super) fn found(scan: Scan<'_>, lanes: &[Lane]) -> Found {
    let parts = scan.parts.iter().zip(lanes);
    let boundaries = parts.map(|(part, lane)| {
        let text = document(&[], &boundary(&scan.facts, part, lane).into());
        NewFile::boundary(&part.name, text)
    });
    let boundaries = boundaries.collect();
    let project = project(&scan);
    Found {
        parts: scan.parts,
        left_out: scan.left_out,
        project,
        boundaries,
    }
}

/// The text of `fastgate.yaml`: what holds for the whole project, and what no boundary has.
fn project(scan: &Scan<'_>) -> String {
    let mut header = vec![
        "The settings of the whole project. Each part of the code has a file of its own in boundaries/."
            .to_owned(),
        "`fastgate check` measures them.".to_owned(),
    ];
    for left in &scan.left_out {
        header.extend([String::new(), format!("Not covered: {}.", left.line())]);
    }
    let mut map = Map::open();
    map.put("min-version", min_version(running()));
    let none = |kind: Kind| {
        let mut parts = scan.parts.iter();
        !parts.any(|part| kind.comes(&scan.facts, part.language, part.at()))
    };
    let without = [(Kind::Lint, "lint"), (Kind::Typecheck, "typecheck")];
    let without = without.into_iter().filter(|(kind, _)| none(*kind));
    let without: Vec<String> = without.map(|(_, word)| word.to_owned()).collect();
    if !without.is_empty() {
        let mut gate = Map::lines();
        let why = "the project has no tool for it; take a word out once it has one";
        gate.put_with("without", without, beside(why));
        map.put("gate", gate);
    }
    document(&header, &map.into())
}

/// The oldest fastgate that reads these files. A build from before that release reads them too, and
/// must not write a config that it refuses.
fn min_version(running: Option<&str>) -> &str {
    let early = running.filter(|version| parse_semver(version) < parse_semver(SINCE));
    early.unwrap_or(SINCE)
}

fn boundary(facts: &Facts<'_>, part: &Part, lane: &Lane) -> Map {
    let mut map = Map::open();
    map.put("paths", words(&lane.paths));
    map.put_full("uses", words(&lane.uses));
    map.put("language", part.language.word());
    let globs = Globs::new(lane.paths.iter().map(String::as_str));
    if facts.roots(&globs, part.language) != [part.at()] {
        let root = if part.at().is_empty() { "." } else { part.at() };
        map.put("root", root);
    }
    tests(&mut map, facts, part);
    map
}

/// What the reader of the config would not do by itself.
fn tests(map: &mut Map, facts: &Facts<'_>, part: &Part) {
    let usual = usual_tests(facts, part.language, part.at());
    match &part.tests {
        Tests::Suite(suite) => {
            let unit = group(suite, usual == part.runner);
            if !unit.is_empty() || usual.is_none() {
                map.put("test", one("unit", unit));
            }
        }
        // A tool that finds its test files by their names finds none here, but Cargo starts anyway.
        Tests::None if usual == Some(Runner::Rust) => {
            let why = "it has no test yet; take this line out once it has one";
            map.put_with("test", Map::default(), beside(why));
        }
        Tests::None => {}
        Tests::Command(run) => {
            if usual.is_some() {
                let why = "the project's own command below runs them";
                map.put_with("test", Map::default(), beside(why));
            }
            map.put("custom", one("test", command(part.at(), run)));
        }
    }
}

fn group(suite: &Suite, usual_tool: bool) -> Map {
    let mut unit = Map::lines();
    unit.put_full("files", suite.files.clone());
    if let Some(tool) = suite.tool.filter(|_| !usual_tool) {
        let word = match tool {
            TestTool::Pytest => "pytest",
            TestTool::Vitest => "vitest",
            TestTool::Jest => "jest",
            TestTool::Bun => "bun",
        };
        unit.put("tool", word);
    }
    unit.put_full("flags", Yaml::Words(suite.flags.clone()));
    unit
}

/// The project's own command for its tests. What it opens is not known, so the file has the place
/// for it.
fn command(at: &str, run: &[String]) -> Map {
    let mut test = Map::lines();
    test.put("type", "test");
    if !at.is_empty() {
        test.put("root", at);
    }
    test.put("run", Yaml::Words(run.to_vec()));
    let why = "more files that the tests read, outside of paths";
    test.put_with("reads", Vec::<String>::new(), beside(why));
    test
}

fn one(name: &str, value: Map) -> Map {
    let mut map = Map::open();
    map.put(name, value);
    map
}

fn beside(why: &str) -> Comment {
    Some(why.to_owned()).into()
}

fn words(list: &BTreeSet<String>) -> Vec<String> {
    list.iter().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_never_writes_a_version_that_it_refuses() {
        assert_eq!(min_version(Some("0.8.1")), "0.8.1");
        assert_eq!(min_version(Some(SINCE)), SINCE);
        assert_eq!(min_version(Some("12.0.0")), SINCE);
        assert_eq!(min_version(None), SINCE);
    }
}
