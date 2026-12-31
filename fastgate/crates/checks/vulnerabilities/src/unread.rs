//! Names what a project takes from outside in a form that no list here is held against, so that a
//! form nobody reads never looks clean. A count needs no version, so lines are read as text.

use crate::check::LONGEST;
use fastgate_base::fs::regular;
use std::collections::BTreeSet;
use std::path::Path;

/// Files of CI systems that have no reader here, by their names without a dot before them and
/// without `.yml`, and folders that hold such files.
const OTHER_CI: [&str; 9] = [
    "Jenkinsfile",
    "appveyor",
    "azure-pipelines",
    "bitbucket-pipelines",
    "cirrus",
    "drone",
    "gitlab-ci",
    "travis",
    "woodpecker",
];
const OTHER_CI_IN: [&str; 6] = [
    ".azure-pipelines",
    ".buildkite",
    ".circleci",
    ".forgejo/workflows",
    ".gitea/workflows",
    ".woodpecker",
];

/// Folders where a project keeps other people's code, each library in a folder or a file.
const COPIED: [&str; 4] = ["vendor", "third_party", "third-party", "3rdparty"];

/// Ends of a file that is a library by itself. Any other beside the libraries is about them.
const CODE: [&str; 8] = [".js", ".css", ".h", ".hpp", ".c", ".cpp", ".py", ".jar"];

/// The forms found so far.
#[derive(Default)]
pub(crate) struct Forms {
    images: BTreeSet<String>,
    copied: BTreeSet<String>,
    others: usize,
}

impl Forms {
    /// Those among `files`, the project's paths, but for the images of a CI file that has a
    /// reader: the check reads it anyway and hands its text to `images_of`.
    pub(crate) fn of(root: &Path, files: &[String], excluded: impl Fn(&str) -> bool) -> Self {
        let (mut all, mut listed) = (Self::default(), BTreeSet::new());
        for path in files {
            if let Some((folder, library)) = copied_in(path) {
                listed.extend(listed_by(path, folder, library));
                let is_one = library != path || CODE.iter().any(|end| path.ends_with(end));
                if is_one && !all.copied.contains(library) && !excluded(path) {
                    all.copied.insert(library.to_owned());
                }
                continue;
            }
            let (folder, name) = path.rsplit_once('/').unwrap_or(("", path.as_str()));
            let (recipe, other) = (is_recipe(name), is_other_ci(folder, name));
            let modules = path == ".gitmodules";
            if !(recipe || other || modules || is_compose(name)) || excluded(path) {
                continue;
            }
            let bytes = regular::read(&root.join(path), LONGEST).ok().flatten();
            let bytes = bytes.unwrap_or_default();
            let text = String::from_utf8_lossy(&bytes);
            all.others += usize::from(other);
            if modules {
                let folders = submodules(&text).filter(|folder| !excluded(folder));
                all.copied.extend(folders.map(str::to_owned));
            } else if recipe {
                all.images_of_recipe(&text);
            } else {
                all.images_of(&text);
            }
        }
        all.copied.retain(|library| {
            let folder = library.rsplit_once('/').map_or("", |(folder, _)| folder);
            !listed.contains(library.as_str()) && !listed.contains(folder)
        });
        all
    }

    /// Each form with how many there are: `11 images`.
    pub(crate) fn named(&self) -> Vec<String> {
        let forms = [
            (self.images.len(), "image", "images"),
            (self.copied.len(), "copied library", "copied libraries"),
            (
                self.others,
                "file of a CI system that has no reader here",
                "files of CI systems that have no reader here",
            ),
        ];
        (forms.into_iter())
            .filter(|(count, ..)| *count > 0)
            .map(|(count, one, many)| format!("{count} {}", if count == 1 { one } else { many }))
            .collect()
    }

    /// The images of `FROM rust:1 AS build` and `COPY --from=node:24`. A stage has a plain name.
    fn images_of_recipe(&mut self, text: &str) {
        let mut stages = BTreeSet::from(["scratch"]);
        for line in text.lines().filter(|line| !is_comment(line)) {
            let (flags, words): (Vec<_>, Vec<_>) =
                (line.split_whitespace()).partition(|word| word.starts_with("--"));
            let from = flags.iter().filter_map(|flag| flag.strip_prefix("--from="));
            let from = from.filter(|from| from.contains([':', '/']));
            self.images.extend(from.map(str::to_owned));
            if let [from, image, rest @ ..] = &words[..]
                && from.eq_ignore_ascii_case("from")
            {
                if !stages.contains(image) {
                    self.images.insert((*image).to_owned());
                }
                // `AS build`
                stages.extend(rest.get(1));
            }
        }
    }

    /// The images of `image: postgres:17`, `container: node:24` and `uses: docker://alpine:3`.
    pub(crate) fn images_of(&mut self, text: &str) {
        const QUOTES: [char; 2] = ['"', '\''];
        for key in ["image: ", "container: ", "docker://"] {
            for (at, _) in text.match_indices(key) {
                let before = text[..at].rsplit('\n').next().unwrap_or_default();
                let after = text[at + key.len()..].lines().next().unwrap_or_default();
                let image = after.split_whitespace().next().unwrap_or_default();
                let image = image.trim_matches(['"', '\'', '{', '}', ',']);
                let is_key = match key {
                    "docker://" => before
                        .trim_end_matches(QUOTES)
                        .trim_end()
                        .ends_with("uses:"),
                    _ => before.is_empty() || before.ends_with([' ', '\t', '{', ',']),
                };
                // An action names its own recipe here too.
                let is_image =
                    !image.is_empty() && !image.starts_with('#') && !image.ends_with(':');
                if is_key && is_image && !is_comment(before) && !is_recipe(image) {
                    let image = image.trim_start_matches("docker://");
                    self.images.insert(image.to_owned());
                }
            }
        }
    }
}

fn is_comment(line: &str) -> bool {
    line.trim_start().starts_with('#')
}

/// The folders that `.gitmodules` names.
fn submodules(text: &str) -> impl Iterator<Item = &str> {
    let pairs = text.lines().filter_map(|line| line.split_once('='));
    let paths = pairs.filter(|(key, _)| key.trim() == "path");
    paths.map(|(_, folder)| folder.trim())
}

/// The outermost folder of other people's code that `path` is in, and the library's own path.
fn copied_in(path: &str) -> Option<(&str, &str)> {
    let mut at = 0;
    path.split('/').find(|name| {
        at += name.len() + 1;
        COPIED.contains(name)
    })?;
    let end = path.get(at..)?.find('/').map_or(path.len(), |end| at + end);
    Some((&path[..at - 1], &path[..end]))
}

/// The folder whose copies `path` lists. Go and Cargo write such a list where a lockfile names the
/// copies, so they are checked there.
fn listed_by<'a>(path: &str, folder: &'a str, library: &'a str) -> Option<&'a str> {
    if library.ends_with("/modules.txt") {
        return Some(folder);
    }
    path.ends_with("/.cargo-checksum.json").then_some(library)
}

fn is_other_ci(folder: &str, name: &str) -> bool {
    let stem = name.strip_suffix(".yml").or(name.strip_suffix(".yaml"));
    let own = stem.unwrap_or(name).trim_start_matches('.');
    let own = OTHER_CI.contains(&own) && (stem.is_some() || name == "Jenkinsfile");
    own || (stem.is_some() && OTHER_CI_IN.contains(&folder))
}

/// `Dockerfile`, `Dockerfile.dev`, `web.dockerfile`, `Containerfile`, also in a folder.
fn is_recipe(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let recipe = |part: &str| {
        part.eq_ignore_ascii_case("dockerfile") || part.eq_ignore_ascii_case("containerfile")
    };
    name.split(['.', '-']).any(recipe)
}

fn is_compose(name: &str) -> bool {
    let compose = name.starts_with("docker-compose") || name.starts_with("compose.");
    compose && (name.ends_with(".yml") || name.ends_with(".yaml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(files: &[(&str, &str)]) -> Vec<String> {
        let root = tempfile::tempdir().expect("a folder");
        for (path, text) in files {
            let path = root.path().join(path);
            std::fs::create_dir_all(path.parent().expect("a folder")).expect("made");
            std::fs::write(path, text).expect("written");
        }
        let paths: Vec<String> = files.iter().map(|(path, _)| (*path).to_owned()).collect();
        let mut all = Forms::of(root.path(), &paths, |path| path.starts_with("left/"));
        for (_, text) in files
            .iter()
            .filter(|(path, _)| crate::lockfile::kind(path).is_some())
        {
            all.images_of(text);
        }
        all.named()
    }

    #[test]
    fn images_count_once_by_name_and_a_stage_of_a_recipe_is_none() {
        let recipe = "# Base image: rust:1.90 for all\nFROM --platform=linux/amd64 rust:1.90 AS build\n\
                      RUN make\nFROM build AS more\nFROM more\nFROM scratch\nfrom alpine:3\n\
                      COPY --from=build /a /a\nCOPY --from=ghcr.io/some/tool:0.5 /b /b\n# FROM old:1\n";
        let compose = "services:\n  db:\n    image: \"postgres:17\" # the newest\n  \
                       own:\n    build: .\n  two:\n    image: alpine:3\n";
        let workflow = "jobs:\n  a:\n    container: 'redis:8'\n    steps:\n      \
                        - uses: docker://deno:2\n      - run: from here import it\n  \
                        b:\n    container: { image: node:22 }\n    # image: old:1\n    env: { my-image: none:1 }\n";
        let files = [
            ("Dockerfile", recipe),
            ("deploy/compose.prod.yaml", compose),
            ("web/app.dockerfile", "FROM node:24\n"),
            ("left/Dockerfile", "FROM unseen:1\n"),
            ("docs/images.yml", "image: none:1\n"),
            ("tool/action.yml", "runs:\n  image: Dockerfile\n"),
            (".github/workflows/ci.yml", workflow),
        ];
        // rust, alpine, the tool, postgres, node twice, redis and deno.
        assert_eq!(found(&files), ["8 images"]);
    }

    #[test]
    fn a_copied_library_counts_once_and_one_that_a_lockfile_names_does_not() {
        let files = [
            ("third_party/zlib/zlib.h", ""),
            ("third_party/zlib/vendor/deep/a.c", ""),
            ("third_party/README.md", ""),
            ("third_party/rust/serde/.cargo-checksum.json", ""),
            ("web/vendor/chart.min.js", ""),
            ("vendor/modules.txt", ""),
            ("vendor/example.org/a/a.go", ""),
            ("src/vendor.rs", ""),
            (
                ".gitmodules",
                "[submodule \"x\"]\n\tpath = libs/x\n\turl = ../x\n",
            ),
        ];
        // zlib, the chart and the submodule.
        assert_eq!(found(&files), ["3 copied libraries"]);
    }

    #[test]
    fn a_ci_system_without_a_reader_is_named() {
        let files = [
            (".gitlab-ci.yml", ""),
            (".forgejo/workflows/ci.yaml", ""),
            ("ci/Jenkinsfile", ""),
            ("docs/travis.md", ""),
            ("src/drone", ""),
        ];
        assert_eq!(
            found(&files),
            ["3 files of CI systems that have no reader here"]
        );
    }
}
