//! Every reason to build in the checkout's own folder while the project shares its builds.

use super::{Lab, RUN, Report, unpack, write};
use crate::common::fixture;
use std::fs;

#[test]
fn a_project_that_does_not_ask_shares_nothing() {
    let Some(lab) = Lab::new() else { return };
    let off = "rust.test.share-builds=false";
    let report = lab.report(lab.first(), &["run", "app", "--no-cache", "--set", off]);
    report.built_outside(
        "builds in memory need `ram.budget` in `~/.fastgate/fastgate.yaml`, above zero",
    );
    assert!(!lab.lanes().exists());
    assert!(lab.first().join("target/debug").exists());
}

#[test]
fn a_cargo_setting_that_a_lane_cannot_keep_apart_stays_out_of_it() {
    let Some(lab) = Lab::new() else { return };
    let root = lab.first();
    let paths = format!("paths = ['{}/outside']\n", lab.more.path().display());
    let absolute = format!("[env]\nX = '{}/x'\n", root.display());
    let relative = "[env]\nX = { value = 'x', relative = true }\n";
    let wrapper = "[build]\nrustc-wrapper = '/usr/bin/env'\n";
    let of_members = wrapper.replace("rustc-", "rustc-workspace-");
    super::mixes::script(root, "bin/rustc", "exec rustc \"$@\"");
    let vendored = "[source.x]\ndirectory = 'vendor'\n";
    for (config, reason) in [
        (relative, "`X` holds the checkout's path"),
        (&*absolute, "`X` holds the checkout's path"),
        (wrapper, "`build.rustc-wrapper`"),
        (&*of_members, "`build.rustc-workspace-wrapper`"),
        ("build.rustc = 'bin/rustc'\n", "`build.rustc`"),
        (vendored, "outside crates come from"),
        ("build.build-dir = 'elsewhere'\n", "explicit directory"),
        ("build.target-dir = 'elsewhere'\n", "explicit directory"),
        (&*paths, "replaces crates with `paths`"),
    ] {
        write(root, ".cargo/config.toml", config);
        lab.run(root).built_outside(reason);
    }
    // A run says in text too why it shares nothing.
    let text = lab.text(root, &RUN).output().expect("fastgate").stdout;
    let text = String::from_utf8(text).expect("UTF-8");
    assert!(
        text.contains("took no build lane: Cargo's config"),
        "{text}"
    );
    // The checkout's config wins over the one in Cargo's home, and an empty wrapper is none.
    write(lab.more.path(), "cargo/config.toml", wrapper);
    let none = "[build]\nrustc-wrapper = ''\n";
    write(root, ".cargo/config.toml", none);
    lab.run(root).built_in(1, 0);
}

#[test]
fn a_variable_with_the_checkouts_path_stays_out_unless_it_is_path() {
    let Some(lab) = Lab::new() else { return };
    let root = lab.first();
    let path = std::env::var("PATH").expect("PATH");
    let path = format!("{}:{path}", root.display());
    let run = |name, value: &str| Report::of(lab.command(root, &RUN).env(name, value));
    run("PATH", &path).built_in(1, 0);
    let lib = root.join("lib").display().to_string();
    let link = lab.more.path().join("link");
    std::os::unix::fs::symlink(root, &link).expect("link");
    let linked = format!("-L{}/lib:x", link.display());
    for lib in [lib, linked, format!("/{}", root.display())] {
        run("MY_LIB", &lib).built_outside("`MY_LIB` holds the checkout's path");
    }
    run("RUSTC", "rustc").built_outside("`RUSTC` is set");
    run("RUSTC_WRAPPER", "").built_outside("`RUSTC_WRAPPER` is set");
    // Two folders can hold compilers that call themselves the same.
    let by_path = "the Rust toolchain is named by its path";
    let mut sysroot = std::process::Command::new("rustc");
    let sysroot = sysroot.args(["--print", "sysroot"]).output();
    let sysroot = String::from_utf8(sysroot.expect("rustc").stdout).expect("UTF-8");
    run("RUSTUP_TOOLCHAIN", sysroot.trim()).built_outside(by_path);
    let told = format!("[toolchain]\npath = '{}'\n", sysroot.trim());
    for (file, text) in [
        ("rust-toolchain.toml", &*told),
        ("rust-toolchain", sysroot.trim()),
    ] {
        let file = write(root, file, text);
        let mut command = lab.command(root, &RUN);
        Report::of(command.env_remove("RUSTUP_TOOLCHAIN")).built_outside(by_path);
        fs::remove_file(file).expect("the toolchain file");
    }
    // An older Cargo gives some of two checkouts' builds one name.
    let old = "if [ \"$1\" = --version ]; then echo 'cargo 1.99.0 (abc 2026-10-02)'; exit; fi";
    let path = fixture::cargo_shim(lab.more.path(), old);
    run("PATH", &path).built_outside("build lanes need Cargo 1.100");
}

#[test]
fn a_workspace_that_cargo_cannot_tell_apart_stays_out() {
    let Some(lab) = Lab::new() else { return };
    let root = lab.first();
    let config = crate::common::project_text(root.join("fastgate.toml")).expect("config");
    let extra = r#"
=== extra/Cargo.toml
package = { name = "extra", version = "0.1.0", edition = "2024" }
workspace = {}
=== extra/src/lib.rs
#[test] fn extra() {}
=== extra/Cargo.lock
version = 4
[[package]]
name = "extra"
version = "0.1.0"
"#;
    unpack(root, extra);
    let target =
        "target.extra = { boundary = 'fixture', runner = 'rust', manifest = 'extra/Cargo.toml' }\n";
    write(
        root,
        "fastgate.toml",
        &crate::common::bounded(config.clone() + target),
    );
    let two = lab.report(root, &["run", "app", "extra", "--no-cache"]);
    two.built_outside("the run builds two Cargo workspaces");
    write(root, "fastgate.toml", &crate::common::bounded(config));

    let target = root.join("target");
    fs::rename(&target, root.join("elsewhere")).expect("move the target folder");
    std::os::unix::fs::symlink(root.join("elsewhere"), &target).expect("link");
    lab.run(root).built_outside("target folder is a link");
    fs::remove_file(&target).expect("unlink");

    let workspace = "workspace = { resolver = '3', members = ['app'], exclude = ['extra'] }\n";
    write(root, "Cargo.toml", workspace);
    let manifest = fs::read_to_string(root.join("app/Cargo.toml")).expect("manifest");
    let manifest = manifest + "dependencies.extra.path = '../extra'\n";
    write(root, "app/Cargo.toml", &manifest);
    lab.cargo(root, &["metadata", "--format-version=1"]);
    lab.run(root).built_outside("the path crate `extra` is no");
}

#[test]
fn a_gate_takes_no_lane_and_a_run_takes_one_before_ram() {
    let Some(lab) = Lab::new() else { return };
    let root = lab.first();
    let words = ["gate", "--test-all", "--no-cache"];
    let large = ("FG_TEST_COLD_MEMORY_MIB", "2048");
    let mut gate = Report::of(lab.command(root, &words).envs([large]));
    gate.doc = gate.doc["rungs"][2]["details"].take();
    gate.built_outside("a gate waits for no build lane");
    let budget = format!("{}[ram]\nbudget = '1GiB'\n", fixture::DISK_RESERVE);
    fs::write(lab.home().join("fastgate.toml"), budget).expect("RAM budget");
    Report::of(lab.command(root, &RUN).envs([large])).built_in(1, 0);
}
