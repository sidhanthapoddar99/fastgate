//! What stands for a target once a step that it needs ran after the run's first look at it. What
//! the step says it makes is let off, for the target that the step ran for and for each that shares
//! a build behind it. Whatever else moved meanwhile costs the pass, because the step may have read
//! it as it was.
use super::*;

const RUST: &str = "runner='rust'\npackages=['a']\ncache-inputs='declared'";
const COMMAND: &str = "runner='command'\ncommand=['sh','check']";

/// The targets `a` and `b` behind the step, and `lone` that does not need it, each with the
/// settings `runner`. All count `gen`, which Git ignores and the step says it makes.
fn checkout(runner: &str) -> Checkout {
    let names = ["a", "b", "lone"].map(str::to_owned).to_vec();
    let mut c = Checkout::new(names, |_| "seed");
    // The looks start no program, so any file stands for the interpreter.
    fs::hard_link(c.program("rustc"), c.program("sh")).unwrap();
    let root = c.loaded.root.clone();
    let target = |name: &str, needs: &str| {
        format!("[target.{name}]\nboundary='fixture'\n{runner}\nreads=['gen', 'kept']\n{needs}")
    };
    let config = format!(
        "[boundary.fixture]\npaths=['check*','seed']\n\
         [step.stage]\ncommand=['sh','prepare']\ninputs=['seed']\noutputs=['gen']\n{}{}{}",
        target("a", "needs=['stage']\n"),
        target("b", "needs=['stage']\n"),
        target("lone", ""),
    );
    fastgate_workspace::config::migrate::write_test_project(root.join("fastgate.toml"), config)
        .unwrap();
    for folder in ["kept", "node_modules/dep"] {
        fs::create_dir_all(root.join(folder)).unwrap();
    }
    for (path, text) in [
        ("prepare", "true\n"),
        ("check", "true\n"),
        ("seed", "good"),
        (".gitignore", "/gen\n/kept/\n/node_modules/\n"),
        (DEP, "{\"name\":\"dep\",\"version\":\"1.0.0\"}"),
        ("gen", "before the step"),
        ("kept/data", "data"),
    ] {
        c.write(path, text);
    }
    committed_checkout(&root);
    c.loaded = load(&LoadOptions::files_only(Find::Upward(root))).unwrap();
    c
}

const DEP: &str = "node_modules/dep/package.json";

impl Checkout {
    /// The stub `name` on the search path of the targets.
    fn program(&self, name: &str) -> std::path::PathBuf {
        let name = format!("{name}{}", std::env::consts::EXE_SUFFIX);
        self.dir.path().join("bin").join(name)
    }
}

/// The targets that store their pass when each used a build of another target, which began after
/// the step, and `after` came between that build and their turn.
fn shared(after: impl FnOnce(&Checkout)) -> Vec<String> {
    let c = checkout(RUST);
    let names = ["a", "b", "lone"].map(str::to_owned);
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim("run");
    let mut run = c.run(&c.home, &dir, &languages);
    let asked = c.asked(&names);
    run.prepare_starting_snapshots(&asked);
    let behind = asked[..2].iter().cloned();
    let waiting: Vec<_> = behind.map(|(name, env)| (name, env, Vec::new())).collect();
    run.look_before_step(&waiting);
    c.write("gen", "what the step left");
    run.step_ran("stage");
    run.look_past_step(waiting);
    after(&c);
    run.look_up(asked, &[]);
    let mut report = passing_report(&["a", "b", "lone"]);
    for target in &mut report.targets {
        target.shared_build = Some(crate::contract::SharedBuild {
            compiler: Some("rustc 1.100.1".into()),
            made: None,
            waited: std::time::Duration::ZERO,
        });
    }
    let notes = run.finish(&report, Ok(())).notes;
    let stored = |name: &String| notes[name].why.contains("a verified pass was stored");
    names.into_iter().filter(stored).collect()
}

#[test]
fn a_shared_build_starts_from_what_the_step_left_for_the_targets_behind_it_alone() {
    assert_eq!(shared(|_| {}), ["a", "b"]);
}

#[test]
fn an_edit_of_the_steps_output_after_the_step_costs_every_pass() {
    assert_eq!(shared(|c| c.write("gen", "edited by hand")), [""; 0]);
}

/// Why the target that the step ran for did or did not store its pass, when `meanwhile` came while
/// the step ran, after the step had read its inputs. A later run reuses exactly what was stored.
#[track_caller]
fn stores(is: bool, what: &str, meanwhile: impl FnOnce(&Checkout)) {
    let c = checkout(COMMAND);
    let languages = Languages::new();
    let dir = c.claim("run");
    let mut run = c.run(&c.home, &dir, &languages);
    let asked = c.asked(&["a".to_owned()]);
    assert!(run.look_up(asked.clone(), &[]).reused.is_empty());
    c.write("gen", "what the step left");
    meanwhile(&c);
    run.step_ran("stage");
    assert!(run.look_up_after_steps("a").is_none(), "{what}");
    let why = run.finish(&passing_report(&["a"]), Ok(())).notes["a"]
        .why
        .clone();
    assert_eq!(
        why.contains("a verified pass was stored"),
        is,
        "{what}: {why}"
    );
    let dir = c.claim("next");
    let mut next = c.run(&c.home, &dir, &languages);
    let reused = next.look_up(asked, &[]).reused;
    assert_eq!(!reused.is_empty(), is, "{what}: {why}");
}

#[test]
fn a_target_stores_its_pass_for_what_its_step_made() {
    stores(true, "the step alone", |_| {});
}

#[test]
fn what_else_moved_while_the_step_ran_costs_the_pass() {
    stores(false, "an input", |c| c.write("seed", "saved again"));
    stores(false, "an input with the same text", |c| {
        c.write("seed", "good")
    });
    stores(false, "a new input", |c| c.write("check.new", "new"));
    stores(false, "a tool", |c| {
        fs::write(c.program("sh"), "another version").unwrap();
    });
    stores(false, "a file that Git ignores", |c| {
        c.write("kept/data", "other");
    });
    stores(false, "a file that came and went", |c| {
        c.write("kept/brief", "seen by the step");
        fs::remove_file(c.loaded.root.join("kept/brief")).unwrap();
    });
    let newer = "{\"name\":\"dep\",\"version\":\"2.0.0\"}";
    stores(false, "a package", |c| c.write(DEP, newer));
}
