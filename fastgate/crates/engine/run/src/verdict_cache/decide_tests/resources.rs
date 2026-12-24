use super::*;
use std::os::unix::fs::PermissionsExt;

fn fixture() -> Checkout {
    let mut c = Checkout::new(
        vec!["mail".into(), "copy".into(), "plain".into()],
        |_| "note",
    );
    fs::create_dir_all(c.loaded.root.join(".fastgate/resources/team")).unwrap();
    c.write(
        ".fastgate/resources/team/inbox.yaml",
        "inputs: []\nstart: [{run: [mail, serve]}]\nstop: []",
    );
    for name in ["mail", "copy"] {
        let file = format!(".fastgate/boundaries/{name}-src.toml");
        let text = fs::read_to_string(c.loaded.root.join(&file)).unwrap();
        c.write(&file, &format!("resources=['inbox']\n{text}"));
    }
    committed_checkout(&c.loaded.root);
    c.loaded = load(&c.loaded.options).unwrap();
    c
}

fn reused(c: &Checkout, at: &str, between: impl FnOnce()) -> Vec<String> {
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim(at);
    let mut run = c.run(&c.home, &dir, &languages);
    run.decide_all_with(&c.asked(&c.names), between)
        .reused
        .into_keys()
        .collect()
}

#[test]
fn a_command_resource_without_evidence_cannot_credit_the_consumer() {
    let c = fixture();
    c.prime(&["plain".into()]);
    assert_eq!(reused(&c, "no-proof", || {}), ["plain"]);
}

fn recipe(text: &str) -> Checkout {
    let mut c = fixture();
    c.write(".fastgate/resources/team/inbox.yaml", text);
    c.write("seed.sql", "one");
    c.write("implicit.txt", "one");
    c.write(".gitignore", "generated/\n");
    fs::create_dir_all(c.loaded.root.join("generated")).unwrap();
    c.write("generated/data.sql", "one");
    committed_checkout(&c.loaded.root);
    c.loaded = load(&c.loaded.options).unwrap();
    c
}

/// Programs and scripts that the commands of a resource can name.
fn tools(c: &Checkout) {
    for (file, text) in [
        ("seed", "#!/usr/bin/env seed-tool\n"),
        ("bin/seed-tool", "#!/bin/sh\n"),
        ("bin/retire-tool", "#!/bin/sh\n"),
        ("stop-{blue}.sh", "exit 0"),
        ("seed-{blue}.sh", "exit 0"),
        ("start-1048576.sh", "exit 0"),
    ] {
        let path = c.loaded.root.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    committed_checkout(&c.loaded.root);
}

/// No `inputs` name the file, only the command does, and the `PATH` is the step's own.
#[test]
fn a_file_that_a_command_names_in_any_way_changes_only_consumers() {
    let on_path = "env: {PATH: 'bin:/usr/bin:/bin'}";
    let start = "start: [{run: ['true']}]";
    for (file, steps) in [
        (
            "bin/retire-tool",
            format!("{start}\nstop: [{{run: [env, retire-tool], {on_path}}}]"),
        ),
        (
            "bin/retire-tool",
            format!("{start}\nstop: [{{run: [sh, -c, 'retire-tool'], {on_path}}}]"),
        ),
        (
            "stop-{blue}.sh",
            format!("{start}\nstop: [{{run: [sh, 'stop-{{{{blue}}}}.sh']}}]"),
        ),
        (
            "seed-{blue}.sh",
            "start: [{run: [sh, -c, 'sh \"seed-{{blue}}.sh\"']}]\nstop: []".to_owned(),
        ),
        (
            "start-1048576.sh",
            "memory: 1MiB\nstart: [{run: [sh, 'start-{memory}.sh']}]\nstop: []".to_owned(),
        ),
        (
            "bin/seed-tool",
            format!("start: [{{run: [./seed], {on_path}}}]\nstop: []"),
        ),
    ] {
        let c = recipe(&format!("inputs: []\n{steps}"));
        tools(&c);
        c.prime(&c.names);
        let all = ["copy", "mail", "plain"];
        assert_eq!(reused(&c, "same", || {}), all, "{steps}");
        let named = c.loaded.root.join(file);
        let text = fs::read_to_string(&named).unwrap();
        fs::write(&named, text + "\n# change\n").unwrap();
        assert_eq!(reused(&c, "change", || {}), ["plain"], "{steps}");
    }
}

#[test]
fn resource_declared_named_and_ignored_files_change_only_consumers() {
    let c = recipe(
        "inputs: ['*.sql', 'generated/*.sql']\nstart: [{run: [cat, '--read=implicit.txt']}]\nstop: []",
    );
    // Every resource depends on the whole folder of scripts, also on one that no command names.
    let scripts = c.loaded.root.join(".fastgate/resources/scripts/deep");
    fs::create_dir_all(&scripts).unwrap();
    c.write(".fastgate/resources/scripts/deep/hidden.sh", "one");
    committed_checkout(&c.loaded.root);
    c.prime(&c.names);
    let all = ["copy", "mail", "plain"];
    assert_eq!(reused(&c, "hit", || {}), all);
    let files = [
        "seed.sql",
        "implicit.txt",
        "generated/data.sql",
        ".fastgate/resources/scripts/deep/hidden.sh",
    ];
    for (index, path) in files.into_iter().enumerate() {
        c.write(path, "two");
        assert_eq!(
            reused(&c, &format!("changed-{index}"), || {}),
            ["plain"],
            "{path}"
        );
        c.write(path, "one");
    }
    for (index, path) in [
        "generated/new.sql",
        ".fastgate/resources/scripts/deep/more.sh",
    ]
    .into_iter()
    .enumerate()
    {
        c.write(path, "added");
        let at = format!("added-{index}");
        assert_eq!(reused(&c, &at, || {}), ["plain"], "{path}");
        fs::remove_file(c.loaded.root.join(path)).unwrap();
    }
    assert_eq!(reused(&c, "as before", || {}), all);
    fs::remove_file(scripts.join("hidden.sh")).unwrap();
    assert_eq!(reused(&c, "one less", || {}), ["plain"]);
}

#[test]
fn command_resource_cache_never_and_unpinned_fetch_are_never_credited() {
    for text in [
        "inputs: []\ncache: never\nstart: [{run: ['true']}]\nstop: []",
        "inputs: []\nstart: [{run: [sh, -c, 'curl https://example.invalid/data']}]\nstop: []",
        // Each copy could find another program in its own folder.
        "inputs: []\nstart: [{run: ['true'], env: {PATH: '{dir}:/usr/bin:/bin'}}]\nstop: []",
    ] {
        let c = recipe(text);
        let lang = StubRust::default();
        let languages = Languages::new().with(&lang);
        let dir = c.claim("miss");
        let mut run = c.run(&c.home, &dir, &languages);
        run.decide_all(&c.asked(&c.names));
        let report = run.finish(&passing_report(&c.names), Ok(()));
        assert!(!report.notes["mail"].why.contains("was stored"));
        assert_eq!(reused(&c, "again", || {}), ["plain"]);
    }
}

#[test]
fn inline_shell_file_and_later_named_argument_are_covered() {
    let c =
        recipe("inputs: []\nstart: [{run: [sh, -c, 'cat implicit.txt optional.txt']}]\nstop: []");
    c.prime(&c.names);
    assert_eq!(reused(&c, "same", || {}), ["copy", "mail", "plain"]);
    c.write("implicit.txt", "two");
    assert_eq!(reused(&c, "edit", || {}), ["plain"]);
    c.write("implicit.txt", "one");
    c.write("optional.txt", "added");
    assert_eq!(reused(&c, "add", || {}), ["plain"]);
}

struct Granted(Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>);
impl fastgate_resources::Journal for Granted {
    fn change(&self, _: Option<&str>, _: Option<&str>) -> Result<(), String> {
        panic!("lookup started a service")
    }
}
impl crate::session::ResourceGrant for Granted {
    fn owner(&self, _: &str) -> Result<fastgate_resources::Owner, String> {
        panic!("lookup requested a lease")
    }
    fn scratch(&self, dir: &std::path::Path) -> Result<(), String> {
        assert!(dir.is_dir());
        if let Some(events) = &self.0 {
            events.fetch_or(1, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(())
    }
    fn repository(&self, _: &std::path::Path) -> Option<&(std::path::PathBuf, String)> {
        panic!("lookup requested a preparation scope")
    }
    fn project(&self) -> &fastgate_store::ProjectId {
        panic!("lookup requested a preparation key")
    }
    fn home(&self) -> &std::path::Path {
        panic!("lookup requested a state directory")
    }
    fn runner_memory(&self) -> Result<u64, String> {
        panic!("lookup requested cleanup capacity")
    }
    fn probe_check(&self) -> Result<crate::machine::WorkCheck, String> {
        let deny = self.0.clone();
        Ok(std::sync::Arc::new(move |phase, _, allow| {
            if let Some(events) = &deny {
                if phase == fastgate_exec::process::owned::WorkPhase::Preflight {
                    events.fetch_or(2, std::sync::atomic::Ordering::SeqCst);
                    return allow();
                }
                events.fetch_or(4, std::sync::atomic::Ordering::SeqCst);
                return Err(fastgate_diag::Diagnostic::error(
                    &fastgate_diag::codes::run::CANNOT_START,
                    "refused at handoff",
                )
                .boxed());
            }
            allow()
        }))
    }
    fn cancelled(&self) -> bool {
        false
    }
}

#[test]
fn admitted_resource_identity_is_observed_once_per_round_and_rechecked() {
    if crate::test_process::reran() {
        return;
    }
    let mut c = fixture();
    let token = c.dir.path().join("external");
    let calls = c.dir.path().join("calls");
    fs::write(&token, "one").unwrap();
    c.write(".fastgate/resources/team/inbox.yaml",&format!("inputs: []\nidentity:\n  run: [sh, -c, 'test -z \"$FG_TEST_RUNTIME\" && echo call >> \"$CALLS\" && cat \"$TOKEN_FILE\"']\n  env:\n    TOKEN_FILE: '{}'\n    CALLS: '{}'\nstart: [{{run: ['true', '{{identity}}']}}]\nstop: []",token.display(),calls.display()));
    committed_checkout(&c.loaded.root);
    c.loaded = load(&c.loaded.options).unwrap();
    let lang = StubRust::default();
    let languages = Languages::new()
        .with(&lang)
        .with_resources(&c.loaded, &Granted(None));
    let dir = c.claim("initial");
    let mut run = c.run(&c.home, &dir, &languages);
    run.decide_all(&c.asked(&c.names));
    let done = run.finish(&passing_report(&c.names), Ok(()));
    assert!(
        done.notes["mail"].why.contains("was stored"),
        "{:?}",
        done.notes["mail"]
    );
    fs::write(&calls, "").unwrap();
    assert_eq!(reused(&c, "plan", || {}), ["plain"]);
    assert_eq!(fs::read_to_string(&calls).unwrap(), "");
    let dir = c.claim("hit");
    let mut run = c.run(&c.home, &dir, &languages);
    assert_eq!(run.decide_all(&c.asked(&c.names)).reused.len(), 3);
    assert_eq!(fs::read_to_string(&calls).unwrap().lines().count(), 2);
    let dir = c.claim("moved");
    let mut run = c.run(&c.home, &dir, &languages);
    let got = run.decide_all_with(&c.asked(&c.names), || fs::write(&token, "two").unwrap());
    assert_eq!(got.reused.into_keys().collect::<Vec<_>>(), ["plain"]);
}

fn proved(c: &Checkout, tag: &str) -> BTreeSet<String> {
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim(tag);
    let scope = scope(&c.loaded, (&c.home, &c.project), &dir, &languages);
    let Some(run) = Run::open(scope, Box::new(|| Some(c.loaded.options.clone())), true) else {
        return BTreeSet::new();
    };
    run.confirm_consumers(vec![("mail".into(), c.env.clone(), vec![])])
}

#[test]
fn selection_requires_the_same_seed_and_the_code_that_earned_the_pass() {
    let c = recipe("inputs: [seed.sql]\nstart: [{run: ['true']}]\nstop: []");
    assert!(proved(&c, "no-record").is_empty());
    c.prime(&c.names);
    assert!(proved(&c, "first").contains("mail"));
    c.write("README.md", "unrelated");
    committed_checkout(&c.loaded.root);
    assert!(proved(&c, "advanced").contains("mail"));
    c.write("seed.sql", "two");
    assert!(proved(&c, "moved").is_empty());
    c.write("note", "local fix");
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim("fixed");
    let mut run = c.run(&c.home, &dir, &languages);
    let names = &c.names[..1];
    assert!(run.decide_all(&c.asked(names)).reused.is_empty());
    run.finish(&passing_report(names), Ok(()));
    assert!(proved(&c, "local").contains("mail"));
    c.write("note", "before\n");
    assert!(proved(&c, "restored").is_empty());
    c.write("seed.sql", "one");
    assert!(proved(&c, "older-pass").is_empty());
}

#[test]
fn verification_samples_keep_resource_inputs_and_turn_off_inner_results() {
    let c = recipe("inputs: [seed.sql]\nstart: [{run: ['true']}]\nstop: []");
    c.prime(&c.names);
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim("sample");
    let mut run = c.run(&c.home, &dir, &languages);
    run.sample_every_match();
    let result = run.decide_all(&c.asked(&c.names[..1]));
    assert!(result.sampled.contains("mail"));
    assert!(
        run.pending["mail"]
            .choice
            .key
            .parts
            .contains_key("resource inbox")
    );
    assert!(
        super::super::tool_replay(&c.loaded.config, "mail", None, Some(&run))
            == crate::contract::ToolReplay::Off
    );
}

#[test]
fn container_memory_invalidates_only_consumers() {
    let mut c = recipe("inputs: [seed.sql]\nstart: [{run: ['true']}]\nstop: []");
    let mut options = c.loaded.options.clone();
    options.home = Some(c.home.root().to_owned());
    let config = c.home.root().join("fastgate.toml");
    fs::write(&config, "[resources]\ncontainer-memory='512MiB'").unwrap();
    c.loaded = load(&options).unwrap();
    assert_eq!(c.loaded.container_memory(), 512 << 20);
    c.prime(&c.names);
    fs::write(config, "[resources]\ncontainer-memory='1GiB'").unwrap();
    c.loaded = load(&options).unwrap();
    assert_eq!(c.loaded.container_memory(), 1 << 30);
    assert_eq!(reused(&c, "memory", || {}), ["plain"]);
}
#[test]
fn resource_hit_rechecks_the_failure_generation() {
    let c = recipe("inputs: [seed.sql]\nstart: [{run: ['true']}]\nstop: []");
    c.prime(&c.names);
    let got = reused(&c, "race", || {
        let lang = StubRust::default();
        let languages = Languages::new().with(&lang);
        let dir = c.claim("concurrent");
        let mut run = c.run(&c.home, &dir, &languages);
        run.failed(
            vec![("mail".into(), c.env.clone(), vec![])],
            &BTreeSet::new(),
            None,
        );
    });
    assert_eq!(got, ["copy", "plain"]);
}

#[test]
fn named_input_with_parent_components_cannot_escape_the_key() {
    let c = recipe("inputs: []\nstart: [{run: [cat, 'mail/../implicit.txt']}]\nstop: []");
    c.prime(&c.names);
    c.write("implicit.txt", "two");
    assert_eq!(reused(&c, "edit", || {}), ["plain"]);
}

#[test]
fn confirming_an_unrelated_hit_keeps_the_miss_launch_evidence() {
    let c = recipe("inputs: [seed.sql]\nstart: [{run: ['true']}]\nstop: []");
    c.prime(&["plain".into()]);
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim("mixed");
    let mut run = c.run(&c.home, &dir, &languages);
    let result = run.decide_all(&c.asked(&c.names));
    assert!(result.reused.contains_key("plain"));
    assert!(run.pending.contains_key("mail"));
    assert_eq!(run.launch_identity("mail", "inbox"), Ok(None));
}

#[test]
fn resource_identity_refused_at_handoff_writes_nothing_and_credits_no_pass() {
    if crate::test_process::reran() {
        return;
    }
    let mut c = fixture();
    let marker = c.dir.path().join("touched");
    c.write(".fastgate/resources/team/inbox.yaml",&format!("inputs: []\nidentity:\n  run: [sh, -c, 'touch {} && echo release']\nstart: [{{run: ['true']}}]\nstop: []",marker.display()));
    committed_checkout(&c.loaded.root);
    c.loaded = load(&c.loaded.options).unwrap();
    let lang = StubRust::default();
    let events = std::sync::Arc::new(std::sync::atomic::AtomicUsize::default());
    let grant = Granted(Some(events.clone()));
    let languages = Languages::new()
        .with(&lang)
        .with_resources(&c.loaded, &grant);
    let dir = c.claim("denied");
    let mut run = c.run(&c.home, &dir, &languages);
    run.decide_all(&c.asked(&c.names));
    let done = run.finish(&passing_report(&c.names), Ok(()));
    assert_eq!(events.load(std::sync::atomic::Ordering::SeqCst), 7);
    assert!(!marker.exists());
    assert!(!done.notes["mail"].why.contains("was stored"));
}

#[test]
fn resource_compose_file_after_f_enters_the_key_even_when_inputs_omit_it() {
    // A stand-in, because the machine need not have Docker.
    let bin = tempfile::tempdir().unwrap();
    let docker = bin.path().join("docker");
    fs::write(&docker, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&docker, fs::Permissions::from_mode(0o700)).unwrap();
    let path = format!("{}:/usr/bin:/bin", bin.path().display());
    for argv in [
        r#"['true', compose, -f, stack.yaml, up]"#,
        r#"[sh, -c, 'docker compose -p "$FASTGATE_ID" -f stack.yaml up -d --wait']"#,
    ] {
        let c = recipe(&format!(
            "inputs: []\nstart: [{{run: {argv}, env: {{PATH: '{path}'}}}}]\nstop: []"
        ));
        c.write("stack.yaml", "services: {}\n");
        committed_checkout(&c.loaded.root);
        c.prime(&c.names);
        assert_eq!(reused(&c, "same", || {}), ["copy", "mail", "plain"]);
        c.write("stack.yaml", "services: {mail: {image: local}}\n");
        assert_eq!(reused(&c, "change", || {}), ["plain"]);
    }
}
