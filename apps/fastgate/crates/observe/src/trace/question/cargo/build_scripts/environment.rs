//! Hash the full exec environment and the dependency metadata without retaining values.

use crate::{CargoScriptEnvironment, trace::fields};
use fastgate_tree::Digest;
use std::{
    collections::BTreeSet,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

pub(super) fn decode(block: &str, checkout: &Path) -> Option<CargoScriptEnvironment> {
    let entries = block.strip_prefix('[')?.strip_suffix(']')?;
    let mut bytes = b"fastgate.cargo.script-environment.v1\0".to_vec();
    let mut dependencies = b"fastgate.cargo.dependency-metadata.v1\0".to_vec();
    let mut out_dir = None;
    let mut names = BTreeSet::new();
    for entry in environment_entries(entries)? {
        let entry = fields::quoted(entry)?;
        let (name, value) = entry.split_once('=')?;
        if name.is_empty() || !names.insert(name.to_owned()) {
            return None;
        }
        if name == "OUT_DIR" {
            out_dir = Some(PathBuf::from(value));
        }
        environment_entry(&mut bytes, name, value, checkout);
        if name.starts_with("DEP_") {
            environment_entry(&mut dependencies, name, value, checkout);
        }
    }
    Some(CargoScriptEnvironment {
        digest: Digest::of(&bytes),
        dependencies: Digest::of(&dependencies),
        out_dir,
    })
}

fn environment_entries(entries: &str) -> Option<Vec<&str>> {
    if entries.is_empty() {
        return Some(Vec::new());
    }
    fields::split(entries)
}

fn environment_entry(bytes: &mut Vec<u8>, name: &str, value: &str, checkout: &Path) {
    append(bytes, name.as_bytes());
    let value = value.as_bytes();
    if let Some(relative) = value.strip_prefix(checkout.as_os_str().as_bytes())
        && (relative.is_empty() || relative.starts_with(b"/"))
    {
        bytes.push(1);
        append(bytes, relative);
    } else {
        bytes.push(0);
        append(bytes, value);
    }
}

fn append(into: &mut Vec<u8>, bytes: &[u8]) {
    into.extend((bytes.len() as u64).to_le_bytes());
    into.extend(bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_build_script_environment_binds_undeclared_names_values_and_order() {
        let digest = |block| decode(block, Path::new("/checkout")).unwrap().digest;
        let first = digest(r#"["A=value", "B=other"]"#);
        assert_ne!(first, digest(r#"["A=edit", "B=other"]"#));
        assert_ne!(first, digest(r#"["B=other", "A=value"]"#));
        assert_ne!(first, digest(r#"["A=value"]"#));
        assert_ne!(first, digest(r#"["A=value", "B=other", "C="]"#));
    }

    #[test]
    fn only_whole_checkout_path_values_are_normalized() {
        let one = Path::new("/checkouts/one");
        let two = Path::new("/checkouts/two");
        let first = decode(r#"["A=/checkouts/one/apps/example", "B=/host/path"]"#, one).unwrap();
        let equivalent =
            decode(r#"["A=/checkouts/two/apps/example", "B=/host/path"]"#, two).unwrap();
        assert_eq!(first, equivalent);
        assert_ne!(
            first,
            decode(r#"["A=/checkouts/two/apps/example", "B=/other/path"]"#, two).unwrap()
        );
        assert_ne!(
            decode(r#"["A=/checkouts/one-other/path"]"#, one).unwrap(),
            decode(r#"["A=/checkouts/two-other/path"]"#, two).unwrap()
        );
    }

    #[test]
    fn an_incomplete_or_ambiguous_build_script_environment_refuses() {
        for block in [
            "0x12 /* 2 vars */",
            r#"["A=value", ...]"#,
            r#"["A=value"...]"#,
            r#"["A=one", "A=two"]"#,
            r#"["=value"]"#,
            r#"["NAME_WITHOUT_EQUALS"]"#,
        ] {
            assert_eq!(decode(block, Path::new("/checkout")), None);
        }
    }
}
