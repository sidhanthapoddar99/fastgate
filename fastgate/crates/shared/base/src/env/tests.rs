use super::*;
use std::collections::BTreeSet;

#[test]
fn every_fastgate_name_is_distinct_and_shares_the_prefix() {
    let names: BTreeSet<&str> = ALL.into_iter().collect();
    assert_eq!(names.len(), ALL.len());
    assert!(names.iter().all(|name| name.starts_with(PREFIX)));
}

#[test]
fn the_lease_list_holds_the_lease_names_and_the_tool_widths() {
    assert_eq!(LEASE_ENV_NAMES[..3], [LEASE_ENV, THREADS_ENV, MEMORY_ENV]);
    assert_eq!(LEASE_ENV_NAMES[3..7], TOOL_WIDTH_ENV_NAMES);
    assert_eq!(LEASE_ENV_NAMES[7], SLOTS_ENV);
}

#[test]
fn a_name_is_folded_to_upper_case_only_where_case_is_ignored() {
    assert_eq!(fold_name_on("Path".into(), true), "PATH");
    assert_eq!(fold_name_on("Path".into(), false), "Path");
}

#[test]
fn the_carried_names_are_the_locale_and_java_and_windows_adds_its_system_root() {
    let names = carried_names();
    assert_eq!(names[..4], ["JAVA_HOME", "LANG", "LC_ALL", "LC_CTYPE"]);
    assert_eq!(names.contains(&"SYSTEMROOT"), cfg!(windows));
    assert_eq!(default_path().is_some(), cfg!(unix));
}

#[test]
fn display_term_encodes_and_decodes_both_values() {
    assert_eq!(encode_display_term(None, None), None);
    let encoded = encode_display_term(Some("xterm-256color"), Some("truecolor")).unwrap();
    assert_eq!(
        decode_display_term(&encoded),
        ("xterm-256color".into(), "truecolor".into())
    );
    let dumb = encode_display_term(Some("dumb"), None).unwrap();
    assert_eq!(decode_display_term(&dumb), ("dumb".into(), String::new()));
}

#[test]
fn fixed_locale_prefers_c_utf8_then_en_us_utf8_then_c() {
    assert_eq!(fixed_locale().is_some(), cfg!(unix));
    if cfg!(unix) {
        assert!(matches!(
            fixed_locale(),
            Some("C.UTF-8" | "en_US.UTF-8" | "C")
        ));
    }
    assert_eq!(
        select_fixed_locale("C\nC.utf8\nen_US.utf8\nPOSIX\n"),
        "C.UTF-8"
    );
    assert_eq!(select_fixed_locale("C\nC.UTF-8\nPOSIX\n"), "C.UTF-8");
    assert_eq!(
        select_fixed_locale("C\nPOSIX\nen_US.UTF-8\n"),
        "en_US.UTF-8"
    );
    assert_eq!(select_fixed_locale("C\nPOSIX\nen_US.utf8\n"), "en_US.UTF-8");
    assert_eq!(select_fixed_locale("C\nPOSIX\nfr_FR.UTF-8\n"), "C");
    assert_eq!(select_fixed_locale(""), "C");
}

#[test]
fn inherited_fixed_locale_skips_probe_when_already_normalized() {
    assert_eq!(
        inherited_fixed_locale(Some("C.UTF-8"), false, false, false),
        Some("C.UTF-8")
    );
    assert_eq!(
        inherited_fixed_locale(Some("en_US.UTF-8"), false, false, false),
        None
    );
    assert_eq!(
        inherited_fixed_locale(Some("en_US.UTF-8"), true, false, false),
        Some("en_US.UTF-8")
    );
    assert_eq!(
        inherited_fixed_locale(Some("en_US.UTF-8"), false, true, false),
        Some("en_US.UTF-8")
    );
    assert_eq!(
        inherited_fixed_locale(Some("en_US.UTF-8"), false, true, true),
        None
    );
    assert_eq!(inherited_fixed_locale(Some("C"), false, false, false), None);
    assert_eq!(
        inherited_fixed_locale(Some("C"), true, false, false),
        Some("C")
    );
    for name in ["LANG", "LANGUAGE", "LC_ALL", "LC_CTYPE", "LC_TIME"] {
        assert!(is_locale_name(name), "{name}");
    }
    assert!(!is_locale_name("PATH"));
}

#[test]
fn strict_tool_names_match_expected_variables() {
    for allowed in [
        "PATH",
        "HOME",
        "TMPDIR",
        "LC_ALL",
        "CARGO_HOME",
        "CARGO_TARGET_DIR",
        "RUSTUP_HOME",
        "RUSTUP_TOOLCHAIN",
        "RUSTFLAGS",
        "RUSTC_WRAPPER",
        "CC",
        "PKG_CONFIG_PATH",
    ] {
        assert!(is_strict_tool_name(allowed), "{allowed}");
    }
    for excluded in [
        "USER",
        "DISPLAY",
        "XDG_RUNTIME_DIR",
        "CARGO_BIN_EXE_fastgate",
        "CARGO_PKG_NAME",
        "CARGO_MANIFEST_DIR",
        "AMBIENT_SECRET",
    ] {
        assert!(!is_strict_tool_name(excluded), "{excluded}");
    }
}
