//! Independent file and Rust case launches own a fresh copy and its cleanup label.
use super::*;

const RECIPE: &str = r#"inputs: []
start:
  - run: [sh, .fastgate/resources/scripts/case.sh, start]
    env: {LOG: 'LOGPATH'}
ready:
  - run: [sh, .fastgate/resources/scripts/case.sh, ready]
    env: {LOG: 'LOGPATH'}
stop:
  - run: [sh, .fastgate/resources/scripts/case.sh, stop]
    env: {LOG: 'LOGPATH'}
"#;
const SCRIPT: &str = r#"set -eu
data=$FASTGATE_DIR/private
case "$1" in
start)
    test "$FASTGATE_COPY/$FASTGATE_COPIES" = 0/1
    test ! -e "$data"
    printf '%s\n' "$FASTGATE_CASE" > "$data"
    printf 'PRIVATE_FILE=%s\nDATABASE_URL=%s\n' "$data" "$FASTGATE_ID" > "$FASTGATE_ENV"
    ;;
ready)
    test "$PRIVATE_FILE" = "$data"
    test "$(cat "$data")" = "$FASTGATE_CASE"
    ;;
stop)
    test "$(head -1 "$data")" = "$FASTGATE_CASE"
    test ! -e "$LOG.block"
    ;;
esac
echo "$1 $FASTGATE_CASE $FASTGATE_ID" >> "$LOG"
"#;
pub(super) const FILES: &str = r#"runner='command'
per-file={files=['cases/*.txt'],command=['sh','client.sh','{file}']}
"#;
const CLIENT: &str = r#"set -eu
test -z "${FASTGATE_CASE-}${PGSERVICE-}"
label="${1#$PWD/}"
test "$(cat "$PRIVATE_FILE")" = "$label"
echo dirty >> "$PRIVATE_FILE"
echo "test $label $DATABASE_URL" >> "$LOG"
"#;
const RUST: &str = r#"runner='rust'
lib=true
"#;
const SOURCE: &str = r#"mod storage {
    fn check(label:&str){
        use std::{fs,env::var,io::Write};
        assert!(var("FASTGATE_CASE").is_err() && var("PGSERVICE").is_err());
        let path = var("PRIVATE_FILE").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap().trim(),label);
        fs::OpenOptions::new().append(true).open(path).unwrap().write_all(b"dirty\n").unwrap();
        let line=format!("test {label} {}\n",var("DATABASE_URL").unwrap());
        fs::OpenOptions::new().append(true).open(var("LOG").unwrap()).unwrap().write_all(line.as_bytes()).unwrap();
    }
    #[test] fn one(){check("storage::one")}
    #[test] fn two(){check("storage::two")}
}
"#;

fn fixture(kind: &str, threads: u32, run: impl FnOnce(&Project, &Path, &[(&str, &str)])) {
    let parallel = threads > 1;
    let state = tempfile::tempdir().unwrap();
    let events = state.path().join("events");
    let path = events.to_str().unwrap();
    with_fixture(&RECIPE.replace("LOGPATH", path), |p, _, env| {
        let root = p.dir.path();
        common::write(root, ".fastgate/resources/scripts/case.sh", SCRIPT);
        common::write(
            root,
            ".fastgate/boundaries/api.toml",
            &format!(
                "paths=['**']\nresources=['web']\n[target.a]\nparallel={parallel}\nenv={{LOG='{path}'}}\n{kind}"
            ),
        );
        common::write(root, "client.sh", CLIENT);
        common::write(root, "cases/one.txt", "one");
        common::write(root, "cases/two.txt", "two");
        if kind == RUST {
            common::write(
                root,
                "Cargo.toml",
                "[package]\nname='native-fixture'\nversion='0.1.0'\nedition='2024'\n",
            );
            common::write(root, "src/lib.rs", SOURCE);
            common::write(
                root,
                "build.rs",
                r#"fn main(){assert!(std::env::var("PRIVATE_FILE").is_err());}"#,
            );
            common::write(root, ".gitignore", "/target\n");
            common::write(root, ".fastignore", "/target/\n");
            common::fixture::lock(root, "native-fixture");
        }
        common::commit(root, "independent cases");
        let mut env = env.to_vec();
        env.extend([
            common::FIXED_QUEUE,
            (common::LIGHT_JOBS.0, "4096"),
            ("PGSERVICE", "other"),
        ]);
        let homes = common::fixture::tool_homes();
        let toolchain = std::env::var("RUSTUP_TOOLCHAIN").ok();
        if kind == RUST {
            env.extend(homes.iter().map(|(k, v)| (*k, v.to_str().unwrap())));
            if let Some(name) = &toolchain {
                env.push(("RUSTUP_TOOLCHAIN", name));
            }
        }
        run(p, &events, &env);
    });
}
const RUN: &[&str] = &["run", "a", "--json"];

fn assert_cycle(log: &str, label: &str) -> String {
    let rows: Vec<_> = log
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let step = parts.next()?;
            (parts.next()? == label).then(|| (step, parts.next().unwrap()))
        })
        .collect();
    assert_eq!(
        rows.iter().map(|r| r.0).collect::<Vec<_>>(),
        ["start", "ready", "test", "stop"],
        "{log}"
    );
    let id = rows[0].1;
    assert!(rows.iter().all(|r| r.1 == id), "{log}");
    id.to_owned()
}

fn isolation(kind: &str, first: &str, second: &str) {
    fixture(kind, 2, |p, log, env| {
        let (doc, out) = p.json(RUN, env);
        assert!(out.status.success(), "{doc}");
        let text = fs::read_to_string(log).unwrap();
        assert_eq!(text.lines().count(), 8, "{text}");
        let a = assert_cycle(&text, first);
        assert_ne!(a, assert_cycle(&text, second));
        let (hit, out) = p.json(RUN, env);
        assert!(out.status.success(), "{hit}");
        common::assert_reused(&hit, &["a"]);
        assert_eq!(fs::read_to_string(log).unwrap(), text);
        let one = ["run", "a", "--json", "--no-cache", "--filter", "one"];
        let (filtered, out) = p.json(&one, env);
        assert!(out.status.success(), "{filtered}");
        let all = fs::read_to_string(log).unwrap();
        let tail = all.strip_prefix(&text).unwrap();
        assert_eq!(tail.lines().count(), 4, "{tail}");
        assert_ne!(a, assert_cycle(tail, first));
        common::write(
            p.dir.path(),
            ".fastgate/resources/scripts/case.sh",
            &format!("{SCRIPT}\n# v2\n"),
        );
        common::commit(p.dir.path(), "case setup changed");
        let (doc, out) = p.json(RUN, env);
        assert!(out.status.success(), "{doc}");
        let after = fs::read_to_string(log).unwrap();
        let tail = after.strip_prefix(&all).unwrap();
        assert_ne!(a, assert_cycle(tail, first));
        assert_cycle(tail, second);
    })
}

#[test]
fn each_file_gets_a_private_copy_after_selection() {
    isolation(FILES, "cases/one.txt", "cases/two.txt")
}

#[test]
fn each_rust_case_gets_a_private_copy_after_listing() {
    isolation(RUST, "storage::one", "storage::two")
}

#[test]
fn command_receives_the_target_name_in_every_copy_step() {
    fixture(
        "runner='command'\ncommand=['sh','client.sh','a']",
        1,
        |p, log, env| {
            let (doc, out) = p.json(RUN, env);
            assert!(out.status.success(), "{doc}");
            assert_cycle(&fs::read_to_string(log).unwrap(), "a");
        },
    )
}

#[test]
fn failed_stop_blocks_the_next_file_and_recovery_uses_the_original_label() {
    fixture(FILES, 1, |p, log, env| {
        let block = log.with_extension("block");
        fs::write(&block, "").unwrap();
        let out = p.run(&["run", "a", "--no-fail-fast", "--json"], env);
        assert!(!out.status.success());
        let attempt = fs::read_to_string(log).unwrap();
        assert_eq!(attempt.lines().count(), 3, "{attempt}");
        fs::remove_file(block).unwrap();
        let (gc, out) = p.json(&["resources", "gc", "--json"], env);
        assert!(out.status.success(), "{gc}");
        let label = attempt.split_whitespace().nth(1).unwrap();
        assert_cycle(&fs::read_to_string(log).unwrap(), label);
    })
}

#[test]
fn individual_cases_reject_a_batch_before_any_resource_starts() {
    fixture(FILES, 2, |p, log, env| {
        let dir = p.dir.path();
        let path = dir.join(".fastgate/resources/team/web.yaml");
        fs::write(
            &path,
            format!("copies: 2\n{}", fs::read_to_string(&path).unwrap()),
        )
        .unwrap();
        common::commit(dir, "unsupported copy batch");
        let (doc, out) = p.json(RUN, env);
        assert!(
            !out.status.success() && doc.to_string().contains("one copy per case"),
            "{doc}"
        );
        assert!(!log.exists());
    });
}

mod deadline;
mod lifecycle;
mod pool;

mod shared_server;
