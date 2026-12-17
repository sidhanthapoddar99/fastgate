//! Literal runner paths, external roots and step globs resolve separately from selection.

use crate::config::common::{LANE, Setup, TARGET, write};
use fastgate_workspace::config::RunKind;
#[cfg(unix)]
use std::os::unix::fs::symlink;

#[cfg(unix)]
#[test]
fn a_runner_path_can_leave_the_project_only_through_a_declared_external_root() {
    let external = tempfile::tempdir().expect("outside");
    let config_path = external.path().join("Cargo.toml");
    std::fs::write(&config_path, "[workspace]\n").expect("manifest");
    let p = Setup::new(
        &[(
            "fastgate.toml",
            "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = \"rust\"\ncwd = \"linked\"\nmanifest = \"linked/Cargo.toml\"\n",
        )],
        &[],
    );
    let project_file = p.project.path().join("fastgate.toml");
    symlink(external.path(), p.project.path().join("linked")).expect("link outside");
    let diagnostics = p.load(&[], &[]).expect_err("undeclared external");
    assert!(
        diagnostics.iter().any(|d| {
            d.location.as_ref().and_then(|l| l.key.as_deref()) == Some("target.t.cwd")
        })
    );

    let configured = std::fs::read_to_string(&project_file).expect("fixture");
    let declaration = format!(
        "\n[external.workspace]\nroot = {:?}\ntargets = [\"t\"]\n",
        external.path().to_str().unwrap()
    );
    fastgate_workspace::config::migrate::write_test_project(
        &project_file,
        configured + &declaration,
    )
    .expect("declare root");
    let loaded = p.load(&[], &[]).expect("declared root");
    let target = &loaded.config.runs["t"];
    assert_eq!(target.cwd.as_deref(), Some(external.path()));
    let RunKind::Rust(settings) = &target.kind else {
        panic!("Rust")
    };
    assert_eq!(settings.build.manifest, config_path.to_str().unwrap());
    assert!(loaded.config.external[0].targets.contains("t"));
}

#[test]
fn variables_and_named_home_syntax_do_not_become_filesystem_or_selection_paths() {
    for value in ["$HOME/work", "~other/work"] {
        let p = Setup::new(
            &[("fastgate.toml", &format!("{TARGET}cwd = {value:?}\n"))],
            &[],
        );
        let faults = p.load(&[], &[]).expect_err("bad path");
        assert!(faults.iter().any(|d| {
            d.location.as_ref().and_then(|l| l.key.as_deref()) == Some("target.t.cwd")
        }));
    }
    for value in [
        "~/outside/**",
        "/outside/**",
        "../outside/**",
        "$HOME/outside/**",
    ] {
        let p = Setup::new(
            &[("fastgate.toml", &format!("{TARGET}reads = [{value:?}]\n"))],
            &[],
        );
        let faults = p.load(&[], &[]).expect_err("bad selection input");
        assert!(faults.iter().any(|d| d.code.id == "FG4001"));
    }
}

#[test]
fn step_paths_keep_internal_globs_relative_and_shared_globs_absolute() {
    let external = tempfile::tempdir().expect("outside");
    let root = external.path().to_str().unwrap();
    let p = Setup::new(
        &[(
            "fastgate.toml",
            &format!(
                "{TARGET}needs = [\"prep\"]\n\
                 [step.prep]\ncommand = [\"true\"]\ninputs = [\"src/**\"]\noutputs = [{:?}]\n\
                 [external.registry]\nroot = {root:?}\ntargets = [\"t\"]\n",
                format!("{root}/generated/**"),
            ),
        )],
        &[],
    );
    write(p.project.path(), &[("src/fixtures/example", "")]);
    let loaded = p.load(&[], &[]).expect("valid paths");
    let prep = &loaded.config.steps["prep"];
    assert_eq!(prep.inputs[0].glob, "src/**");
    assert_eq!(
        prep.outputs[0].glob,
        format!("{}/generated/**", slashes(external.path()))
    );
}

#[test]
fn a_literal_relative_path_can_name_an_external_file_directly() {
    let p = Setup::new(
        &[
            (
                "sub/.fastgate/boundaries/lane.toml",
                "paths = ['**']\n[target.t]\nrunner = \"rust\"\nmanifest = \"../Cargo.toml\"\n",
            ),
            ("sub/fastgate.toml", ""),
        ],
        &[],
    );
    write(p.project.path(), &[("Cargo.toml", "[workspace]\n")]);
    let options = fastgate_workspace::config::LoadOptions::files_only(
        fastgate_workspace::config::Find::Upward(p.project.path().join("sub")),
    );
    let loaded =
        fastgate_workspace::config::load(&options).expect("a directly named external manifest");
    let RunKind::Rust(settings) = &loaded.config.runs["t"].kind else {
        panic!("Rust")
    };
    assert_eq!(
        settings.build.manifest,
        p.project.path().join("Cargo.toml").to_str().unwrap()
    );
}

#[test]
fn a_rust_target_directory_can_be_the_project_root() {
    let p = Setup::new(
        &[(
            "fastgate.toml",
            "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = \"rust\"\ntarget-dir = \".\"\n",
        )],
        &[],
    );
    let loaded = p.load(&[], &[]).expect("project root is a directory");
    let RunKind::Rust(settings) = &loaded.config.runs["t"].kind else {
        panic!("Rust")
    };
    assert_eq!(settings.build.target_dir.as_deref(), Some("."));
}

#[cfg(unix)]
#[test]
fn a_step_glob_cannot_hide_an_undeclared_outward_link() {
    let outside = tempfile::tempdir().expect("external tree");
    let config = format!(
        "{TARGET}needs = [\"prep\"]\n[step.prep]\ncommand = [\"true\"]\noutputs = [\"generated/*/item\"]\n"
    );
    let p = Setup::new(&[("fastgate.toml", &config)], &[]);
    let root = p.project.path();
    std::fs::create_dir(root.join("generated")).expect("glob prefix");
    symlink(outside.path(), root.join("generated/alias")).expect("outward link");
    let faults = p.load(&[], &[]).expect_err("undeclared wildcard link");
    assert!(faults.iter().any(|d| {
        d.cause.contains("outside the project") && d.cause.contains("generated/alias")
    }));

    let declaration = format!(
        "\n[external.generated]\nroot = {:?}\ntargets = [\"t\"]\n",
        outside.path().to_str().unwrap()
    );
    fastgate_workspace::config::migrate::write_test_project(
        root.join("fastgate.toml"),
        config + &declaration,
    )
    .expect("declared root");
    p.load(&[], &[])
        .expect("the wildcard may use the declared external root");
}

#[test]
fn a_step_output_can_name_a_sibling_folder_relative_to_the_project() {
    let p = Setup::new(
        &[
            (
                "sub/fastgate.toml",
                "[step.prep]\ncommand = [\"true\"]\noutputs = [\"../generated/*\"]\n",
            ),
            ("sub/.fastgate/boundaries/lane.toml", "paths = ['**']\n"),
        ],
        &[],
    );
    let options = fastgate_workspace::config::LoadOptions::files_only(
        fastgate_workspace::config::Find::Upward(p.project.path().join("sub")),
    );
    let loaded = fastgate_workspace::config::load(&options)
        .expect("a fixed relative prefix may leave the project");
    assert_eq!(
        loaded.config.steps["prep"].outputs[0].glob,
        format!("{}/generated/*", slashes(p.project.path()))
    );
}

/// A resolved folder as a step glob writes it: with `/` between its names on every platform.
fn slashes(folder: &std::path::Path) -> String {
    let real = fastgate_base::path::canonical(folder).expect("an existing folder");
    fastgate_base::path::slashes(&real).expect("a UTF-8 folder")
}

#[cfg(unix)]
#[test]
fn the_default_manifest_resolves_links_using_the_same_boundary_as_an_explicit_manifest() {
    let external = tempfile::tempdir().expect("outside project");
    let manifest = external.path().join("Cargo.toml");
    std::fs::write(&manifest, "[workspace]\n").expect("external manifest");
    let target = "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = \"rust\"\n";
    let p = Setup::new(&[("fastgate.toml", target)], &[]);
    let root = p.project.path();
    symlink(&manifest, root.join("Cargo.toml")).expect("outward default link");

    let errors = p.load(&[], &[]).expect_err("unapproved external manifest");
    assert!(errors.iter().any(|d| {
        d.cause.contains("outside the project")
            && d.location.as_ref().and_then(|loc| loc.key.as_deref()) == Some("target.t.manifest")
    }));

    let declaration = format!(
        "{target}\n[external.workspace]\nroot = {:?}\ntargets = [\"t\"]\n",
        external.path().to_str().unwrap()
    );
    fastgate_workspace::config::migrate::write_test_project(
        root.join("fastgate.toml"),
        declaration,
    )
    .expect("declared manifest root");
    let loaded = p.load(&[], &[]).expect("approved external manifest");
    let RunKind::Rust(settings) = &loaded.config.runs["t"].kind else {
        panic!("expected Rust");
    };
    assert_eq!(settings.build.manifest, manifest.to_str().unwrap());
    assert_eq!(settings.build.manifest_declared, root.join("Cargo.toml"));
}

#[test]
fn a_higher_config_layer_cannot_hide_invalid_path_spellings() {
    let p = Setup::new(
        &[
            (
                "fastgate.toml",
                "[boundary.lane]\npaths=['**']\n[target.t]\nboundary='lane'\nrunner = \"rust\"\ncwd = \"~other/work\"\nmanifest = \"$WORK/Cargo.toml\"\ntarget-dir = \"$WORK/target\"\n[step.setup]\ncommand = [\"true\"]\ninputs = [\"~other/input\"]\noutputs = [\"generated/*/../out\"]\n[external.shared]\nroot = \"$WORK/shared\"\ntargets = [\"t\"]\n",
            ),
            (
                "fastgate.local.toml",
                "[target.t]\ncwd = \".\"\nmanifest = \"Cargo.toml\"\ntarget-dir = \"target\"\n[step.setup]\ninputs = [\"input\"]\noutputs = [\"generated/out\"]\n[external.shared]\nroot = \".\"\n",
            ),
        ],
        &[],
    );
    let faults = p.load(&[], &[]).expect_err("bad lower paths");
    for key in [
        "target.t.cwd",
        "target.t.manifest",
        "target.t.target-dir",
        "step.setup.inputs[0]",
        "step.setup.outputs[0]",
        "external.shared.root",
    ] {
        let file = match key.starts_with("target.") {
            true => LANE,
            false => "fastgate.toml",
        };
        assert!(
            faults.iter().any(|d| d.location.as_ref().is_some_and(|at| {
                at.file == std::path::Path::new(file) && at.key.as_deref() == Some(key)
            })),
            "missing {key} in {faults:?}"
        );
    }
}
