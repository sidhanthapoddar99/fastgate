//! A recipe may read a Rust source and make a file that every package uses.

use super::*;

const BOTH: [&str; 2] = ["alpha", "beta"];

fn project() -> Project {
    let recipe = "\
run: [sh, -c, 'echo run >> .git/made && head -n 1 spec > generated']
reads: [spec, alpha/src/lib.rs]
writes: [generated]
";
    let app = format!("{APP}    recipes: [make]\n");
    let p = Project::with_config(&[
        ("fastgate.yaml", SETTINGS),
        ("boundaries/app.yaml", &app),
        ("recipes/make.yaml", recipe),
    ]);
    p.sample.write(".gitignore", "/target\n/generated\n");
    p.sample.write("spec", "first\n");
    commit(p.root(), "the input and output");
    p
}

#[test]
fn a_recipe_with_equal_bytes_adds_no_packages_to_an_independent_edit() {
    let p = project();
    p.edit("alpha", "without a previous pass");
    p.run(&CHANGED, &BOTH);
    p.run(&WHOLE, &[]);
    commit(p.root(), "the first whole pass");
    let made = || {
        fs::read_to_string(p.git.join("made"))
            .unwrap()
            .lines()
            .count()
    };
    let before = made();
    p.sample.write("spec", "first\nnew comment\n");
    p.run(&CHANGED, &[]);
    p.edit("alpha", "new");
    p.run(&CHANGED, &["alpha"]);
    assert_eq!(made(), before + 2);
    p.run(&CHANGED, &[]);
    p.run(&WHOLE, &BOTH);
    p.edit("alpha", "again");
    p.sample.write("spec", "second\n");
    p.run(&CHANGED, &BOTH);
    let output = fs::read_to_string(p.root().join("generated")).unwrap();
    assert_eq!(output, "second\n");
    p.run(&WHOLE, &[]);
    p.edit("alpha", "another edit");
    p.gate(&["alpha"]);
    p.edit("alpha", "without a lookup");
    p.run(&["--changed", "HEAD", "--no-cache"], &BOTH);

    // The same rule holds when Cargo has to build the declared feature set.
    let app = format!("{APP}    recipes: [make]\n    features: [alpha/extra]\n");
    p.sample.write(".fastgate/boundaries/app.yaml", &app);
    let manifest = p.root().join("alpha/Cargo.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(manifest, text + "[features]\nextra = []\n").unwrap();
    commit(p.root(), "the same recipe in a featured group");
    p.run(&WHOLE, &BOTH);
    p.edit("alpha", "with a feature");
    p.run(&CHANGED, &["alpha"]);
}
