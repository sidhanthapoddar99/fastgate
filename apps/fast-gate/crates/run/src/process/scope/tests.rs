use super::*;

fn run_slice(id: &str) -> RunSlice {
    let name = format!("fastgate_{}.slice", clean(id));
    RunSlice {
        dir: PathBuf::from("/sys/fs/cgroup/x").join(&name),
        name,
    }
}

#[test]
fn a_target_slice_nests_in_the_runs_and_each_scope_has_its_own_unit() {
    let run = run_slice("20261129-0830-ab");
    assert_eq!(run.name, "fastgate_20261129_0830_ab.slice");
    let s = run.target(3);
    assert_eq!(s.name, "fastgate_20261129_0830_ab-3.slice");
    assert!(
        s.dir
            .ends_with("fastgate_20261129_0830_ab.slice/fastgate_20261129_0830_ab-3.slice")
    );
    let a = s.prefix(Path::new("/m"), &[]);
    let b = s.prefix(Path::new("/m"), &[]);
    assert_ne!(a, b, "two scopes never share a unit name");
    assert!(
        a.iter()
            .any(|x| x == "--unit=fastgate_20261129_0830_ab_3_0"),
        "{a:?}"
    );
    assert_eq!(
        a.iter().rev().nth(1).map(String::as_str),
        Some("/x/fastgate_20261129_0830_ab.slice/fastgate_20261129_0830_ab-3.slice")
    );
    assert_eq!(a.last().map(String::as_str), Some("0"));
}

/// Runs the check as a child's scope does, with `root` for the cgroup root and `want` for the
/// target's slice, then `echo ran`.
fn check(root: &Path, want: &str, marker: &Path) -> std::process::Output {
    Command::new("sh")
        .args(["-c", CHECK, "fast-gate-guard"])
        .arg(marker)
        .arg(root)
        .args([want, "0", "echo", "ran"])
        .output()
        .expect("sh runs")
}

fn own_cgroup() -> String {
    std::fs::read_to_string("/proc/self/cgroup")
        .expect("cgroup")
        .lines()
        .find_map(|l| l.strip_prefix("0::"))
        .expect("a v2 line")
        .to_owned()
}

#[test]
fn a_child_starts_its_command_only_under_its_slice_with_swap_off() {
    let dir = tempfile::tempdir().expect("temp");
    let want = own_cgroup();
    let parent = Path::new(&want).parent().expect("a parent").to_owned();
    let limit = dir
        .path()
        .join(parent.strip_prefix("/").expect("absolute"))
        .join("memory.swap.max");
    std::fs::create_dir_all(limit.parent().expect("folder")).expect("mkdir");
    let marker = dir.path().join("m");
    for (value, starts) in [(Some("0\n"), true), (Some("max\n"), false), (None, false)] {
        let _ = std::fs::remove_file(&limit);
        if let Some(v) = value {
            std::fs::write(&limit, v).expect("write");
        }
        let _ = std::fs::remove_file(&marker);
        let out = check(dir.path(), &want, &marker);
        let ran = String::from_utf8_lossy(&out.stdout).contains("ran");
        assert_eq!(ran, starts, "{value:?}: {out:?}");
        assert_eq!(marker.exists(), starts, "{value:?}");
        if !starts {
            assert_eq!(out.status.code(), Some(REFUSED_EXIT), "{value:?}");
        }
    }
    std::fs::write(&limit, "0\n").expect("write");
    let _ = std::fs::remove_file(&marker);
    let elsewhere = check(dir.path(), "/not/this/one", &marker);
    assert_eq!(elsewhere.status.code(), Some(REFUSED_EXIT), "{elsewhere:?}");
    assert!(
        !marker.exists(),
        "a child outside its slice never starts its command"
    );
}

#[test]
fn the_check_sets_the_targets_settings_only_after_it_and_for_the_command_alone() {
    let dir = tempfile::tempdir().expect("temp");
    let want = own_cgroup();
    let parent = Path::new(&want).parent().expect("a parent").to_owned();
    let limit = dir
        .path()
        .join(parent.strip_prefix("/").expect("absolute"))
        .join("memory.swap.max");
    std::fs::create_dir_all(limit.parent().expect("folder")).expect("mkdir");
    std::fs::write(&limit, "0\n").expect("write");
    let marker = dir.path().join("m");
    let env = [
        ("SHOWN".to_owned(), "a b\n$c 'd'".to_owned()),
        ("EMPTY".to_owned(), String::new()),
    ];
    let out = Command::new("sh")
        .args(["-c", CHECK, "fast-gate-guard"])
        .arg(&marker)
        .arg(dir.path())
        .args([want.as_str(), "2", "SHOWN", "EMPTY"])
        .args([
            "sh",
            "-c",
            "printf '%s|%s|%s' \"$SHOWN\" \"${EMPTY-unset}\" \"${FASTGATE_GUARD_V_0-gone}\"",
        ])
        .envs(guard_env(&env))
        .output()
        .expect("sh runs");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "a b\n$c 'd'||gone",
        "{out:?}"
    );
}
