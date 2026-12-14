//! Every starter config the fastgate skill ships loads through the real config loader and passes
//! `fastgate check` with no error and no warning on a tree of the shape it describes. A template
//! that drifts from the program, or a new template without a tree here, fails this test.

use crate::common::{Sample, code, git, write};
use fastgate_workspace::config::{Find, LoadOptions, PROJECT_FILE, load};
use std::fs;
use std::path::{Path, PathBuf};

/// The files each template's rules expect, as (path, contents). Manifests that `check` parses are
/// real; the rest only need to exist and be tracked.
const TREES: &[(&str, &[(&str, &str)])] = &[(
    "monorepo",
    &[
        ("apps/web/package.json", "{\"name\": \"web\"}\n"),
        ("apps/web/bun.lock", "{}\n"),
        ("apps/web/src/index.ts", "export {};\n"),
        ("apps/web/src/index.test.ts", "export {};\n"),
        ("services/api/pyproject.toml", "[project]\nname = \"api\"\n"),
        ("services/api/uv.lock", "version = 1\n"),
        ("services/api/src/api/__init__.py", "\n"),
        ("services/api/tests/test_api.py", "\n"),
        ("schema/user.json", "{}\n"),
        (".mise.toml", "[tools]\n"),
        ("README.md", "# mono\n"),
    ],
)];

#[test]
fn every_template_has_a_tree_and_every_tree_a_template() {
    let mut shipped: Vec<String> = fs::read_dir(templates())
        .expect("the skill's templates folder")
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    shipped.sort_unstable();
    let known: Vec<&str> = TREES.iter().map(|(name, _)| *name).collect();
    assert_eq!(shipped, known);
}

#[test]
fn every_template_loads_and_checks_clean_on_its_tree() {
    for (name, files) in TREES {
        let source = templates().join(name).join(PROJECT_FILE);
        let text = fs::read_to_string(&source).unwrap_or_else(|e| panic!("{name}: {e}"));
        let sample = Sample::new();
        let root = sample.dir.path();
        fs::write(root.join(PROJECT_FILE), &text).unwrap();
        for (path, contents) in *files {
            write(root, path, contents);
        }
        git(root, &["add", "-A"]);
        git(root, &["commit", "-q", "-m", name]);

        let loaded = load(&LoadOptions::files_only(Find::File(
            root.join(PROJECT_FILE),
        )))
        .unwrap_or_else(|e| panic!("{name}: the loader refused the template: {e:?}"));
        assert!(
            !loaded.project.target.is_empty(),
            "{name}: the template names no target"
        );

        let (doc, out) = sample.json(&["check"]);
        assert_eq!(code(&out), 0, "{name}: {doc:#}");
        assert_eq!(
            doc["diagnostics"],
            serde_json::json!([]),
            "{name}: a template must check with no warning"
        );
    }
}

fn templates() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../skills/fastgate/templates")
}
