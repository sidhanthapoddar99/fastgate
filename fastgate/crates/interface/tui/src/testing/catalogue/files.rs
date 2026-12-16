//! The story project's config files and their texts: the three a person edits by key, and the
//! others the project reads with them.

use super::{ROOT, file};
use crate::catalogue::{Layer, Source};

const PROJECT: &str = "\
# fastgate's settings for this project; fastgate.local.toml beside it is yours alone.
[boundaries]
docs = \"exclude\"

[general]
include = [\"ci/fastgate.ci.toml\"]

[boundary.fastgate]
paths = [\"crates/**\", \"Cargo.toml\", \"Cargo.lock\"]

[boundary.core]
paths = \"fastgate.file\"
ignore = \"fastgate.file\"

[boundary.web]
paths = [\"web/**\", \"package.json\"]

[target.fastgate]
boundary = \"fastgate\"
runner = \"cargo\"

[test]
budget = \"6m\"

[rust.test]
doctests = false

[[rule]]
paths = [\"docs/**\"]
targets = []

[[rule]]
paths = [\"web/**\"]
targets = [\"web\"]
";

const LOCAL: &str = "\
[test]
budget = \"4m\"

[lint]
fix = true
";

const GLOBAL: &str = "\
theme = \"dusk\"
ram.budget = \"12GiB\"

[retention]
clean-old-builds = 2

[log]
keep = 100
";

const INCLUDE: &str = "\
# The CI machine's settings, which every checkout reads too.
[test]
retries = 1
";

const TARGET: &str = "\
[target.web]
boundary = \"web\"
runner = \"vitest\"
";

const SKIPS: &str = "\
[[skip]]
target = \"fastgate\"
case = \"crates/exec tests::kill_on_drop\"
reason = \"flaky on the CI machine\"
until = 2027-03-01
";

const SETTINGS: &str = "\
# The settings of boundary core. fastgate.toml points here for the keys it marks.
[paths]
crates/core/**
Cargo.toml

[ignore]
src/gen/**
";

const MINE: &str = "\
[target.web]
runner = \"jest\"
";

/// Each other file: its place under the root, role, layer, keys and text.
const OTHERS: [(&str, &str, Layer, &[&str], &str); 5] = [
    (
        "ci/fastgate.ci.toml",
        "include",
        Layer::Project,
        &["test.retries"],
        INCLUDE,
    ),
    (
        ".fastgate/targets/web.toml",
        "target file",
        Layer::Project,
        &["target.web.boundary", "target.web.runner"],
        TARGET,
    ),
    (
        ".fastgate/skip.toml",
        "skip list",
        Layer::Project,
        &["skip"],
        SKIPS,
    ),
    (
        ".fastgate/boundaries/core/settings",
        "boundary settings",
        Layer::Project,
        &["boundary.core.paths", "boundary.core.ignore"],
        SETTINGS,
    ),
    (
        ".fastgate/local/mine.toml",
        "local file",
        Layer::Local,
        &["target.web.runner"],
        MINE,
    ),
];

pub(super) fn sources() -> Vec<Source> {
    let each = OTHERS.iter().map(|(place, role, layer, keys, _)| Source {
        file: format!("{ROOT}/{place}"),
        role: (*role).to_owned(),
        layer: *layer,
        keys: keys.iter().map(|k| (*k).to_owned()).collect(),
    });
    each.collect()
}

/// The text of one of the story's config files; any other path is refused, as the program
/// refuses a file that is not the project's.
pub(crate) fn text(path: &str) -> Result<String, String> {
    let own = [
        (Layer::Global, GLOBAL),
        (Layer::Project, PROJECT),
        (Layer::Local, LOCAL),
    ];
    let own = own
        .into_iter()
        .find(|(l, _)| file(*l) == path)
        .map(|(_, t)| t);
    let other = OTHERS
        .iter()
        .find(|o| format!("{ROOT}/{}", o.0) == path)
        .map(|o| o.4);
    own.or(other)
        .map(str::to_owned)
        .ok_or_else(|| format!("{path} is not one of this project's config files"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_file_has_a_text_and_no_other_does() {
        let listed = sources().into_iter().map(|s| s.file);
        let own = Layer::ALL.iter().map(|l| file(*l));
        for path in listed.chain(own) {
            assert!(text(&path).is_ok_and(|t| !t.is_empty()), "{path}");
        }
        let refused = text(&format!("{ROOT}/src/main.rs")).expect_err("not a config file");
        assert!(refused.contains("is not one of"), "{refused}");
    }
}
