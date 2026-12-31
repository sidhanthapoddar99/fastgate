//! GitHub's workflows and actions, which take in a step with `uses: owner/name@v4`, and the
//! lockfile that says which steps those take in themselves.

use super::graph::{From, Graph};
use super::{Lock, Package, yaml};
use crate::language::Language;
use crate::version::{Version, stands_for};
use serde_json::{Map, Value};
use std::collections::{BTreeSet, HashMap};

/// The characters of a commit's hash that are shown.
const HASH: usize = 12;

/// The steps of a workflow or an action that lie in another repository.
pub(super) fn uses(text: &str) -> Result<Lock, String> {
    let file = yaml::read_with_aliases(text)?;
    let jobs = file["jobs"].as_object().into_iter().flat_map(Map::values);
    let jobs: Vec<&Value> = jobs.collect();
    // A job has steps, as an action has, or calls a whole workflow.
    let steps = (jobs.iter().copied().chain([&file["runs"]]))
        .flat_map(|of| of["steps"].as_array().into_iter().flatten());
    let packages = (jobs.iter().copied().chain(steps))
        .filter_map(|one| step(one["uses"].as_str()?, text))
        .collect();
    Ok(Lock {
        packages,
        ..Lock::default()
    })
}

fn step(value: &str, text: &str) -> Option<Package> {
    let (name, reference) = value.trim().rsplit_once('@')?;
    // A folder of the project itself and an image are in nobody's repository.
    if name.starts_with(['.', '$', '/']) || name.contains("://") || !name.contains('/') {
        return None;
    }
    let hash = reference.len() >= 40 && reference.bytes().all(|byte| byte.is_ascii_hexdigit());
    let version = match hash {
        true => said(value, text).unwrap_or_else(|| format!("commit {}", &reference[..HASH])),
        false => reference.to_owned(),
    };
    Some(Package {
        name: name.to_owned(),
        version,
        development: false,
        by: Some(name.to_owned()),
    })
}

/// The version in a comment behind a commit's hash, such as ` # v4.1.2` or ` # tag=v4`. Tools
/// that raise the hash keep it up to date.
fn said(value: &str, text: &str) -> Option<String> {
    let mut comments =
        (text.lines()).filter_map(|line| Some(line.split_once(value)?.1.split_once('#')?.1));
    let is_version = |word: &&str| {
        let loose = stands_for(Language::GithubActions, word);
        (word.starts_with('v') || word.contains('.')) && loose.as_deref() != Some("any version")
    };
    let mut words = comments
        .next()?
        .split(|c: char| c.is_whitespace() || "@=:,;()[]".contains(c));
    words.find(is_version).map(str::to_owned)
}

/// The steps in `.github/workflows/actions.lock` that no workflow's own line says as much of:
/// those that another step takes in, and the tag of a commit. The others are read where they
/// stand, so a lockfile that is behind its workflows hides nothing.
pub(super) fn lock(text: &str) -> Result<Lock, String> {
    let file = yaml::read(text)?;
    let version = file["version"].as_str().unwrap_or_default();
    if !version.starts_with("v0.") {
        return Err(format!("its version `{version}` is not one fastgate reads"));
    }
    let steps = file["dependencies"]
        .as_object()
        .ok_or("it holds no steps")?;
    let (mut graph, mut at) = (Graph::default(), HashMap::new());
    for (key, entry) in steps {
        let (name, reference) = key
            .rsplit_once('@')
            .ok_or_else(|| format!("it holds `{key}`"))?;
        let tag = entry["ref"].as_str().unwrap_or(reference);
        at.insert(key.as_str(), graph.add(name, tag, From::Registry));
    }
    let workflows = file["workflows"].as_object().into_iter();
    let named: BTreeSet<&str> = workflows.flat_map(Map::values).flat_map(texts).collect();
    let project = graph.add("", "", From::Project);
    let own = named.iter().map(|need| (project, *need));
    let deep = steps.iter().flat_map(|(key, entry)| {
        let by = at[key.as_str()];
        texts(&entry["uses"]).map(move |need| (by, need))
    });
    for (by, need) in own.chain(deep) {
        if let Some(to) = at.get(need) {
            graph.link(by, *to, false);
        }
    }
    let mut lock = graph.lock(None);
    lock.packages
        .retain(|step| !named.contains(&*format!("{}@{}", step.name, step.version)));
    Ok(lock)
}

fn texts(list: &Value) -> impl Iterator<Item = &str> {
    (list.as_array().into_iter().flatten()).filter_map(Value::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(lock: &Lock) -> Vec<(&str, &str, Option<&str>)> {
        (lock.packages.iter())
            .map(|p| (p.name.as_str(), p.version.as_str(), p.by.as_deref()))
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
      - uses: by/other@0123456789abcdef0123456789abcdef01234567 # zizmor: ignore[x]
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
        let lock = uses(WORKFLOW).expect("reads");
        let expected = [
            ("some/repo/.github/workflows/all.yml", "v1.2"),
            ("actions/checkout", "v7.0.1"),
            ("Some/Tool/sub", "v4"),
            ("by/hash", "v2.10.1"),
            ("by/other", "commit 0123456789ab"),
            ("some/branch", "main"),
            ("by/renovate", "v3"),
        ];
        assert_eq!(seen(&lock), expected.map(|(name, tag)| (name, tag, Some(name))));
        let action = "runs:\n  using: composite\n  steps:\n    - uses: a/b@v1.0.0\n";
        let lock = uses(action).expect("reads");
        assert_eq!(seen(&lock), [("a/b", "v1.0.0", Some("a/b"))]);
        assert_eq!(uses("name: a tool\n").expect("reads").packages, []);
        assert!(uses("jobs: [").is_err());
    }

    #[test]
    fn the_lockfile_adds_what_a_step_takes_in_and_the_tag_of_a_commit() {
        let text = r"
version: 'v0.0.3'
workflows:
    '.github/workflows/ci.yml':
        - 'some/tool@v4'
        - 'by/hash@0123456789abcdef0123456789abcdef01234567'
dependencies:
    'some/tool@v4':
        ref: 'v4'
        uses:
            - 'deep/one@fedcba9876543210fedcba9876543210fedcba98'
    'by/hash@0123456789abcdef0123456789abcdef01234567':
        ref: 'v2.10.1'
    'deep/one@fedcba9876543210fedcba9876543210fedcba98':
        ref: 'v1.0.0'
        uses:
            - 'deep/two@main'
    'deep/two@main':
        ref: 'main'
";
        let expected = [
            ("by/hash", "v2.10.1", Some("by/hash")),
            ("deep/one", "v1.0.0", Some("some/tool")),
            ("deep/two", "main", Some("some/tool")),
        ];
        assert_eq!(seen(&lock(text).expect("reads")), expected);
        for broken in ["version: 'v9.0.0'\ndependencies: {}\n", "<<<<<<< HEAD"] {
            assert!(lock(broken).is_err(), "{broken}");
        }
    }
}
