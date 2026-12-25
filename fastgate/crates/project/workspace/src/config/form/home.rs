//! The settings file of this computer in fastgate's home: its name, the one of an older fastgate
//! that may stand there alone, and whether a text can be it.

use super::SINCE;
use super::keys::home::Home;
use crate::config::de::{Sink, read};
use crate::config::tree::yaml_doc;
use fastgate_base::config_files::{MAIN, OLD_MAIN};
use fastgate_diag::{Diagnostic, Location, codes::config as code};
use std::path::{Path, PathBuf};

/// The settings file that an older fastgate read in `home`, when no new one stands beside it.
pub fn old_alone(home: &Path) -> Option<PathBuf> {
    let old = home.join(OLD_MAIN);
    (!home.join(MAIN).exists() && old_sets(&old)).then_some(old)
}

/// The settings file that an older fastgate still reads in `home`, when a new one stands beside it.
pub fn old_beside_new(home: &Path) -> Option<PathBuf> {
    let old = home.join(OLD_MAIN);
    (home.join(MAIN).exists() && old_sets(&old)).then_some(old)
}

/// Whether the settings file of an older fastgate is there and sets something. fastgate 0.8 put one
/// into each home with nothing in it but comments, and nobody has to move that one.
pub fn old_sets(old: &Path) -> bool {
    old.exists() && std::fs::read_to_string(old).map_or(true, |text| !is_blank(&text))
}

/// Only comments and empty lines, which YAML and TOML write alike.
fn is_blank(text: &str) -> bool {
    let blank = |line: &str| line.trim().is_empty() || line.trim_start().starts_with('#');
    text.lines().all(blank)
}

/// Says that nothing reads `old`, and which version can still turn it into the new form.
pub fn not_read(old: &Path) -> Diagnostic {
    let cause = format!(
        "this file holds the settings of this computer in the form of fastgate 0.8, which nothing \
         reads any more. Write them into {MAIN}, or let fastgate {SINCE} do it, the last version \
         that can: `fastgate config migrate --global --write`"
    );
    let at = Location::file(old.to_owned());
    Diagnostic::warning(&code::OLD_CONFIG, cause)
        .at(at)
        .next("fastgate help home-folder")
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
    if is_blank(text) {
        return Vec::new();
    }
    let node = match yaml_doc::parse_file(text, file) {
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
        let old = home.path().join(OLD_MAIN);
        std::fs::write(&old, "# [reserve]\n\n# cpu = \"25%\"\n").expect("write");
        assert_eq!(old_alone(home.path()), None, "it sets nothing");
        std::fs::write(&old, "[reserve]\n").expect("write");
        assert_eq!(old_alone(home.path()), Some(old.clone()));
        assert_eq!(old_beside_new(home.path()), None);
        std::fs::write(home.path().join(MAIN), "").expect("write");
        assert_eq!(old_alone(home.path()), None);
        assert_eq!(old_beside_new(home.path()), Some(old));
    }

    #[test]
    fn a_wrong_value_is_a_fault_and_a_key_of_another_version_is_not() {
        let check = |text: &str| checked(text, MAIN.as_ref()).map_err(|faults| faults.len());
        assert_eq!(check("# nothing\n\n"), Ok(()));
        assert_eq!(
            check("reserve:\n  cpu: 25%\n  later: 1\nlater: {}\n"),
            Ok(())
        );
        assert_eq!(check("reserve:\n  cpu: 4\n"), Ok(()));
        assert_eq!(check("reserve:\n  cpu: [1]\n"), Err(1));
        assert_eq!(check("reserve: &x {}\n"), Err(1));
    }
}
