//! The files of the config. A value that is the normal one is not written, so most boundaries have
//! two or three lines.

use super::links::Lane;
use super::project_folder::NewFile;
use super::tools::{Kind, usual_tests};
use super::{Found, LeftOut, Part, Scan, Suite, Tests, javascript};
use crate::config::OLDEST_CONFIG;
use crate::config::form::facts::{Facts, Globs};
use crate::config::form::keys::boundary::TestTool;
use crate::config::form::yaml::{Map, Yaml, document};
use std::collections::BTreeSet;

pub(super) fn found(mut scan: Scan<'_>, lanes: &[Lane]) -> Found {
    let parts = scan.parts.iter_mut().zip(lanes);
    let boundaries = parts.map(|(part, lane)| {
        if let Tests::Suite(suite) = &mut part.tests
            && let Some(command) = suite.fallback.take()
            && !lane.paths.contains(&super::tree::join(part.at(), "**"))
        {
            part.runner = Some(crate::config::keys::target::Runner::Command);
            part.tests = Tests::Command(command);
        }
        let mut header = Vec::new();
        if let Some(why) = javascript::jest_files(part, &scan.facts) {
            scan.left_out.push(LeftOut {
                at: part.source.clone(),
                why: why.clone(),
            });
            header.push(why);
            header.push("files: [tests]".to_owned());
        }
        let text = document(&header, &boundary(&scan.facts, part, lane));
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
    map.put("min-version", OLDEST_CONFIG);
    let none = |kind: Kind| {
        let mut parts = scan.parts.iter();
        !parts.any(|part| {
            (kind != Kind::Typecheck || part.typecheck_off.is_none())
                && kind.comes(&scan.facts, part.language, part.at())
        })
    };
    let without = [(Kind::Lint, "lint"), (Kind::Typecheck, "typecheck")];
    let without = without.into_iter().filter(|(kind, _)| none(*kind));
    let without: Vec<String> = without.map(|(_, word)| word.to_owned()).collect();
    if !without.is_empty() {
        let mut gate = Map::lines();
        let why = "no check runs for it yet. Remove the word when you add one";
        gate.put_with("without", without, why);
        map.put("gate", gate);
    }
    document(&header, &map)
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
    if let Some(why) = part.typecheck_off {
        map.put_with("typecheck", false, why);
    }
    tests(&mut map, facts, part, lane);
    map
}

/// What the reader of the config would not do by itself.
fn tests(map: &mut Map, facts: &Facts<'_>, part: &Part, lane: &Lane) {
    let usual = usual_tests(facts, part.language, part.at());
    match &part.tests {
        Tests::Suite(suite) => {
            let unit = group(suite, usual == part.runner);
            // The usual group looks in the part's own folder only.
            if !unit.is_empty() || usual.is_none() || !lane.is_alone(part) {
                map.put("test", one("unit", unit));
            }
        }
        // A tool that finds its test files by their names finds none here.
        Tests::Unnamed(_) => {}
        Tests::Off(why) => map.put_with("test", false, why),
        Tests::Command(run) => {
            if usual.is_some() {
                let why = "the project's own command below runs them";
                map.put_with("test", false, why);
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
    test.put_with("reads", Vec::<String>::new(), why);
    test
}

fn one(name: &str, value: Map) -> Map {
    let mut map = Map::open();
    map.put(name, value);
    map
}

fn words(list: &BTreeSet<String>) -> Vec<String> {
    list.iter().cloned().collect()
}
