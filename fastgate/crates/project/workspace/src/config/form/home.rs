//! Checks the settings of this computer in fastgate's home.

use super::keys::home::Home;
use crate::config::de::{Sink, read};
use crate::config::tree::yaml_doc;
use fastgate_diag::{Diagnostic, codes::config as code};
use std::path::Path;

fn is_blank(text: &str) -> bool {
    let blank = |line: &str| line.trim().is_empty() || line.trim_start().starts_with('#');
    text.lines().all(blank)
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
    use fastgate_base::config_files::MAIN;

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
