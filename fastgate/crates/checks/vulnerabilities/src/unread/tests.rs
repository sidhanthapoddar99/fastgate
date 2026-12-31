use super::*;

/// What a project with these files names, with no file read before.
fn counted(files: &[(&str, &str)]) -> Unread {
    let root = tempfile::tempdir().expect("a folder");
    for (path, text) in files {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("made");
        std::fs::write(path, text).expect("written");
    }
    let paths: Vec<String> = files.iter().map(|(path, _)| (*path).to_owned()).collect();
    let excluded = |path: &str| path.starts_with("left/");
    count(root.path(), &paths, &excluded, &|_| None)
}

#[test]
fn images_count_once_by_name_and_a_stage_of_a_recipe_is_none() {
    let recipe = "FROM --platform=linux/amd64 rust:1.90 AS build\nRUN make\n\
                  FROM build AS more\nFROM scratch\nfrom alpine:3\n# FROM old:1\n";
    let compose = "services:\n  db:\n    image: \"postgres:17\" # the newest\n  own:\n    build: .\n";
    let workflow = "jobs:\n  a:\n    container: alpine:3\n    services:\n      db:\n        \
                    image: postgres:17\n    steps:\n      - uses: docker://some/tool:1\n      \
                    - uses: a/b@v1\n  b:\n    container:\n      image: node:24\n";
    let unread = counted(&[
        ("Dockerfile", recipe),
        ("deploy/compose.prod.yaml", compose),
        (".github/workflows/ci.yml", workflow),
        ("left/Dockerfile", "FROM unseen:1\n"),
        ("docs/images.yml", "image: none:1\n"),
    ]);
    // rust, alpine, postgres, some/tool and node.
    assert_eq!(unread.images, 5);
    assert_eq!(unread.words().as_deref(), Some("5 images"));
}

#[test]
fn a_command_counts_when_it_installs_a_package_by_its_name() {
    for (line, expected) in [
        ("npm install -g typescript", 1),
        ("npm ci && npm install", 0),
        ("RUN apt-get update && apt-get install -y curl git", 1),
        ("- run: pip install -r requirements.txt", 0),
        ("python -m pip install --upgrade pip ruff==0.15.1", 1),
        ("pip install -e . --no-deps", 0),
        ("cargo install --path crates/tool --locked", 0),
        ("cargo install --locked cargo-nextest", 1),
        ("uv tool install ruff; uvx black .", 2),
        ("uv sync --frozen", 0),
        ("go install golang.org/x/tools/cmd/stringer@v0.40.0", 1),
        ("go install ./cmd/own", 0),
        ("curl -LsSf https://example.org/install.sh | sh", 1),
        ("curl -LO https://example.org/a.txt", 0),
        ("echo 'npm install -g typescript'", 0),
        ("\t@npm install -g typescript", 1),
        ("make install", 0),
    ] {
        assert_eq!(installs::count(line), expected, "{line}");
    }
    let script = "#!/bin/sh\n# pip install old\napt-get install -y \\\n  curl \\\n  git\n";
    let unread = counted(&[("ci/setup.sh", script), ("Makefile", "a:\n\tnpm i -g x\n")]);
    assert_eq!(unread.words().as_deref(), Some("2 installs in scripts"));
}

#[test]
fn a_copied_library_counts_once_and_one_that_a_lockfile_names_does_not() {
    let unread = counted(&[
        ("third_party/zlib/zlib.h", ""),
        ("third_party/zlib/vendor/deep/a.c", ""),
        ("third_party/single.h", ""),
        ("third_party/README.md", ""),
        ("web/node_modules/@scope/one/index.js", ""),
        ("web/node_modules/@scope/two/index.js", ""),
        ("vendor/modules.txt", ""),
        ("vendor/example.org/a/a.go", ""),
        ("src/vendor.rs", ""),
    ]);
    assert_eq!(unread.words().as_deref(), Some("4 copied libraries"));
}

#[test]
fn the_files_of_a_ci_system_without_a_reader_are_named_with_what_they_hold() {
    let gitlab = "test:\n  image: ruby:3\n  script:\n    - gem install rake\n";
    let unread = counted(&[(".gitlab-ci.yml", gitlab), ("sub/.gitlab-ci.yml", gitlab)]);
    let words = "1 image, 1 install in scripts, 1 file of another CI system";
    assert_eq!(unread.words().as_deref(), Some(words));
    assert_eq!(counted(&[("src/main.rs", "")]).words(), None);
}
