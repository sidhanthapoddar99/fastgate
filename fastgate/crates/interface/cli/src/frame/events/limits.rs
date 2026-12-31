//! Restrictions on the command as a whole. A check can also have limits of its own.

use fastgate_queue::machine::{self, Limit};
use fastgate_workspace::config::Loaded;

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct RunLimits {
    pub cores: Option<Limit>,
    pub serial: Option<&'static str>,
}

impl RunLimits {
    pub(crate) fn of(loaded: &Loaded) -> Self {
        let serial = loaded
            .project
            .test
            .parallel
            .as_ref()
            .is_some_and(|p| !p.value);
        Self {
            cores: machine::limit(),
            serial: serial.then(|| serial_text(&loaded.options.set_args())),
        }
    }

    pub(super) fn notes(self) -> impl Iterator<Item = String> {
        self.cores
            .map(|limit| limit.to_string())
            .into_iter()
            .chain(self.serial.map(str::to_owned))
    }
}

fn serial_text(args: &[&str]) -> &'static str {
    if args.iter().any(|arg| arg.starts_with("checks.parallel=")) {
        "one test at a time in each check (--set checks.parallel=false)"
    } else {
        "one test at a time in each check (checks.parallel in the config)"
    }
}

#[cfg(test)]
mod tests {
    use super::serial_text;

    #[test]
    fn only_an_override_of_the_project_setting_names_the_flag() {
        let config = "one test at a time in each check (checks.parallel in the config)";
        assert_eq!(serial_text(&[]), config);
        assert_eq!(serial_text(&["checks.fail-fast=false"]), config);
        assert_eq!(
            serial_text(&["checks.parallel=false"]),
            "one test at a time in each check (--set checks.parallel=false)"
        );
    }
}
