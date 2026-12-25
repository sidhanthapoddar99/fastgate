//! A Rust target with a resource holds none of the run's test slots of its own, and a suite that waits
//! for a resource keeps none of them free.
use super::*;

fn shell(name: &str, threads: u32, script: &str) -> String {
    let parallel = threads > 1;
    format!(
        "[target.{name}]\nrunner='command'\nparallel={parallel}\ntimeout='60s'\n\
         cache-inputs='never'\ncommand=['sh','-c','''{script}''']\n"
    )
}

/// `fill` holds the one slot of the run until the build of `a` runs, so `a` starts while none is free.
/// On more threads one stays free for the tests of `a`.
#[test]
fn a_capped_target_with_a_resource_starts_while_no_slot_is_free() {
    fixture(RUST, 2, |p, log, env| {
        let root = p.dir.path();
        let [filled, building] = ["filled", "building"].map(|name| log.with_extension(name));
        common::write(root, "fastgate.toml", "[machine]\ncpu='1'\n");
        let fill = format!(
            "test $FASTGATE_LEASE_THREADS = 1 || exit 1; touch {}; \
             until [ -e {} ]; do sleep 0.05; done",
            filled.display(),
            building.display()
        );
        let file = root.join(".fastgate/boundaries/api.toml");
        let own = fs::read_to_string(&file).unwrap();
        // Only `a` has the resource, so `fill` waits for nothing but its slots.
        let own = own
            .replace("resources=['web']\n", "")
            .replace("[target.a]\n", "[target.a]\nresources=['web']\n");
        fs::write(&file, format!("{own}{}", shell("fill", 1, &fill))).unwrap();
        common::write(
            root,
            "build.rs",
            &format!(
                "fn main() {{\n    while !std::path::Path::new({filled:?}).exists() {{\n        \
                 std::thread::sleep(std::time::Duration::from_millis(20));\n    }}\n    \
                 std::fs::write({building:?}, \"\").unwrap();\n}}\n"
            ),
        );
        common::commit(root, "a command on every slot");
        let (doc, out) = p.json(&["run", "fill", "a", "--json"], env);
        assert!(out.status.success(), "{doc:#}");
        let text = fs::read_to_string(log).unwrap();
        assert_cycle(&text, "storage::one");
        assert_cycle(&text, "storage::two");
    });
}

/// The run's memory holds one of the two services at a time, so `wide` waits until `a` is done with
/// the first. It may keep no slot free meanwhile, or no case of `a` would ever start.
#[test]
fn a_suite_that_waits_for_a_resource_keeps_no_slot_from_the_target_that_holds_it() {
    fixture(RUST, 2, |p, log, env| {
        let root = p.dir.path();
        common::write(root, "fastgate.toml", "[machine]\ncpu='4'\nmemory='8GiB'\n");
        fs::remove_file(root.join(".fastgate/resources/team/web.yaml")).unwrap();
        for name in ["first", "second"] {
            let step = |phase: &str| {
                format!(
                    "{phase}:\n  - run: [sh, -c, 'echo {phase} {name} >> \"$LOG\"']\n    \
                     env: {{LOG: '{}'}}\n",
                    log.display()
                )
            };
            common::write(
                root,
                &format!(".fastgate/resources/{name}.yaml"),
                &format!(
                    "inputs: []\nshare: run\nmemory: 4300MiB\n{}{}",
                    step("start"),
                    step("stop")
                ),
            );
        }
        let boundary = format!(
            "paths=['**']\n[target.a]\nresources=['first']\nparallel=true\n{RUST}{}resources=['second']\n",
            shell("wide", 4, "true")
        );
        common::write(root, ".fastgate/boundaries/api.toml", &boundary);
        common::write(root, "build.rs", "fn main() {}\n");
        common::write(
            root,
            "src/lib.rs",
            "#[test] fn one() {}\n#[test] fn two() {}\n#[test] fn three() {}\n",
        );
        common::commit(root, "two services that do not fit together");
        let (doc, out) = p.json(&["run", "a", "wide", "--json"], env);
        assert!(out.status.success(), "{doc:#}");
        let text = fs::read_to_string(log).unwrap();
        assert_eq!(
            text, "start first\nstop first\nstart second\nstop second\n",
            "one service at a time"
        );
    });
}
