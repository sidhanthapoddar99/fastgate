//! The bytes of one verdict key, captured under a fixed case key. A store that keys the same run
//! with other bytes loses every pass it holds, or finds one that another run stored.

use super::*;
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;

const CASE_KEY: [u8; 32] = *b"fastgate pinned verdict key 0001";

/// The selector of [`pinned_key`] with its settings.
const SELECTOR: &str = "ded75dd7347409225dd89105a85a05151fcbfa2bcba66e0d2c4c1a43a5894398";

/// The selector of [`pinned_key`] with empty settings.
const PLAIN_SELECTOR: &str = "f9667579fdc6cca1871610d4aaa639f919c34af9c950bdde0e167db962c80daa";

/// The parts of [`pinned_key`] with its settings.
const PARTS: [(&str, &str); 11] = [
    (
        "action",
        "367e432750545fb380692bfac381a225b40d9d68934597b105100f71fcbd8c6b",
    ),
    (
        "configuration",
        "c44ba5b11dd4af63a2c40e3535f50b869a1c8704a8ce7f6fe6876745703d5adc",
    ),
    (
        "declared inputs",
        "835dd623b4d922fb35b5b79219af605767fbdf321331696fcfbb54db2736da3b",
    ),
    (
        "environment",
        "b2cc29bc8c8895cb46b3c79e2303455a5904737841d725bf1b09857f01d0428b",
    ),
    (
        "install marker",
        "83274183a10e86ea629908501d071ea3fccd204783a324cccddf132f64ea770f",
    ),
    (
        "lockfiles and tool settings",
        "6f2d2cb13c4fafef02ad93e24bbb68005c4bcb9f387dad9a2f7d54042e2efb4c",
    ),
    (
        "platform",
        "2f166c629c545542d120886003b2504e6ceee1df0b12f41ca4c68619771b667b",
    ),
    (
        "repository scope",
        "a45fd8a40f4ced281b8bcfc154b8e27816dfeb064177f60ccd35ae49fe9dc4db",
    ),
    (
        "settings",
        "effb927b65615bd11ffa34f5ef4ec750e590e25cfa94da9b97d0598ba7687ace",
    ),
    (
        "toolchain",
        "973aa5567c822f3eb4068cdea69fc2e4448a4b5314e81ed2e4030e56a2f95602",
    ),
    (
        "tools",
        "069b0ed1523b24081444661ecc48adccafbb1f740b00e5fd0ce127470e48741c",
    ),
];

/// The hash of each variable of [`pinned_key`].
const ENVIRONMENT: [(&str, &str); 2] = [
    (
        "CARGO_TARGET_DIR",
        "7b7588cfe8c80e4424f669a2a2f60237f5b013eebed96fe0009e3f7d3290ea0d",
    ),
    (
        "RUST_LOG",
        "5806782dd40797b0a9f6209415c7c6e288e6e71351ae3d5a69003cd7afe2d8fe",
    ),
];

impl Fixture {
    /// A store whose home holds the case key `key`, so the keys it makes are the same in every run.
    fn with_case_key(key: [u8; 32]) -> Self {
        Self::in_home(|home| {
            let path = home.root().join("case-key");
            fs::write(&path, key).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        })
    }
}

/// One run with an input of every kind and of every category, and the root's path in its action,
/// environment and facts, keyed in a fixed scope. Its key holds no stat data, so it is the same in
/// every run of the test.
fn pinned_key(store: &Results, settings: &[u8]) -> VerdictKey {
    let root = Path::new("/pinned/checkout");
    let scope = VerdictScope {
        root,
        common_git_dir: Path::new("/pinned/checkout/.git"),
        project_prefix: "app/",
    };
    let stamp =
        |path: &str, kind, byte| InputStamp::listed((path.into(), kind), [byte; 32], vec![]);
    let inputs = [
        stamp("fastgate.toml", InputKind::Content, 1),
        stamp("/usr/bin/cc", InputKind::Executable, 2),
        stamp("/usr/include/zlib.h", InputKind::NativeContent, 3),
        stamp("node_modules/.package-lock.json", InputKind::Metadata, 4),
        stamp("Cargo.lock", InputKind::Content, 5),
        stamp("src/lib.rs", InputKind::Content, 6),
        stamp("target/debug/libdep.rlib", InputKind::CompiledBytes, 7),
        stamp("target/debug/build/dep/out", InputKind::CompiledDir, 8),
        stamp("target/debug/deps/libdep.so", InputKind::CompiledLink, 9),
    ];
    let run = KeyedRun {
        action: &[
            "cargo".into(),
            "test".into(),
            "--manifest-path=/pinned/checkout/Cargo.toml".into(),
        ],
        settings,
        environment: &[
            ("CARGO_TARGET_DIR".into(), "/pinned/checkout/target".into()),
            ("RUST_LOG".into(), "debug".into()),
        ],
        configs: &[root.join("fastgate.toml")],
        inputs: &inputs,
        whole: None,
        facts: &[("sysroot".into(), "/pinned/checkout/toolchain".into())],
    };
    store.verdict_key(scope, "unit:core", run)
}

fn named(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    let pairs = pairs
        .iter()
        .map(|(name, hash)| (name.to_string(), hash.to_string()));
    pairs.collect()
}

#[test]
fn with_its_settings_and_without() {
    assert_eq!(env!("FASTGATE_CACHE_TARGET"), "x86_64-unknown-linux-gnu");
    let fixture = Fixture::with_case_key(CASE_KEY);
    let key = pinned_key(&fixture.store, b"{\"build\":{}}");
    assert_eq!(key.selector, SELECTOR);
    assert_eq!(key.parts, named(&PARTS));
    assert_eq!(key.environment, named(&ENVIRONMENT));
    // Empty settings add no part, and change nothing else but the selector.
    let plain = pinned_key(&fixture.store, b"");
    assert_eq!(plain.selector, PLAIN_SELECTOR);
    let mut parts = key.parts.clone();
    parts.remove("settings");
    assert_eq!(plain.parts, parts);
    assert_eq!(plain.environment, key.environment);
}

#[test]
fn after_a_failure() {
    let fixture = Fixture::with_case_key(CASE_KEY);
    let store = &fixture.store;
    let failed = pinned_key(store, b"");
    let mut key = pinned_key(store, b"{\"build\":{}}");
    let root = fixture.root.path();
    store.since_failure([&mut key], &failed, root);
    assert_eq!(key.selector, SELECTOR, "no failure is remembered yet");
    store.remember_failure(&failed, "run-1");
    let mut other = failed.clone();
    store.since_failure([&mut key, &mut other], &failed, root);
    let since = |key: &VerdictKey, plain: &str| {
        let suffix = key.selector.strip_prefix(plain).unwrap().to_owned();
        assert!(suffix.starts_with(" since run-1-"), "{suffix}");
        suffix
    };
    assert_eq!(since(&other, PLAIN_SELECTOR), since(&key, SELECTOR));
}

/// The selector that [`pinned_key`] with its settings had under the last format. Every pass stored
/// then rests on rules that no longer hold, so it misses once.
const LAST_FORMAT_SELECTOR: &str =
    "650d2f7aa21131422f030bfd46fa5e08eb67c7dda4401cd21292c7a444d70da6";

#[test]
fn a_pass_of_the_last_format_is_not_found() {
    let fixture = Fixture::with_case_key(CASE_KEY);
    let store = &fixture.store;
    let root = fixture.root.path();
    let key = pinned_key(store, b"{\"build\":{}}");
    let mut last = key.clone();
    last.selector = LAST_FORMAT_SELECTOR.into();
    let pass = VerdictPass {
        origin: "last".into(),
        counts: counts(),
        cases: store.verdict_cases(["case"]),
    };
    let attempt = attempt(store, root, "unit:core", &last);
    store
        .remember_verdict(root, &attempt, &last, pass, Vec::new())
        .unwrap();
    let found = |key: &VerdictKey| {
        let lookup =
            store.lookup_verdict(root, "unit:core", key, &Stamps::default(), SampleRate(0));
        let (_, found) = lookup.into_attempt().unwrap();
        matches!(found, Lookup::Hit(_))
    };
    assert!(found(&last), "the pass of the last format is stored");
    assert!(!found(&key), "and this format does not find it");
}
