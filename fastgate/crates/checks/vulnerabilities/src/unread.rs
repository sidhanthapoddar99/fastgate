//! Names what a project takes from outside in a form that no list here is held against, so that a
//! form nobody reads never looks clean. A count needs no version, so lines are read as text.

use crate::check::LONGEST;
use crate::lockfile;
use fastgate_base::fs::regular;
use std::collections::BTreeSet;
use std::path::Path;

/// Files of CI systems that have no reader here.
const OTHER_CI: [&str; 7] = [
    ".gitlab-ci.yml",
    ".circleci/config.yml",
    ".travis.yml",
    ".buildkite/pipeline.yml",
    "azure-pipelines.yml",
    "bitbucket-pipelines.yml",
    "Jenkinsfile",
];

/// Folders where a project keeps other people's code, each library in a folder of its own.
const COPIED: [&str; 4] = ["vendor", "third_party", "third-party", "3rdparty"];

/// Each form among `files`, the project's paths, with how many there are: `11 images`.
pub(crate) fn forms(root: &Path, files: &[String], excluded: impl Fn(&str) -> bool) -> Vec<String> {
    let (mut images, mut copied, mut listed) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let mut others = 0;
    for path in files.iter().filter(|path| !excluded(path)) {
        if let Some((folder, inside)) = copied_in(path) {
            // Go and Cargo write such a list where a lockfile names the copies, so they are
            // checked there.
            if inside == "modules.txt" || inside.ends_with("/.cargo-checksum.json") {
                listed.insert(folder);
            }
            copied.extend((inside.split_once('/')).map(|(library, _)| (folder, library)));
            continue;
        }
        let other = OTHER_CI.contains(&path.as_str());
        others += usize::from(other);
        let ci = other || lockfile::kind(path).is_some_and(|(language, _)| language.is_ci());
        if (ci || names_images(path))
            && let Ok(Some(bytes)) = regular::read(&root.join(path), LONGEST)
        {
            images_of(&String::from_utf8_lossy(&bytes), is_recipe(path), &mut images);
        }
    }
    copied.retain(|(folder, _)| !listed.contains(folder));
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

/// The outermost folder of other people's code that `path` is in, and the path from there.
fn copied_in(path: &str) -> Option<(&str, &str)> {
    let mut at = 0;
    path.split('/').find(|name| {
        at += name.len() + 1;
        COPIED.contains(name)
    })?;
    path.split_at_checked(at)
}

fn is_recipe(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    (name.split('.')).any(|part| matches!(part, "Dockerfile" | "Containerfile"))
}

/// Whether it is a recipe of an image or a file of Compose.
fn names_images(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    let compose = name.starts_with("docker-compose") || name.starts_with("compose.");
    is_recipe(path) || (compose && (name.ends_with(".yml") || name.ends_with(".yaml")))
}

/// The images of lines such as `FROM rust:1 AS build` in a recipe, and else of `image: postgres:17`,
/// `container: node:24` and `uses: docker://alpine:3`.
fn images_of(text: &str, recipe: bool, images: &mut BTreeSet<String>) {
    let mut stages = BTreeSet::from(["scratch"]);
    for line in text.lines() {
        let words = line.split_whitespace().map(|word| word.trim_matches(['"', '\'']));
        let mut words = words.skip_while(|word| *word == "-");
        let first = words.next().unwrap_or_default();
        let mut words = words.skip_while(|word| word.starts_with("--"));
        let Some(image) = words.next() else {
            continue;
        };
        let is_image = match first {
            _ if recipe => first.eq_ignore_ascii_case("from") && !stages.contains(image),
            // An action names its own recipe here too.
            "image:" | "container:" => !image.starts_with('#') && !is_recipe(image),
            "uses:" => image.starts_with("docker://"),
            _ => false,
        };
        if is_image {
            images.insert(image.trim_start_matches("docker://").to_owned());
        }
        if recipe {
            stages.extend(words.nth(1));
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
        let recipe = "FROM --platform=linux/amd64 rust:1.90 AS build\nRUN make\n\
                      FROM build AS more\nFROM more\nFROM scratch\nfrom alpine:3\n# FROM old:1\n";
        let compose = "services:\n  db:\n    image: \"postgres:17\" # the newest\n  \
                       own:\n    build: .\n  two:\n    image: alpine:3\n";
        let workflow = "jobs:\n  a:\n    container: 'redis:8'\n    services:\n    steps:\n      \
                        - uses: docker://deno:2\n      - run: from here import it\n";
        let files = [
            ("Dockerfile", recipe),
            ("deploy/compose.prod.yaml", compose),
            ("web/Dockerfile.dev", "FROM node:24\n"),
            ("left/Dockerfile", "FROM unseen:1\n"),
            ("docs/images.yml", "image: none:1\n"),
            ("tool/action.yml", "runs:\n  image: Dockerfile\n"),
            (".github/workflows/ci.yml", workflow),
        ];
        // rust, alpine, postgres, node, redis and deno.
        assert_eq!(found(&files), ["6 images"]);
    }

    #[test]
    fn a_copied_library_counts_once_and_one_that_a_lockfile_names_does_not() {
        let files = [
            ("third_party/zlib/zlib.h", ""),
            ("third_party/zlib/vendor/deep/a.c", ""),
            ("third_party/README.md", ""),
            ("web/vendor/chart/index.js", ""),
            ("vendor/modules.txt", ""),
            ("vendor/example.org/a/a.go", ""),
            ("src/vendor.rs", ""),
        ];
        assert_eq!(found(&files), ["2 copied libraries"]);
    }

    #[test]
    fn a_ci_system_without_a_reader_is_named() {
        let one = "1 file of a CI system that has no reader here";
        assert_eq!(found(&[(".gitlab-ci.yml", ""), ("src/a.rs", "")]), [one]);
    }
}
