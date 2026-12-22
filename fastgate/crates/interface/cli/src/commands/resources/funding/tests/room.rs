//! What a run keeps for its builds and cases beside its services.
use super::*;
use fastgate_workspace::config::{Find, LoadOptions};
use std::fs;

const GIB: u64 = 1 << 30;
const RUST: &str = "runner='rust'\nlib=true";
const COMMAND: &str = "runner='command'\ncommand=['true']";

/// The budget of `targets`, each the resources it needs, over `sizes`, each a resource's MiB.
fn budget(runner: &str, sizes: &[(&str, u64)], targets: &[&[&str]]) -> Budget {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for folder in ["boundaries", "resources"] {
        fs::create_dir_all(root.join(".fastgate").join(folder)).unwrap();
    }
    fs::write(root.join("fastgate.toml"), "").unwrap();
    for (name, mib) in sizes {
        let file = format!(
            "share: run\nmemory: {mib}MiB\ninputs: []\nstart: [{{run: ['true']}}]\n\
             ready: [{{run: ['true']}}]\nstop: []\n"
        );
        fs::write(root.join(format!(".fastgate/resources/{name}.yaml")), file).unwrap();
    }
    let mut boundary = "paths=['**']\n".to_owned();
    let mut names = vec![];
    for (n, needs) in targets.iter().enumerate() {
        boundary += &format!("[target.t{n}]\n{runner}\nresources={needs:?}\n");
        names.push(format!("t{n}"));
    }
    fs::write(root.join(".fastgate/boundaries/api.toml"), boundary).unwrap();
    let mut options = LoadOptions::files_only(Find::File(root.join("fastgate.toml")));
    options.home = Some(root.join("home"));
    let loaded = fastgate_workspace::config::load(&options).unwrap();
    Budget::selected(&loaded, &names, None).unwrap()
}

#[test]
fn services_that_do_not_fit_together_leave_a_rust_target_its_build_job() {
    let two = [("x", 4300), ("y", 4300)];
    let left = 8 * GIB - (4300 << 20);
    let run = budget(RUST, &two, &[&["x"], &["y"]]);
    assert_eq!(run.runner(8 * GIB).unwrap(), left);
    let sizes = [two[0], two[1], ("unused", 1024)];
    let run = budget(RUST, &sizes, &[&["x"], &["y"]]);
    assert_eq!(run.runner(8 * GIB).unwrap(), left, "an unused resource");
    // These two fit side by side, but only beside a runner too small for one case.
    let run = budget(RUST, &[("x", 3072), ("y", 4096)], &[&["x"], &["y"]]);
    assert_eq!(run.runner(8 * GIB).unwrap(), 2 * GIB);
    assert_eq!(run.runner(9 * GIB).unwrap(), 2 * GIB, "both fit beside it");
}

#[test]
fn services_that_one_target_needs_together_are_funded_first() {
    let run = budget(RUST, &[("x", 3072), ("y", 4096)], &[&["x", "y"]]);
    assert_eq!(run.runner(8 * GIB).unwrap(), GIB);
    assert!(run.fit(7 * GIB).is_err());
}

#[test]
fn services_get_only_what_their_order_needs_when_no_build_job_fits_beside_them() {
    let run = budget(RUST, &[("x", 2048), ("y", 3072)], &[&["x"], &["y"]]);
    // Both together would fit in 5.5 GiB too, and leave the runner 512 MiB.
    assert_eq!(run.runner(11 * GIB / 2).unwrap(), 5 * GIB / 2);
    assert_eq!(run.runner(9 * GIB / 2).unwrap(), 3 * GIB / 2);
}

/// Nothing says what a command takes, so its services still run side by side.
#[test]
fn a_run_of_commands_keeps_its_services_side_by_side() {
    let run = budget(COMMAND, &[("x", 3072), ("y", 4096)], &[&["x"], &["y"]]);
    assert_eq!(run.runner(8 * GIB).unwrap(), GIB);
}
