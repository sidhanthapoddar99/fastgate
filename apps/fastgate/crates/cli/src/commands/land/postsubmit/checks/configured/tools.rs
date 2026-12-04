//! Activate the checked project's tools before the postsubmit worker starts building evidence.

use super::super::tool_evidence::declaration_digest;
use fastgate_diag::{Diagnostic, Result, codes::run::POSTSUBMIT_TOOLS};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const ACTIVATE: &str = concat!(
    include_str!("../../../../../../../../../../scripts/common/_tools.sh"),
    r#"
set -euo pipefail
err() { printf '%s\n' "$*" >&2; }
postsubmit_cwd=$(pwd -P) || exit 3
readonly postsubmit_cwd
CTL_ROOT=$1
shift
unset CTL_TOOLS_ACTIVE_ROOT
activate_tools || exit 3
cd -- "$postsubmit_cwd" || exit 3
export CTL_ROOT="$postsubmit_cwd" CTL_TOOLS_ACTIVE_ROOT="$postsubmit_cwd"
exec -- "$@"
"#
);

pub(super) fn worker_args(request: &Path, checkout: &Path, anchor: &Path) -> Result<Vec<OsString>> {
    Ok(vec![
        "/bin/bash".into(),
        "-c".into(),
        ACTIVATE.into(),
        "fastgate-postsubmit-tools".into(),
        activation_root(checkout, anchor)?.into_os_string(),
        std::env::current_exe()
            .map_err(|why| fault(format!("could not resolve the postsubmit worker: {why}")))?
            .into_os_string(),
        super::WORKER.into(),
        request.as_os_str().to_owned(),
    ])
}

fn activation_root(checkout: &Path, anchor: &Path) -> Result<PathBuf> {
    let checkout = canonical(checkout)?;
    if !declares_mise(&checkout)? {
        return Ok(checkout);
    }
    let registered = canonical(anchor)?;
    if registered.as_path() != anchor {
        return Err(fault(format!(
            "the registered tool activation root {} no longer resolves to itself",
            anchor.display()
        )));
    }
    if registered != checkout && declaration_digest(&registered)? != declaration_digest(&checkout)?
    {
        // A distinct toolchain needs activation in its own checkout under normal mise trust.
        return Ok(checkout);
    }
    Ok(registered)
}

fn declares_mise(checkout: &Path) -> Result<bool> {
    for name in [".mise.toml", "mise.toml"] {
        let file = checkout.join(name);
        match fs::symlink_metadata(&file) {
            Ok(_) => return Ok(true),
            Err(why) if why.kind() == io::ErrorKind::NotFound => {}
            Err(why) => return Err(fault(format!("could not check {}: {why}", file.display()))),
        }
    }
    Ok(false)
}

fn canonical(root: &Path) -> Result<PathBuf> {
    root.canonicalize()
        .map_err(|why| fault(format!("could not resolve {}: {why}", root.display())))
}

fn fault(cause: impl Into<String>) -> Box<Diagnostic> {
    Diagnostic::error(&POSTSUBMIT_TOOLS, cause.into()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternate_activation_requires_the_checked_tool_declarations() {
        let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        let home = tempfile::tempdir_in(target).unwrap();
        let anchor = home.path().join("registered");
        let checkout = home.path().join("checked");
        for root in [&anchor, &checkout] {
            fs::create_dir(root).unwrap();
            fs::write(root.join(".mise.toml"), "[tools]\n").unwrap();
            fs::write(
                root.join("rust-toolchain.toml"),
                "[toolchain]\nchannel = 'stable'\n",
            )
            .unwrap();
        }
        let anchor = anchor.canonicalize().unwrap();
        assert_eq!(activation_root(&checkout, &anchor).unwrap(), anchor);
        fs::write(
            checkout.join("rust-toolchain.toml"),
            "[toolchain]\nchannel = 'nightly'\n",
        )
        .unwrap();
        assert_eq!(
            activation_root(&checkout, &anchor).unwrap(),
            checkout.canonicalize().unwrap()
        );
    }
}
