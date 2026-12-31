//! Names what a project takes from outside in a form that no list here is held against, so that a
//! form nobody reads never looks clean. A count needs no version, so lines are read as text.

use crate::check::LONGEST;
use crate::lockfile;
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

/// Each form among `files`, the project's paths, with how many there are: `11 images`.
pub(crate) fn forms(root: &Path, files: &[String], excluded: impl Fn(&str) -> bool) -> Vec<String> {
    let (mut images, mut copied, mut listed) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let mut others = 0;
    let read = |path: &str| {
        let bytes = regular::read(&root.join(path), LONGEST).ok().flatten();
        String::from_utf8_lossy(&bytes.unwrap_or_default()).into_owned()
    };
    for path in files.iter().filter(|path| !excluded(path)) {
        if let Some((folder, library)) = copied_in(path) {
            // Go and Cargo write such a list where a lockfile names the copies, so they are
            // checked there.
            if library.ends_with("/modules.txt") {
                listed.insert(folder);
            } else if path.ends_with("/.cargo-checksum.json") {
                listed.insert(library);
            }
            if library != path || CODE.iter().any(|end| path.ends_with(end)) {
                copied.insert(library.to_owned());
            }
        } else if path == ".gitmodules" {
            let text = read(path);
            let folders = text.lines().filter_map(|line| line.split_once('='));
            let folders =
                folders.filter(|(key, folder)| key.trim() == "path" && !excluded(folder.trim()));
            copied.extend(folders.map(|(_, folder)| folder.trim().to_owned()));
        } else {
            let other = is_other_ci(path);
            others += usize::from(other);
            let ci = other || lockfile::kind(path).is_some_and(|(language, _)| language.is_ci());
            if is_recipe(path) {
                images_of_recipe(&read(path), &mut images);
            } else if ci || is_compose(path) {
                images_of(&read(path), &mut images);
            }
        }
    }
    copied.retain(|library| {
        let folder = library.rsplit_once('/').map_or("", |(folder, _)| folder);
        !listed.contains(library.as_str()) && !listed.contains(folder)
    });
    let forms = [
        (images.len(), "image", "images"),
        (copied.len(), "copied library", "copied libraries"),
        (
            others,
            "file of a CI system that has no reader here",
            "files of CI systems that have no reader here",
        ),
    ];
    (forms.into_iter())
        .filter(|(count, ..)| *count > 0)
        .map(|(count, one, many)| format!("{count} {}", if count == 1 { one } else { many }))
        .collect()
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

fn is_other_ci(path: &str) -> bool {
    let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
    let stem = name.strip_suffix(".yml").or(name.strip_suffix(".yaml"));
    let own = stem.unwrap_or(name).trim_start_matches('.');
    let own = OTHER_CI.contains(&own) && (stem.is_some() || name == "Jenkinsfile");
    own || (stem.is_some() && OTHER_CI_IN.contains(&folder))
}

/// `Dockerfile`, `Dockerfile.dev`, `web.dockerfile`, `Containerfile`.
fn is_recipe(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let recipe = |part: &str| {
        part.eq_ignore_ascii_case("dockerfile") || part.eq_ignore_ascii_case("containerfile")
    };
    name.split(['.', '-']).any(recipe)
}

fn is_compose(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let compose = name.starts_with("docker-compose") || name.starts_with("compose.");
    compose && (name.ends_with(".yml") || name.ends_with(".yaml"))
}

/// The images of `FROM rust:1 AS build` and `COPY --from=node:24`. A stage has a plain name.
fn images_of_recipe(text: &str, images: &mut BTreeSet<String>) {
    let mut stages = BTreeSet::from(["scratch"]);
    for line in text
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
    {
        let (flags, words): (Vec<_>, Vec<_>) = line
            .split_whitespace()
            .partition(|word| word.starts_with("--"));
        let from = flags.iter().filter_map(|flag| flag.strip_prefix("--from="));
        images.extend(
            from.filter(|from| from.contains([':', '/']))
                .map(str::to_owned),
        );
        if let [from, image, rest @ ..] = &words[..]
            && from.eq_ignore_ascii_case("from")
        {
            if !stages.contains(image) {
                images.insert((*image).to_owned());
            }
            // `AS build`
            stages.extend(rest.get(1));
        }
    }
}

/// The images of `image: postgres:17`, `container: node:24` and `uses: docker://alpine:3`.
fn images_of(text: &str, images: &mut BTreeSet<String>) {
    for line in text
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
    {
        let words = line.split_whitespace();
        let words = words.map(|word| word.trim_matches(['"', '\'', '{', '}', ',']));
        let words: Vec<&str> = words.filter(|word| !word.is_empty()).collect();
        for pair in words.windows(2) {
            let (key, image) = (pair[0], pair[1]);
            let is_image = match key {
                // An action names its own recipe here too.
                "image:" | "container:" => {
                    !image.starts_with('#') && !image.ends_with(':') && !is_recipe(image)
                }
                "uses:" => image.starts_with("docker://"),
                _ => false,
            };
            if is_image {
                images.insert(image.trim_start_matches("docker://").to_owned());
            }
        }
    }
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
        forms(root.path(), &paths, |path| path.starts_with("left/"))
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
                        b:\n    container: { image: node:22 }\n";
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
