use super::*;
use std::fs;

#[test]
fn the_compiler_lines_are_names_and_quoted_values() {
    let text = "debug_assertions\ntarget_os=\"linux\"\nunix\n";
    let cfg = parse(text).unwrap();
    assert!(cfg.contains(&("target_os".to_owned(), Some("linux".to_owned()))));
    assert!(cfg.contains(&("unix".to_owned(), None)));
    assert_eq!(
        parse("target_os=linux\n"),
        None,
        "an unquoted value is not rustc's"
    );
    assert_eq!(parse(""), None);
}

#[test]
fn only_names_the_target_fixes_are_answered() {
    let target = Target::known(parse("target_os=\"linux\"\nunix\npanic=\"unwind\"\n").unwrap());
    assert_eq!(target.sets("target_os", Some("linux")), Some(true));
    assert_eq!(target.sets("target_os", Some("windows")), Some(false));
    assert_eq!(target.sets("windows", None), Some(false));
    // A codegen flag or `--cfg` can change these, so the target's list does not settle them.
    assert_eq!(target.sets("panic", Some("unwind")), None);
    assert_eq!(target.sets("feature", Some("x")), None);
}

#[test]
fn the_locked_profile_folder_names_the_target() {
    let dir = tempfile::tempdir().unwrap();
    let build = dir.path();
    for profile in ["debug", "aarch64-apple-darwin/debug"] {
        fs::create_dir_all(build.join(profile).join("deps")).unwrap();
        fs::write(build.join(profile).join(".cargo-lock"), "").unwrap();
    }
    let host = build.join("debug/deps/libx-0123.rmeta");
    assert_eq!(built_for(build, &host), Some(None));
    let cross = build.join("aarch64-apple-darwin/debug/deps/libx-0123.rmeta");
    assert_eq!(
        built_for(build, &cross),
        Some(Some("aarch64-apple-darwin".into()))
    );
    let unlocked = build.join("other/debug/deps/libx-0123.rmeta");
    assert_eq!(built_for(build, &unlocked), None);
    assert_eq!(built_for(build, Path::new("/elsewhere/libx.rmeta")), None);
}

/// The pinned compiler is on the tests' search path.
#[test]
fn the_compiler_says_what_the_host_and_a_named_target_fix() {
    let rustc = Path::new("rustc");
    let host = Target::of(rustc, None);
    assert_eq!(host.sets("unix", None), Some(cfg!(unix)));
    let windows = Target::of(rustc, Some("x86_64-pc-windows-msvc".into()));
    assert_eq!(windows.sets("target_os", Some("windows")), Some(true));
    let unknown = Target::of(rustc, Some("no-such-target".into()));
    assert_eq!(unknown.sets("target_os", Some("windows")), None);
}
