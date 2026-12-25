use super::*;

/// The check of each boundary: `mail` and `copy` start with the service, and `plain` does not.
const ALL: [&str; 3] = ["copy.t", "mail.t", "plain.t"];
const PLAIN: [&str; 1] = ["plain.t"];
const SERVICE: &str = "inbox.top";

/// A project of three checks and one service, whose lines after its name are `service`.
fn checkout(service: &str) -> Checkout {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    };
    for name in ALL {
        let name = name.strip_suffix(".t").unwrap();
        let uses = if name == "plain" { "" } else { SERVICE };
        write(
            &format!(".fastgate/boundaries/{name}.yaml"),
            &format!(
                "paths: ['{name}/**']\ncustom:\n  t:\n    type: test\n    run: ['true']\n    \
                 reads: [note]\n    resources: [{uses}]\n"
            ),
        );
        write(&format!("{name}/code"), name);
    }
    let cleanup = if service.contains("cleanup:") {
        ""
    } else {
        "    cleanup: ['true']\n"
    };
    let service = format!("services:\n  top:\n{cleanup}{service}");
    for (path, text) in [
        (".fastgate/fastgate.yaml", ""),
        (".fastgate/resources/inbox.yaml", service.as_str()),
        (".gitignore", "generated/\n"),
        ("note", "before\n"),
        ("seed.sql", "one"),
        ("implicit.txt", "one"),
        ("generated/data.sql", "one"),
    ] {
        write(path, text);
    }
    committed_checkout(&root);
    let loaded = load(&LoadOptions::files_only(Find::Upward(root)));
    let loaded = loaded.unwrap_or_else(|faults| panic!("{faults:#?}"));
    Checkout {
        names: ALL.map(str::to_owned).to_vec(),
        home: Home::fixture(dir.path().join("home")),
        project: ProjectId::from_git_common_dir(&loaded.root.join(".git")),
        env: stub_cargo_env(dir.path()),
        loaded,
        dir,
    }
}

const SEEDED: &str = "    run: ['true']\n    reads: [seed.sql]\n";

fn reused(c: &Checkout, at: &str, between: impl FnOnce()) -> Vec<String> {
    let languages = Languages::new();
    let dir = c.claim(at);
    let mut run = c.run(&c.home, &dir, &languages);
    run.decide_all_with(&c.asked(&c.names), between)
        .reused
        .into_keys()
        .collect()
}

#[test]
fn a_pass_of_another_check_says_nothing_of_one_with_a_service() {
    let c = checkout(SEEDED);
    c.prime(&PLAIN.map(str::to_owned));
    assert_eq!(reused(&c, "no-proof", || {}), PLAIN);
}

#[test]
fn declared_named_and_ignored_files_of_a_service_change_only_its_checks() {
    let c = checkout(
        "    run: [cat, '--read=implicit.txt']\n    reads: ['*.sql', 'generated/*.sql']\n",
    );
    c.prime(&c.names);
    assert_eq!(reused(&c, "hit", || {}), ALL);
    for (index, path) in ["seed.sql", "implicit.txt", "generated/data.sql"]
        .into_iter()
        .enumerate()
    {
        c.write(path, "two");
        let at = format!("changed-{index}");
        assert_eq!(reused(&c, &at, || {}), PLAIN, "{path}");
        c.write(path, "one");
    }
    c.write("generated/new.sql", "added");
    assert_eq!(reused(&c, "added", || {}), PLAIN);
    fs::remove_file(c.loaded.root.join("generated/new.sql")).unwrap();
    assert_eq!(reused(&c, "as before", || {}), ALL);
}

#[test]
fn a_file_in_an_inline_shell_counts_also_before_it_is_there() {
    let c = checkout("    run: [sh, -c, 'cat implicit.txt optional.txt']\n    reads: []\n");
    c.prime(&c.names);
    assert_eq!(reused(&c, "same", || {}), ALL);
    c.write("implicit.txt", "two");
    assert_eq!(reused(&c, "edit", || {}), PLAIN);
    c.write("implicit.txt", "one");
    c.write("optional.txt", "added");
    assert_eq!(reused(&c, "add", || {}), PLAIN);
}

#[test]
fn a_named_file_behind_a_parent_folder_counts() {
    let c = checkout("    run: [cat, 'mail/../implicit.txt']\n    reads: []\n");
    c.prime(&c.names);
    c.write("implicit.txt", "two");
    assert_eq!(reused(&c, "edit", || {}), PLAIN);
}

#[test]
fn a_service_without_reuse_never_gives_its_checks_a_pass() {
    let c = checkout("    run: ['true']\n    reads: []\n    reuse: false\n");
    let languages = Languages::new();
    let dir = c.claim("miss");
    let mut run = c.run(&c.home, &dir, &languages);
    run.decide_all(&c.asked(&c.names));
    for name in &c.names {
        run.mark(name, Mark::Start);
    }
    let report = run.finish(&passing_report(&c.names), Ok(()));
    assert!(!report.notes["mail.t"].why.contains("was stored"));
    assert_eq!(reused(&c, "again", || {}), PLAIN);
}

fn proved(c: &Checkout, tag: &str) -> BTreeSet<String> {
    let languages = Languages::new();
    let dir = c.claim(tag);
    let scope = scope(&c.loaded, (&c.home, &c.project), &dir, &languages);
    let Some(run) = Run::open(scope, Box::new(|| Some(c.loaded.options.clone())), true) else {
        return BTreeSet::new();
    };
    run.confirm_consumers(vec![("mail.t".into(), c.env.clone())])
}

#[test]
fn selection_requires_the_same_seed_and_the_code_that_earned_the_pass() {
    let c = checkout(SEEDED);
    assert!(proved(&c, "no-record").is_empty());
    c.prime(&c.names);
    assert!(proved(&c, "first").contains("mail.t"));
    c.write("README.md", "unrelated");
    committed_checkout(&c.loaded.root);
    assert!(proved(&c, "advanced").contains("mail.t"));
    c.write("seed.sql", "two");
    assert!(proved(&c, "moved").is_empty());
    c.write("note", "local fix");
    let languages = Languages::new();
    let dir = c.claim("fixed");
    let mut run = c.run(&c.home, &dir, &languages);
    let names = ["mail.t".to_owned()];
    assert!(run.decide_all(&c.asked(&names)).reused.is_empty());
    run.finish(&passing_report(&names), Ok(()));
    assert!(proved(&c, "local").contains("mail.t"));
    c.write("note", "before\n");
    assert!(proved(&c, "restored").is_empty());
    c.write("seed.sql", "one");
    assert!(proved(&c, "older-pass").is_empty());
}

#[test]
fn a_check_that_is_drawn_still_counts_its_service_and_uses_no_inner_result() {
    let c = checkout(SEEDED);
    c.prime(&c.names);
    let languages = Languages::new();
    let dir = c.claim("sample");
    let mut run = c.run(&c.home, &dir, &languages);
    run.sample_every_match();
    let result = run.decide_all(&c.asked(&["mail.t".to_owned()]));
    assert!(result.sampled.contains("mail.t"));
    let parts = &run.pending["mail.t"].choice.key.parts;
    assert!(parts.contains_key(&format!("resource {SERVICE}")));
    assert!(
        super::super::tool_replay(&c.loaded.config, "mail.t", None, Some(&run))
            == crate::contract::ToolReplay::Off
    );
}

#[test]
fn a_failure_beside_the_lookup_ends_the_pass_of_a_check_with_a_service() {
    let c = checkout(SEEDED);
    c.prime(&c.names);
    let got = reused(&c, "race", || {
        let languages = Languages::new();
        let dir = c.claim("concurrent");
        let mut run = c.run(&c.home, &dir, &languages);
        run.failed(&[("mail.t".into(), c.env.clone())], &BTreeSet::new(), None);
    });
    assert_eq!(got, ["copy.t", "plain.t"]);
}

#[test]
fn confirming_an_unrelated_hit_keeps_what_a_miss_starts_its_service_with() {
    let c = checkout(SEEDED);
    c.prime(&PLAIN.map(str::to_owned));
    let languages = Languages::new();
    let dir = c.claim("mixed");
    let mut run = c.run(&c.home, &dir, &languages);
    let result = run.decide_all(&c.asked(&c.names));
    assert!(result.reused.contains_key("plain.t"));
    assert!(run.pending.contains_key("mail.t"));
    assert_eq!(run.still_known("mail.t", SERVICE), Ok(()));
    let other = run.still_known("mail.t", "inbox.gone");
    assert_eq!(other, Err("resource evidence expired".into()));
}

#[test]
fn a_service_program_change_invalidates_its_consumers() {
    let dir = tempfile::tempdir().unwrap();
    let tool = dir.path().join("seed-tool");
    fs::write(&tool, "#!/bin/sh\necho v1\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let script = format!("    run: ['{}']\n    reads: []\n", tool.display());
    let c = checkout(&script);
    c.prime(&c.names);
    assert_eq!(reused(&c, "before-edit", || {}), ALL);
    fs::write(&tool, "#!/bin/sh\necho v2\n").unwrap();
    assert_eq!(reused(&c, "after-edit", || {}), PLAIN);
}

#[test]
fn a_service_with_unpinned_fetch_stores_no_pass() {
    for line in [
        "    run: [curl, 'https://example.com/seed.sql']\n    reads: []\n",
        "    run: [wget, 'https://example.com/seed.sql']\n    reads: []\n",
        "    run: [git, pull]\n    reads: []\n",
        "    run: [docker, run, 'postgres:latest']\n    reads: []\n",
    ] {
        let c = checkout(line);
        let languages = Languages::new();
        let dir = c.claim("moving");
        let mut run = c.run(&c.home, &dir, &languages);
        run.decide_all(&c.asked(&c.names));
        for name in &c.names {
            run.mark(name, Mark::Start);
        }
        let report = run.finish(&passing_report(&c.names), Ok(()));
        assert!(
            !report.notes["mail.t"].why.contains("was stored"),
            "{line}: {}",
            report.notes["mail.t"].why
        );
        assert_eq!(reused(&c, "again", || {}), PLAIN, "{line}");
    }
    let pinned =
        checkout("    run: [docker, run, 'postgres@sha256:0123456789abcdef']\n    reads: []\n");
    pinned.prime(&pinned.names);
    assert_eq!(reused(&pinned, "pinned", || {}), ALL);
}

#[test]
fn a_depended_service_without_reuse_prevents_pass_storage() {
    let c = checkout(
        "    run: ['true']\n    reads: []\n    depends-on: [base]\n  base:\n    run: ['true']\n    \
         reads: []\n    reuse: false\n    cleanup: ['true']\n",
    );
    let languages = Languages::new();
    let dir = c.claim("dep-no-reuse");
    let mut run = c.run(&c.home, &dir, &languages);
    run.decide_all(&c.asked(&c.names));
    for name in &c.names {
        run.mark(name, Mark::Start);
    }
    let report = run.finish(&passing_report(&c.names), Ok(()));
    assert!(!report.notes["mail.t"].why.contains("was stored"));
    assert_eq!(reused(&c, "again", || {}), PLAIN);
}

#[test]
fn an_in_checkout_home_is_excluded_from_service_named_inputs() {
    let mut c =
        checkout("    run: [cat, '.fg-home/resources/scratch.txt', implicit.txt]\n    reads: []\n");
    c.write(".gitignore", "generated/\n.fg-home/\n");
    committed_checkout(&c.loaded.root);
    c.home = Home::fixture(c.loaded.root.join(".fg-home"));
    fs::create_dir_all(c.loaded.root.join(".fg-home/resources")).unwrap();
    c.write(".fg-home/resources/scratch.txt", "one");
    c.prime(&c.names);
    assert_eq!(reused(&c, "before", || {}), ALL);
    c.write(".fg-home/resources/scratch.txt", "two");
    assert_eq!(reused(&c, "private-edit", || {}), ALL);
    c.write("implicit.txt", "two");
    assert_eq!(reused(&c, "input-edit", || {}), PLAIN);
}

#[test]
fn a_service_with_custom_path_or_script_docker_stores_no_pass() {
    for (service, extra) in [
        (
            "    run: ['true']\n    reads: []\n    env:\n      PATH: '/usr/bin:/bin'\n",
            None,
        ),
        (
            "    run: [sh, run.sh]\n    reads: []\n",
            Some(("run.sh", "docker ps\n")),
        ),
    ] {
        let c = checkout(service);
        if let Some((path, body)) = extra {
            c.write(path, body);
            committed_checkout(&c.loaded.root);
        }
        let languages = Languages::new();
        let dir = c.claim("refused");
        let mut run = c.run(&c.home, &dir, &languages);
        run.decide_all(&c.asked(&c.names));
        let report = run.finish(&passing_report(&c.names), Ok(()));
        assert!(
            !report.notes["mail.t"].why.contains("was stored"),
            "{service}"
        );
    }
}

/// Files named in any lifecycle command or variable of a service invalidate only its consumers,
/// including doubled braces in literal filenames and quoted operands inside an inline shell.
#[test]
fn a_file_that_a_command_names_in_any_way_changes_only_consumers() {
    for (file, service) in [
        (
            "stop-{blue}.sh",
            "    run: ['true']\n    reads: []\n    cleanup: [sh, 'stop-{{blue}}.sh']\n",
        ),
        (
            "seed-{blue}.sh",
            "    run: [sh, -c, 'sh \"seed-{{blue}}.sh\"']\n    reads: []\n",
        ),
        (
            "refresh.sh",
            "    run: ['true']\n    reads: []\n    refresh: [sh, refresh.sh]\n",
        ),
        (
            "service.conf",
            "    run: ['true']\n    reads: []\n    env:\n      CONFIG: service.conf\n",
        ),
        ("seed", "    run: [./seed]\n    reads: []\n"),
    ] {
        let c = checkout(service);
        let named = c.loaded.root.join(file);
        fs::write(&named, "exit 0\n").unwrap();
        committed_checkout(&c.loaded.root);
        c.prime(&c.names);
        assert_eq!(reused(&c, "same", || {}), ALL, "{service}");
        fs::write(&named, "exit 0\n# change\n").unwrap();
        assert_eq!(reused(&c, "change", || {}), PLAIN, "{service}");
    }
}

#[test]
fn resource_compose_file_after_f_enters_the_key_even_when_inputs_omit_it() {
    for argv in [
        r#"['true', compose, -f, stack.yaml, up]"#,
        r#"[sh, -c, 'docker compose -p "$FASTGATE_ID" -f stack.yaml up -d --wait']"#,
    ] {
        let c = checkout(&format!("    run: {argv}\n    reads: []\n"));
        c.write("stack.yaml", "services: {}\n");
        committed_checkout(&c.loaded.root);
        c.prime(&c.names);
        assert_eq!(reused(&c, "same", || {}), ALL, "{argv}");
        c.write("stack.yaml", "services: {mail: {image: local}}\n");
        assert_eq!(reused(&c, "change", || {}), PLAIN, "{argv}");
    }
}
