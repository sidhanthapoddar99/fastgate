//! What a Python script imports counts as the script does.

use super::{checkout, from};
use std::path::PathBuf;

#[test]
fn a_module_of_the_project_counts_with_each_that_it_imports() {
    let dir = checkout(&[
        (
            "tools/run.py",
            "import os, lib\nfrom shared.words import say\n",
        ),
        ("tools/lib.py", "from . import near\n"),
        ("tools/near.py", ""),
        ("tools/far.py", ""),
        ("shared/__init__.py", ""),
        ("shared/words.py", "say = print\n"),
        ("pkg/__init__.py", ""),
        ("pkg/mod.py", "from .part import x\n"),
        ("pkg/part.py", "x = 1\n"),
    ]);
    let counted = |argv: &[&str]| {
        let found = from(dir.path(), "", argv).expect("a reach");
        let mut found: Vec<PathBuf> = found.sources.into_iter().collect();
        found.sort();
        found
    };
    let named = |paths: &[&str]| paths.iter().map(PathBuf::from).collect::<Vec<_>>();
    assert_eq!(
        counted(&["python3", "tools/run.py"]),
        named(&[
            "shared/__init__.py",
            "shared/words.py",
            "tools/lib.py",
            "tools/near.py",
            "tools/run.py",
        ])
    );
    assert_eq!(
        counted(&["uv", "run", "python", "-m", "pkg.mod"]),
        named(&["pkg/__init__.py", "pkg/mod.py", "pkg/part.py"])
    );
}
