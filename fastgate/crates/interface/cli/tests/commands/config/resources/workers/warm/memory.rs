//! A resource that says how much memory it may use is charged that, and told it.
use super::*;

const SIZED: &str = r#"inputs: []
identity:
  run: [sh, .fastgate/resources/scripts/sized.sh, identity]
  env: {EVENTS: 'ROOT', SIZE: 'VALUE'}
prepare:
  - run: [sh, .fastgate/resources/scripts/sized.sh, prepare]
    env: {EVENTS: 'ROOT', SIZE: 'VALUE'}
start:
  - run: [sh, .fastgate/resources/scripts/sized.sh, start]
    env: {EVENTS: 'ROOT', SIZE: 'VALUE'}
ready:
  - run: [sh, .fastgate/resources/scripts/sized.sh, ready]
    env: {EVENTS: 'ROOT', SIZE: 'VALUE'}
stop:
  - run: [sh, .fastgate/resources/scripts/sized.sh, stop]
    env: {EVENTS: 'ROOT', SIZE: 'VALUE'}
release:
  - run: [sh, .fastgate/resources/scripts/sized.sh, release]
    env: {EVENTS: 'ROOT', SIZE: 'VALUE'}
"#;
const SCRIPT: &str = r#"set -eu
echo "$1 ${FASTGATE_MEMORY-none} $SIZE" >> "$EVENTS/log"
test "$1" != identity || echo version-1
"#;
const PHASES: [&str; 6] = ["identity", "prepare", "ready", "release", "start", "stop"];

/// The sizes each kind of command was told, as `FASTGATE_MEMORY` and as its own variable.
fn told(root: &Path, phase: &str) -> Vec<String> {
    let mut all = entries(root, phase);
    all.sort();
    all.dedup();
    all
}

fn sized(memory: &str, value: &str, check: impl FnOnce(&Project, &Path, &[(&str, &str)])) {
    let recipe = format!("{memory}{}", SIZED.replace("VALUE", value));
    warm(&recipe, |p, root, _, env| {
        let dir = p.dir.path();
        common::write(dir, ".fastgate/resources/scripts/sized.sh", SCRIPT);
        common::write(dir, "client.sh", "true\n");
        common::commit(dir, "a sized service");
        machine_default(p, "96MiB");
        check(p, root, env);
    });
}

fn resize(p: &Project, from: &str, to: &str) {
    let file = p.dir.path().join(".fastgate/resources/team/web.yaml");
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains(from), "{text}");
    fs::write(&file, text.replace(from, to)).unwrap();
    common::commit(p.dir.path(), "another size");
}

fn machine_default(p: &Project, size: &str) {
    let home = p.home.path().join(".fastgate");
    fs::create_dir_all(&home).unwrap();
    let text = format!("[resources]\ncontainer-memory='{size}'\n");
    fs::write(home.join("fastgate.toml"), text).unwrap();
}

#[test]
fn every_command_learns_the_memory_and_a_new_size_starts_a_new_service() {
    sized("memory: 64MiB\n", "{memory}", |p, root, env| {
        run(p, &["run", "a", "--json"], env);
        assert_eq!(entries(root, "prepare").len(), 1);
        let kept = p.json(&["resources", "status", "--json"], env).0;
        let charged = kept["resources"][0]["memory"].as_u64();
        assert_eq!(charged, Some(64 << 20), "{kept:#}");
        // The machine's default charge is not this resource's.
        machine_default(p, "128MiB");
        common::assert_reused(&p.json(&["run", "a", "--json"], env).0, &["a"]);
        resize(p, "64MiB", "65MiB");
        let (doc, out) = p.json(&["run", "a", "--json"], env);
        assert!(out.status.success(), "{doc}");
        assert_eq!(entries(root, "prepare").len(), 2, "{doc}");
        run(p, GC, env);
        for phase in PHASES {
            assert_eq!(
                told(root, phase),
                ["67108864 67108864", "68157440 68157440"],
                "{phase}"
            );
        }
    });
}

#[test]
fn without_the_key_no_command_learns_a_size() {
    sized("", "own", |p, root, env| {
        run(p, &["run", "a", "--json"], env);
        assert_eq!(entries(root, "prepare").len(), 1);
        machine_default(p, "128MiB");
        run(p, &["run", "a", "--json"], env);
        assert_eq!(
            entries(root, "prepare").len(),
            2,
            "the machine's size is this resource's"
        );
        run(p, GC, env);
        for phase in PHASES {
            assert_eq!(told(root, phase), ["none own"], "{phase}");
        }
    });
}

/// A server that was killed between two runs. The next run gives it back and fails, because a new
/// one would meet the same limit. The run after that starts a new one.
#[test]
fn a_kept_server_that_was_killed_is_released_and_not_rebuilt_in_the_same_run() {
    warm(&format!("memory: 64MiB\n{SERVICE}"), |p, root, _, env| {
        let script = ".fastgate/resources/scripts/service.sh";
        let killed = TOOL.replace(
            "    echo \"probe $g\" >> \"$EVENTS/log\"\n",
            "    echo \"probe $g\" >> \"$EVENTS/log\"\n    \
             test ! -f \"$s/killed\" || { echo 'killed for memory' >&2; exit 1; }\n",
        );
        common::write(p.dir.path(), script, &killed);
        common::commit(p.dir.path(), "a server that can be killed");
        run(p, RUN, env);
        let status = p.json(&["resources", "status", "--json"], env).0;
        let kept = status["resources"].as_array().unwrap().len();
        assert_eq!(kept, 1, "{status}");
        let area = p.home.path().join(".fastgate/resources");
        let mut marked = 0;
        for entry in fs::read_dir(area).unwrap() {
            let data = entry.unwrap().path().join("data");
            if data.join("owner").exists() {
                fs::write(data.join("killed"), "").unwrap();
                marked += 1;
            }
        }
        assert_eq!(marked, 1);
        let (doc, out) = p.json(RUN, env);
        assert!(!out.status.success(), "{doc:#}");
        let said = doc["diagnostics"].to_string();
        assert!(
            said.contains("`web` was killed for memory. Its file sets `memory` to 64.0 MiB"),
            "{said}"
        );
        assert_eq!(entries(root, "build").len(), 1, "no second server");
        assert_eq!(entries(root, "release"), entries(root, "build"));
        run(p, RUN, env);
        assert_eq!(entries(root, "build").len(), 2);
        run(p, GC, env);
    });
}
