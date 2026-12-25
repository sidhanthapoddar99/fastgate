//! The settings file of this computer in fastgate's home: its name, the one of an older fastgate
//! that may stand there alone, and whether a text can be it.

use super::keys::home::Home;
use crate::config::de::{Sink, read};
use crate::config::keys::global::GLOBAL_FILE as OLD_FILE;
use crate::config::tree::yaml_doc;
use fastgate_diag::{Diagnostic, Location, codes::config as code};
use std::path::{Path, PathBuf};

/// The file's name inside fastgate's home.
pub const FILE: &str = "fastgate.yaml";
/// What turns the old file into the new one.
const MIGRATE: &str = "fastgate config migrate --global";

/// The settings file that an older fastgate read in `home`, when no new one stands beside it.
pub fn old_alone(home: &Path) -> Option<PathBuf> {
    let old = home.join(OLD_FILE);
    (!home.join(FILE).exists() && old.exists()).then_some(old)
}

/// Says that `old` waits to be turned into the new form, and with what.
pub fn wants_migration(old: &Path) -> Diagnostic {
    let cause = format!(
        "this file holds the settings of this computer in the form of fastgate 0.8; `{MIGRATE}` \
         shows them as {FILE}, and with `--write` it writes them"
    );
    let at = Location::file(old.to_owned());
    Diagnostic::warning(&code::OLD_CONFIG, cause)
        .at(at)
        .next(MIGRATE)
}

/// Whether fastgate can read `text` as the settings of `file`. A key it does not know is no
/// fault, because every fastgate version on the computer reads this one file.
pub fn checked(text: &str, file: &Path) -> Result<(), Vec<Diagnostic>> {
    let mut faults = faults(text, file);
    faults.retain(|fault| fault.code.id != code::UNKNOWN_KEY.id);
    if faults.is_empty() {
        Ok(())
    } else {
        Err(faults)
    }
}

/// Everything in `text` that this fastgate does not take as it stands there, unknown keys too.
pub fn faults(text: &str, file: &Path) -> Vec<Diagnostic> {
    let blank = |line: &str| line.trim().is_empty() || line.trim_start().starts_with('#');
    if text.lines().all(blank) {
        return Vec::new();
    }
    let node = match yaml_doc::parse(text, file) {
        Ok(node) => node,
        Err(why) => return vec![*why],
    };
    let sink = Sink::default();
    let _: Option<Home> = read(&node, "", &sink);
    sink.into_diagnostics()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_file_counts_only_while_no_new_one_stands_beside_it() {
        let home = tempfile::tempdir().expect("temp");
        assert_eq!(old_alone(home.path()), None);
        let old = home.path().join(OLD_FILE);
        std::fs::write(&old, "").expect("write");
        assert_eq!(old_alone(home.path()), Some(old));
        std::fs::write(home.path().join(FILE), "").expect("write");
        assert_eq!(old_alone(home.path()), None);
    }

    #[test]
    fn a_wrong_value_is_a_fault_and_a_key_of_another_version_is_not() {
        let check = |text: &str| checked(text, FILE.as_ref()).map_err(|faults| faults.len());
        assert_eq!(check("# nothing\n\n"), Ok(()));
        assert_eq!(
            check("reserve:\n  cpu: 25%\n  later: 1\nlater: {}\n"),
            Ok(())
        );
        assert_eq!(check("reserve:\n  cpu: [1]\n"), Err(1));
        assert_eq!(check("reserve: &x {}\n"), Err(1));
    }
}
