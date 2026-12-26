//! Rust tests that each want a copy of a service: what a build sees, what a wait for another build
//! costs, and what a lost supervisor leaves.
use super::groups::rust_project;
use super::*;

const SOURCE: &str = r#"#[cfg(test)]
mod tests {
    #[test] fn one() { super::check() }
    #[test] fn two() { super::check() }
}
#[cfg(test)]
fn check() {
    let client = std::process::Command::new("sh").arg("client.sh").output().unwrap();
    assert!(client.status.success(), "{client:?}");
}
"#;
const API: &str = ".fastgate/boundaries/api.yaml";
const RUN: &[&str] = &["run", "api.unit", "--json"];

/// The build and the list of the tests are the same for every copy, so they must not see one.
#[test]
fn a_build_and_a_list_of_tests_see_no_variable_of_the_service() {
    rust_project(SOURCE, |p, state, env| {
        let looks = "if test -n \"${DATABASE_URL-}\"; then\n    case \" $* \" in\n    \
                     *' build '* | *' --no-run '* | *' --list '*) exit 55 ;;\n    esac\nfi\n\
                     exec \"$@\"\n";
        common::write(p.dir.path(), "looks.sh", looks);
        let build = "fn main() { assert!(std::env::var(\"DATABASE_URL\").is_err()); }\n";
        common::write(p.dir.path(), "build.rs", build);
        edit(p, API, "[src/**, ", "[src/**, build.rs, looks.sh, ");
        edit(p, API, "    env: {", "    wrap: [sh, looks.sh]\n    env: {");
        passed(p, RUN, env);
        assert_eq!(said(state, "test").len(), 2);
    });
}

/// Keep the build open until the first copy starts, so no test can be waiting for it yet.
#[test]
fn a_copy_made_ahead_of_the_tests_runs_at_low_priority() {
    rust_project(SOURCE, |p, state, env| {
        let path = state.join("build");
        let hold = fs::File::create(&path).unwrap();
        hold.lock().unwrap();
        let build =
            format!("fn main() {{ std::fs::File::open({path:?}).unwrap().lock().unwrap(); }}\n");
        common::write(p.dir.path(), "build.rs", &build);
        edit(p, API, "[src/**, ", "[src/**, build.rs, ");
        let barrier = Barrier::new();
        let copy = format!(
            "copy)\n    if mkdir \"$EVENTS/first\"; then\n        \
             say \"ahead $(nice)\"\n        {}\n    fi\n",
            barrier.line
        );
        edit(
            p,
            "service.sh",
            "start)\n",
            "start)\n    say \"base $(nice)\"\n",
        );
        edit(p, "service.sh", "copy)\n", &copy);
        std::thread::scope(|scope| {
            let run = scope.spawn(|| barrier.beside(|| p.json(RUN, env)));
            go_on(barrier.reached());
            drop(hold);
            let (doc, out) = run.join().unwrap();
            assert!(out.status.success(), "{doc:#}");
        });
        let priority = |key| said(state, key)[0].parse::<i32>().unwrap();
        assert_eq!(priority("ahead"), (priority("base") + 10).min(19));
    });
}

/// How long the other build holds the run's turn, past the limit of the group that waits.
const HELD: u32 = 17;

/// `api` starts at once and waits while `slow` builds for longer than `api` may run. Its tests still
/// get their copies, because the time of another group's build is not its own. Its first call of
/// Cargo waits until `slow` builds, so that `slow` has the turn.
#[test]
fn a_group_that_waited_past_its_limit_for_another_build_still_gets_its_copies() {
    rust_project(SOURCE, |p, state, env| {
        let root = p.dir.path();
        let [held, freed] = ["held", "freed"].map(|name| state.join(name).display().to_string());
        let waits = format!(
            "if test \"${{2-}}\" = metadata; then\n    \
             for look in $(seq 1200); do test ! -e '{held}' || break; sleep 0.05; done\nfi\n\
             exec \"$@\"\n"
        );
        common::write(root, "waits.sh", &waits);
        let after = format!("fn main() {{ assert!(std::path::Path::new({freed:?}).exists()); }}\n");
        common::write(root, "build.rs", &after);
        edit(p, API, "[src/**, ", "[src/**, build.rs, waits.sh, ");
        edit(
            p,
            API,
            "    env: {",
            "    limit: 15s\n    wrap: [sh, waits.sh]\n    env: {",
        );
        slow_crate(p, &held, &freed);
        passed(p, &["run", "api.unit", "slow.unit", "--json"], env);
        assert_eq!(said(state, "test").len(), 2);
        assert_eq!(copies(state), Vec::<String>::new());
    });
}

fn slow_crate(p: &Project, held: &str, freed: &str) {
    let root = p.dir.path();
    let cargo = "[package]\nname='slow'\nversion='0.1.0'\nedition='2024'\n[workspace]\n";
    common::write(root, "slow/Cargo.toml", cargo);
    common::write(root, "slow/src/lib.rs", "#[test]\nfn quick() {}\n");
    let build = format!(
        "fn main() {{\n    std::fs::write({held:?}, \"\").unwrap();\n    \
         std::thread::sleep(std::time::Duration::from_secs({HELD}));\n    \
         std::fs::write({freed:?}, \"\").unwrap();\n}}\n"
    );
    common::write(root, "slow/build.rs", &build);
    common::fixture::lock(&root.join("slow"), "slow");
    let boundary = "language: rust\npaths: [slow/**]\nlint: false\nformat: false\n\
                    typecheck: false\ntest: { unit: {} }\n";
    common::write(root, ".fastgate/boundaries/slow.yaml", boundary);
    common::commit(root, "a crate that builds for long");
}

/// Nobody can say whether that test still uses its copy, so no other test gets one after it.
#[test]
fn a_lost_supervisor_of_a_test_leaves_no_pass_and_no_copy() {
    if common::guard_off() {
        return;
    }
    const KILLS: &str = r#"#[test]
fn one() {
    use std::io::Write;
    let parent = std::os::unix::process::parent_id();
    let program = std::fs::read_link(format!("/proc/{parent}/exe")).unwrap();
    assert!(program.file_name().unwrap().to_str().unwrap().starts_with("fastgate"));
    let log = std::env::var("LOG").unwrap() + "/log";
    let line = format!("live {}\n", std::process::id());
    let log = std::fs::OpenOptions::new().append(true).open(log);
    log.unwrap().write_all(line.as_bytes()).unwrap();
    let kill = std::process::Command::new("kill").args(["-KILL", &parent.to_string()]).status();
    assert!(kill.unwrap().success());
    std::thread::sleep(std::time::Duration::from_secs(60));
}
"#;
    rust_project(KILLS, |p, state, env| {
        let doc = failed(p, RUN, env);
        let unit = common::target(&doc, "api.unit");
        assert_ne!(unit["status"], "passed", "{doc:#}");
        let live = said(state, "live");
        assert!(!live.is_empty(), "{doc:#}");
        for pid in live {
            assert!(!Path::new("/proc").join(&pid).exists(), "{pid}");
        }
        passed(p, GC, env);
        assert_eq!((kept(p, env), copies(state).len()), (0, 0));
    });
}
