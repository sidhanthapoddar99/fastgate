//! The story's config files and their texts: the main one of each layer, and the others beside
//! them.

use super::{file, inside};
use crate::catalogue::{Layer, Source};

const PROJECT: &str = "\
# This project, for everyone. .fastgate/local/fastgate.yaml is yours alone.
min-version: 0.9.0

checks:
  limit: 6m
  case-limit: 5s
  parallel: false
  reuse: whole

vulnerabilities:
  accept:
    - id: RUSTSEC-2027-0001
      reason: no fixed version yet
      until: 2027-03-01
";

const LOCAL: &str = "\
checks:
  limit: 4m
";

const GLOBAL: &str = "\
# This computer, for every project.
show-insights: false

reserve:
  cpu: 90%

retention:
  listed-runs: 2500
  old-builds-after-days: 2
";

const CORE: &str = "\
# The crates everything else is built from.
paths: [crates/**, Cargo.toml, Cargo.lock]
language: rust
";

const WEB: &str = "\
paths: [web/**, package.json]
language: typescript
";

const RUST: &str = "\
profile:
  debug: line-tables-only
";

const SKIPS: &str = "\
- case: crates/exec tests::kill_on_drop
  reason: flaky on the CI machine
  until: 2027-03-01
";

const MINE: &str = "\
test:
  unit:
    limit: 9m
";

/// Each other file: its layer, its place in the layer's folder, its role, keys and text.
const OTHERS: [(Layer, &str, &str, &[&str], &str); 5] = [
    (
        Layer::Project,
        "boundaries/core.yaml",
        "boundary",
        &["core.language", "core.paths"],
        CORE,
    ),
    (
        Layer::Project,
        "boundaries/web.yaml",
        "boundary",
        &["web.language", "web.paths"],
        WEB,
    ),
    (
        Layer::Project,
        "languages/rust.yaml",
        "language",
        &["languages.rust.profile.debug"],
        RUST,
    ),
    (Layer::Project, "skip.yaml", "skip list", &["skip"], SKIPS),
    (
        Layer::Local,
        "boundaries/web.yaml",
        "boundary",
        &["web.unit.limit"],
        MINE,
    ),
];

pub(super) fn sources() -> Vec<Source> {
    let each = OTHERS.iter().map(|(layer, place, role, keys, _)| Source {
        file: inside(*layer, place),
        role: (*role).to_owned(),
        layer: *layer,
        keys: keys.iter().map(|k| (*k).to_owned()).collect(),
    });
    each.collect()
}

/// The text of one of the story's config files; any other path is refused, as the program
/// refuses a file that is not the project's.
pub(crate) fn text(path: &str) -> Result<String, String> {
    let main = [
        (Layer::Global, GLOBAL),
        (Layer::Project, PROJECT),
        (Layer::Local, LOCAL),
    ];
    let main = main.iter().find(|(layer, _)| file(*layer) == path);
    let other = OTHERS.iter().find(|o| inside(o.0, o.1) == path);
    let text = main.map(|(_, text)| *text).or(other.map(|o| o.4));
    text.map(str::to_owned)
        .ok_or_else(|| format!("{path} is not one of this project's config files"))
}

#[cfg(test)]
mod tests {
    use super::super::story;
    use super::*;

    #[test]
    fn every_listed_file_has_a_text_and_no_other_does() {
        let listed = sources().into_iter().map(|s| s.file);
        let own = Layer::ALL.iter().map(|l| file(*l));
        for path in listed.chain(own) {
            assert!(text(&path).is_ok_and(|t| !t.is_empty()), "{path}");
        }
        let refused = text(&format!("{}/src/main.rs", super::super::ROOT));
        assert!(refused.is_err_and(|why| why.contains("is not one of")));
    }

    #[test]
    fn each_value_of_the_story_stands_on_its_line_of_its_file() {
        for entry in story().entries {
            for held in entry.set.iter().filter(|held| !held.file.is_empty()) {
                let (path, line) = held.file.rsplit_once(':').expect("a line");
                let text = text(path).expect("a file of the story");
                let line: usize = line.parse().expect("a number");
                let line = text.lines().nth(line - 1).unwrap_or_default();
                let name = entry.name.rsplit('.').next().expect("a name");
                assert!(line.trim().starts_with(&format!("{name}:")), "{line}");
            }
        }
    }
}
