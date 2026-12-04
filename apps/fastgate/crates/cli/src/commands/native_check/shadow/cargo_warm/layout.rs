//! Associates Cargo's exact output and fingerprint names with one compilation unit.

use std::path::{Path, PathBuf};

#[derive(Clone)]
pub(super) struct Layout {
    pub fingerprints: [PathBuf; 2],
    pub marker: String,
    output_dir: PathBuf,
    target_name: String,
    metadata_hash: String,
}

impl Layout {
    pub(super) fn of(
        root: &Path,
        package: &str,
        target: &str,
        kind: &str,
        test: bool,
        outputs: &[PathBuf],
    ) -> Option<Self> {
        if !cargo_name(package) || !cargo_name(target) {
            return None;
        }
        let target = target.replace('-', "_");
        let prefix = match (kind, test) {
            ("lib" | "proc-macro", false) => "lib",
            ("lib" | "proc-macro", true) => "test-lib",
            ("test", true) => "test-integration-test",
            ("bin", false) => "bin",
            ("bin", true) => "test-bin",
            _ => return None,
        };
        let profile = root.join("debug");
        let mut outputs = outputs
            .iter()
            .filter_map(|output| hash(output, &target).map(|hash| (output, hash)));
        let (output, hash) = outputs.next()?;
        let modern = profile.join("build").join(package).join(hash);
        (output.parent()? == modern.join("out") || output.parent()? == profile.join("deps"))
            .then_some(())?;
        if outputs
            .any(|(other, other_hash)| other_hash != hash || other.parent() != output.parent())
        {
            return None;
        }
        Some(Self {
            fingerprints: [
                modern.join("fingerprint"),
                profile
                    .join(".fingerprint")
                    .join(format!("{package}-{hash}")),
            ],
            marker: format!("{prefix}-{target}"),
            output_dir: output.parent()?.to_owned(),
            target_name: target,
            metadata_hash: hash.to_owned(),
        })
    }

    pub(super) fn owns_timestamp(&self, path: &Path) -> bool {
        self.owns_fingerprint_output(path)
            && path
                .file_name()
                .is_some_and(|name| name == "invoked.timestamp")
    }

    pub(super) fn owns_fingerprint(&self, path: &Path) -> bool {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            return false;
        };
        self.owns_fingerprint_output(path)
            && (name == self.marker
                || name.strip_prefix("dep-") == Some(&self.marker)
                || name.strip_suffix(".json") == Some(&self.marker))
    }

    pub(super) fn owns_fingerprint_output(&self, path: &Path) -> bool {
        path.parent()
            .is_some_and(|parent| self.fingerprints.iter().any(|owned| owned == parent))
    }

    pub(super) fn owns_compiler_output(&self, path: &Path) -> bool {
        path.parent() == Some(self.output_dir.as_path())
            && hash(path, &self.target_name) == Some(self.metadata_hash.as_str())
    }
}

pub(super) fn cargo_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn hash<'a>(output: &'a Path, target: &str) -> Option<&'a str> {
    let name = output.file_name()?.to_str()?;
    let (stem, extension) = name.rsplit_once('.').unwrap_or((name, ""));
    let (name, hash) = stem.rsplit_once('-')?;
    (matches!(extension, "" | "rmeta" | "rlib" | "so" | "a")
        && (name == target || name.strip_prefix("lib") == Some(target))
        && valid_hash(hash))
    .then_some(hash)
}

pub(super) fn valid_hash(hash: &str) -> bool {
    hash.len() == 16
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "/build";

    #[test]
    fn a_rebuilt_unit_owns_only_its_exact_old_fingerprint_names() {
        let layout = crate_layout("lib", false, "core", "0123456789abcdef");
        let modern = Path::new("/build/debug/build/demo-core/0123456789abcdef/fingerprint");
        let legacy = Path::new("/build/debug/.fingerprint/demo-core-0123456789abcdef");
        assert!(layout.owns_fingerprint(&modern.join("dep-lib-core")));
        assert!(layout.owns_fingerprint(&legacy.join("lib-core")));
        assert!(layout.owns_fingerprint(&modern.join("lib-core.json")));
        assert!(!layout.owns_fingerprint(&modern.join("dep-test-lib-core")));
        assert!(!layout.owns_fingerprint(&modern.join("output-lib-core")));
        assert!(layout.owns_fingerprint_output(&modern.join("output-lib-core")));
        assert!(!layout.owns_fingerprint_output(&modern.join("../out/output-lib-core")));
        assert!(!layout.owns_fingerprint_output(Path::new(
            "/build/debug/build/demo-core/1123456789abcdef/fingerprint/output-lib-core"
        )));
        assert!(layout.owns_timestamp(&modern.join("invoked.timestamp")));
        assert!(!layout.owns_timestamp(&modern.join("other.timestamp")));
        assert!(!layout.owns_timestamp(&modern.join("dir/invoked.timestamp")));
        assert!(!layout.owns_fingerprint(&modern.join("alias/../dep-lib-core")));
        assert!(!layout.owns_fingerprint(Path::new(
            "/build/debug/build/demo-core/1123456789abcdef/fingerprint/dep-lib-core"
        )));
    }

    #[test]
    fn a_test_harness_has_a_separate_fingerprint() {
        let layout = crate_layout("test", true, "integration-tests", "fedcba9876543210");
        assert!(layout.owns_fingerprint(Path::new(
            "/build/debug/build/demo-core/fedcba9876543210/fingerprint/dep-test-integration-test-integration_tests"
        )));
    }

    #[test]
    fn cargo_build_layout_ties_the_fingerprint_to_the_actual_output_directory() {
        let root = Path::new(ROOT);
        let files =
            [root
                .join("debug/build/demo-core/0123456789abcdef/out/libcore-0123456789abcdef.rmeta")];
        let layout = Layout::of(root, "demo-core", "core", "lib", false, &files).unwrap();
        assert!(layout.owns_fingerprint(Path::new(
            "/build/debug/build/demo-core/0123456789abcdef/fingerprint/dep-lib-core"
        )));
        assert!(Layout::of(root, "another-package", "core", "lib", false, &files).is_none());
    }

    #[test]
    fn contradictory_or_unhashed_outputs_do_not_identify_a_fingerprint() {
        let root = Path::new(ROOT);
        let paths = [
            root.join("debug/deps/libcore-0123456789abcdef.rmeta"),
            root.join("debug/deps/libcore-1123456789abcdef.rmeta"),
        ];
        assert!(Layout::of(root, "demo-core", "core", "lib", false, &paths).is_none());
        let unqualified = [root.join("debug/libcore.rmeta")];
        assert!(Layout::of(root, "demo-core", "core", "lib", false, &unqualified).is_none());
    }

    fn crate_layout(kind: &str, test: bool, name: &str, hash: &str) -> Layout {
        let root = Path::new(ROOT);
        let normalized = name.replace('-', "_");
        let outputs = [root.join(format!("debug/deps/lib{normalized}-{hash}.rmeta"))];
        Layout::of(root, "demo-core", name, kind, test, &outputs).unwrap()
    }
}
