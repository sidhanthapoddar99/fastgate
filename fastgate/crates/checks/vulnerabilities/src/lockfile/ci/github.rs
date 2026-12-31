//! GitHub's workflows and actions: `uses: owner/name@v4`, and the lockfile that says for some of
//! them which tag runs.

use crate::language::Language;
use crate::lockfile::graph::{From, Graph};
use crate::lockfile::{Lock, Package, yaml};
use crate::named::{Given, Named};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// The keys whose values a project makes up itself, so a `uses` in them is a word like any other.
const OWN_WORDS: [&str; 5] = ["with", "env", "outputs", "secrets", "strategy"];

/// The characters of a commit's hash that are shown.
const HASH: usize = 12;

/// `.github/workflows/actions.lock`, with the steps that a step takes in too.
pub(in crate::lockfile) fn lock(text: &str) -> Result<Lock, String> {
    let file = yaml::read(text)?;
    let steps = held(&file)?;
    let (mut graph, mut at) = (Graph::default(), HashMap::new());
    for (key, entry) in steps {
        let (name, reference) = split(key).ok_or_else(|| format!("it holds `{key}`"))?;
        // The key can be a commit, and `ref` is the tag that it came from.
        let tag = entry["ref"].as_str().unwrap_or(reference);
        let tag = match Given::by_tag(reference) {
            Given::Whole => reference,
            _ => tag,
        };
        at.insert(key.as_str(), graph.add(name, tag, From::Registry));
    }
    let links = |graph: &mut Graph, by: usize, needs: &Value| {
        for need in needs.as_array().into_iter().flatten() {
            if let Some(to) = need.as_str().and_then(|need| at.get(need)) {
                graph.link(by, *to, false);
            }
        }
    };
    for (key, entry) in steps {
        links(&mut graph, at[key.as_str()], &entry["uses"]);
    }
    for (path, needs) in file["workflows"].as_object().into_iter().flatten() {
        let by = graph.add(path, "", From::Project);
        links(&mut graph, by, needs);
    }
    let mut lock = graph.lock(None);
    for package in &mut lock.packages {
        package.named.given = Given::by_tag(&package.version);
    }
    Ok(lock)
}

/// The steps that a lockfile holds, by the text that names each one.
fn held(file: &Value) -> Result<&serde_json::Map<String, Value>, String> {
    let version = file["version"].as_str().unwrap_or_default();
    if version.split('.').next() != Some("v0") {
        return Err(format!("its version `{version}` is not one fastgate reads"));
    }
    (file["dependencies"].as_object()).ok_or_else(|| "it holds no steps".to_owned())
}

/// The steps of a workflow or an action that lie in another repository, but for those that the
/// project's lockfile answers for.
pub(in crate::lockfile) fn uses(text: &str, lock: Option<&str>) -> Result<Lock, String> {
    let locked = lock.and_then(|lock| yaml::read(lock).ok());
    let locked: HashSet<String> = (locked.as_ref())
        .and_then(|file| held(file).ok())
        .map(|steps| steps.keys().map(|key| key.to_lowercase()).collect())
        .unwrap_or_default();
    let lines: Vec<&str> = text.lines().collect();
    let mut packages = Vec::new();
    yaml::scalars(text, |keys, value, line| {
        if !is_step(keys) {
            return;
        }
        let Some((name, reference)) = foreign(value) else {
            return;
        };
        let mut names = Language::GithubActions.names(name).into_iter();
        let reference_key = reference.to_lowercase();
        if names.any(|name| locked.contains(&format!("{name}@{reference_key}"))) {
            return;
        }
        let rest = lines.get(line.saturating_sub(1)).copied();
        let rest = rest.and_then(|line| Some(line.split_once(value)?.1));
        packages.push(package(name, reference, rest.unwrap_or_default(), line));
    })?;
    Ok(Lock {
        packages,
        ..Lock::default()
    })
}

/// Whether these keys lead to a step or to a whole workflow that a job calls.
fn is_step(keys: &[String]) -> bool {
    let [first, between @ .., last] = keys else {
        return false;
    };
    // The first key below `jobs` is a name that the project gives.
    let below = match first.as_str() {
        "jobs" => between.get(1..),
        "runs" => Some(between),
        _ => None,
    };
    let own = |keys: &[String]| (keys.iter()).any(|key| OWN_WORDS.contains(&key.as_str()));
    last == "uses" && below.is_some_and(|keys| !own(keys))
}

/// The name and the tag, branch or commit of a step in another repository. A path in the project
/// itself and an image are neither.
fn foreign(value: &str) -> Option<(&str, &str)> {
    let (name, reference) = split(value)?;
    let own = name.starts_with(['.', '$', '/']);
    (!own && !name.contains("://") && name.contains('/')).then_some((name, reference))
}

fn split(value: &str) -> Option<(&str, &str)> {
    let (name, reference) = value.trim().rsplit_once('@')?;
    (!name.is_empty() && !reference.is_empty()).then_some((name, reference))
}

/// One step. `rest` is what follows it on its line, where a commit's hash often has its version.
fn package(name: &str, reference: &str, rest: &str, line: usize) -> Package {
    let hash = matches!(reference.len(), 40 | 64)
        && reference.bytes().all(|byte| byte.is_ascii_hexdigit());
    let said = rest.split_once('#').and_then(|(_, comment)| said(comment));
    let version = match said.filter(|_| hash) {
        Some(version) => version,
        None if hash => &reference[..HASH],
        None => reference,
    };
    let given = match hash && said.is_none() {
        true => Given::Nothing,
        false => Given::by_tag(version),
    };
    Package {
        name: name.to_owned(),
        version: version.to_owned(),
        development: false,
        by: Some(name.to_owned()),
        named: Named {
            given,
            by_comment: hash && said.is_some(),
            lines: u32::try_from(line).into_iter().collect(),
        },
    }
}

/// The version in a comment such as ` v4.1.2`, ` tag=v4` or ` owner/name@4.1.2`.
fn said(comment: &str) -> Option<&str> {
    let mut words = comment.split(|c: char| c.is_whitespace() || "@=:,;()[]".contains(c));
    let version = |word: &&str| {
        (word.starts_with('v') || word.contains('.')) && Given::by_tag(word) != Given::Nothing
    };
    words.find(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    type Seen<'a> = (&'a str, &'a str, Given, bool, &'a [u32]);

    fn seen(lock: &Lock) -> Vec<Seen<'_>> {
        (lock.packages.iter())
            .map(|p| {
                let (name, version) = (p.name.as_str(), p.version.as_str());
                let named = &p.named;
                (name, version, named.given, named.by_comment, named.lines.as_slice())
            })
            .collect()
    }

    const WORKFLOW: &str = r#"
on: push
env: { uses: not/one@v1 }
jobs:
  test:
    strategy: { matrix: { include: [{ uses: not/two@v1 }] } }
    steps:
      - uses: actions/checkout@v7.0.1
      - name: a tool
        uses: "Some/Tool/sub@v4" # the newest
        with:
          uses: not/three@v1
      - uses: by/hash@0123456789abcdef0123456789abcdef01234567 # v2.10.1
      - uses: by/hash@0123456789abcdef0123456789abcdef01234567 # zizmor: ignore[x]
      - uses: some/branch@main # v9.9.9
      - &again
        uses: by/renovate@0123456789abcdef0123456789abcdef01234567 # tag=v3
      - *again
      - uses: ./own
      - uses: $/own/too@v1
      - uses: docker://some/image:1@sha256:aa
      - run: |
          uses: not/four@v1
  env:
    uses: some/repo/.github/workflows/all.yml@v1.2
"#;

    #[test]
    fn each_step_from_another_repository_is_read_with_what_its_line_says_of_the_version() {
        let lock = uses(WORKFLOW, None).expect("reads");
        let expected: [Seen<'_>; 7] = [
            ("actions/checkout", "v7.0.1", Given::Whole, false, &[8]),
            ("Some/Tool/sub", "v4", Given::Start, false, &[10]),
            ("by/hash", "v2.10.1", Given::Whole, true, &[13]),
            ("by/hash", "0123456789ab", Given::Nothing, false, &[14]),
            ("some/branch", "main", Given::Nothing, false, &[15]),
            ("by/renovate", "v3", Given::Start, true, &[17]),
            (
                "some/repo/.github/workflows/all.yml",
                "v1.2",
                Given::Start,
                false,
                &[25],
            ),
        ];
        assert_eq!(seen(&lock), expected);
        assert!(lock.packages.iter().all(|p| p.by.as_ref() == Some(&p.name)));
    }

    #[test]
    fn an_action_of_the_project_is_read_too_and_a_step_twice_is_one_with_both_lines() {
        let action = "runs:\n  using: composite\n  steps:\n    - uses: a/b@v1.0.0\n    - uses: A/b@v1.0.0\n";
        let lock = uses(action, None).expect("reads");
        let lock = lock.once(|name| Language::GithubActions.name(name));
        assert_eq!(
            seen(&lock),
            [("a/b", "v1.0.0", Given::Whole, false, &[4, 5][..])]
        );
    }

    const LOCK: &str = r"
version: 'v0.0.3'
workflows:
    '.github/workflows/ci.yml':
        - 'some/tool@v4'
        - 'by/hash@0123456789abcdef0123456789abcdef01234567'
dependencies:
    'some/tool@v4':
        ref: 'v4'
        commit: 'sha1-aa'
        uses:
            - 'deep/one@fedcba9876543210fedcba9876543210fedcba98'
    'by/hash@0123456789abcdef0123456789abcdef01234567':
        ref: 'v2.10.1'
    'deep/one@fedcba9876543210fedcba9876543210fedcba98':
        ref: 'v1.0.0'
    'some/branch@main':
        ref: 'main'
";

    #[test]
    fn the_lockfile_gives_each_tag_and_the_step_that_brings_another_in() {
        let lock = lock(LOCK).expect("reads");
        let seen: Vec<_> = (lock.packages.iter())
            .map(|p| {
                let (name, version) = (p.name.as_str(), p.version.as_str());
                (name, version, p.named.given, p.by.as_deref())
            })
            .collect();
        let expected = [
            ("by/hash", "v2.10.1", Given::Whole, Some("by/hash")),
            ("deep/one", "v1.0.0", Given::Whole, Some("some/tool")),
            ("some/branch", "main", Given::Nothing, None),
            ("some/tool", "v4", Given::Start, Some("some/tool")),
        ];
        assert_eq!(seen, expected);
    }

    #[test]
    fn a_step_in_the_lockfile_is_left_to_it_and_every_other_is_read() {
        let lock = uses(WORKFLOW, Some(LOCK)).expect("reads");
        let names: Vec<_> = lock.packages.iter().map(|p| p.name.as_str()).collect();
        let expected = [
            "actions/checkout",
            "by/renovate",
            "some/repo/.github/workflows/all.yml",
        ];
        assert_eq!(names, expected);
        // One that cannot be read answers for nothing, and its own entry says so.
        for broken in ["version: 'v9.0.0'\ndependencies: {}\n", "<<<<<<< HEAD"] {
            assert!(super::lock(broken).is_err());
            let lock = uses(WORKFLOW, Some(broken)).expect("reads");
            assert_eq!(lock.packages.len(), 7);
        }
    }

    #[test]
    fn a_file_without_steps_has_none_and_one_that_is_no_yaml_is_unknown() {
        assert_eq!(uses("name: a tool\n", None).expect("reads").packages, []);
        assert!(uses("jobs: [", None).is_err());
    }
}
