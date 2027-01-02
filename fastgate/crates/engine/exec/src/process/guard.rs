//! Whether a run's children must run under fastgate's memory guard: each target's process tree
//! in a systemd user slice of its own, swap off, its memory read from the slice's cgroup.
//!
//! The guard is required by default, so a build never runs unguarded by accident. A machine with
//! no user systemd, such as a CI container, turns it off by name, and fastgate then accepts `off`
//! only when it verifies that nothing it starts can swap: the machine has no swap, or its own
//! cgroup or one above it holds `memory.swap.max` at 0. Otherwise the run stops before any
//! target, exit 3, so an unguarded run on a normal machine is never silent.

use fastgate_base::env::GUARD_ENV;
use fastgate_diag::{Diagnostic, codes::run as code};
#[cfg(any(target_os = "linux", test))]
use std::path::{Path, PathBuf};

/// The guard's setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Guard {
    /// Every child runs in the target's slice; a run that cannot start one stops before any target.
    Required,
    /// Children run in fastgate's own process group, with no memory guard and no measured peak.
    Off,
}

impl Guard {
    /// A present operating-system value must be valid text before it can select a guard.
    pub fn from_env() -> fastgate_diag::Result<Self> {
        match std::env::var(GUARD_ENV) {
            Ok(value) => Self::parse(Some(&value)),
            Err(std::env::VarError::NotPresent) => Self::parse(None),
            Err(std::env::VarError::NotUnicode(_)) => Err(Diagnostic::error(
                &code::BAD_GUARD,
                format!("{GUARD_ENV} is not UTF-8; it takes `required` or `off`"),
            )
            .boxed()),
        }
    }

    /// The setting from the variable's value; unset or empty is `required`.
    pub fn parse(value: Option<&str>) -> fastgate_diag::Result<Self> {
        match value.map(str::trim) {
            None | Some("" | "required") => Ok(Self::Required),
            Some("off") => Ok(Self::Off),
            Some(other) => Err(Diagnostic::error(
                &code::BAD_GUARD,
                format!("{GUARD_ENV}={other:?}: it takes `required` or `off`"),
            )
            .boxed()),
        }
    }
}

/// The error of a required guard that cannot start, with what was checked.
pub fn unavailable(why: &str) -> Box<Diagnostic> {
    #[cfg(target_os = "linux")]
    let cause = format!(
        "the memory guard cannot start: {why}; no target ran. Set {GUARD_ENV}=off only on a machine with no user systemd, such as CI"
    );
    #[cfg(not(target_os = "linux"))]
    let cause =
        format!("the required runtime memory allocation could not start: {why}; no target ran");
    Diagnostic::error(&code::NO_GUARD, cause).boxed()
}

/// The warning a run with the guard off carries, naming how no swap was verified.
pub fn off_warning(verified: &str) -> Diagnostic {
    Diagnostic::warning(
        &code::NO_GUARD,
        format!(
            "{GUARD_ENV}=off: children run with no memory guard, and no peak memory is measured; no swap: {verified}"
        ),
    )
}

/// How this machine shows that nothing fastgate starts can swap, or the error of a run with the
/// guard off where that cannot be shown.
#[cfg(target_os = "linux")]
pub fn verify_no_swap() -> fastgate_diag::Result<String> {
    let read = |p: &Path| std::fs::read_to_string(p).ok();
    no_swap(
        read(Path::new("/proc/meminfo")).as_deref(),
        read(Path::new("/proc/self/cgroup")).as_deref(),
        &read,
    )
    .map_err(|found| {
        Box::new(
            Diagnostic::error(
                &code::NO_GUARD,
                format!(
                    "{GUARD_ENV}=off is refused: fastgate checks that the machine has no swap, or that `memory.swap.max` reads 0 for its own cgroup or one above it, and found {found}; no target ran"
                ),
            )
            .next(format!(
                "systemd-run --user --scope -p MemorySwapMax=0 -- env {GUARD_ENV}=off fastgate run"
            )),
        )
    })
}

/// The check behind [`verify_no_swap`], on the text of `/proc/meminfo` and `/proc/self/cgroup`,
/// with `read` for the cgroup files: how no swap was shown, or what was found instead.
#[cfg(any(target_os = "linux", test))]
fn no_swap(
    meminfo: Option<&str>,
    own: Option<&str>,
    read: &dyn Fn(&Path) -> Option<String>,
) -> Result<String, String> {
    use fastgate_base::kernel_files;
    let total = meminfo
        .and_then(|text| kernel_files::meminfo(text, "SwapTotal"))
        .map(|bytes| bytes / 1024);
    if total == Some(0) {
        return Ok("the machine has no swap (SwapTotal 0 kB)".into());
    }
    let path = own.and_then(kernel_files::cgroup_path).ok_or_else(|| {
        "no cgroup v2 path in /proc/self/cgroup, and the machine's swap is not 0".to_owned()
    })?;
    let mut dir = PathBuf::from("/sys/fs/cgroup");
    let mut dirs = vec![dir.clone()];
    for part in path.split('/').filter(|p| !p.is_empty()) {
        dir.push(part);
        dirs.push(dir.clone());
    }
    for d in dirs.iter().rev() {
        let file = d.join("memory.swap.max");
        if read(&file).is_some_and(|v| v.trim() == "0") {
            return Ok(format!("{} reads 0", file.display()));
        }
    }
    Err(match total {
        Some(kb) => format!(
            "{kb} kB of swap, and no `memory.swap.max` from {} up reads 0",
            dir.display()
        ),
        None => format!(
            "no readable SwapTotal, and no `memory.swap.max` from {} up reads 0",
            dir.display()
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guard_title_also_fits_a_deliberate_opt_out() {
        let off = off_warning("no swap");
        let missing = unavailable("no user systemd");
        assert_eq!(off.severity, fastgate_diag::Severity::Warning);
        assert_eq!(missing.severity, fastgate_diag::Severity::Error);
        assert_eq!(off.code.id, "FG6031");
        assert_eq!(off.code, missing.code);
        assert_eq!(off.code.title, "the memory guard does not run here");
    }

    #[test]
    fn the_guard_is_required_unless_turned_off_by_name() {
        assert_eq!(Guard::parse(None).ok(), Some(Guard::Required));
        assert_eq!(Guard::parse(Some("")).ok(), Some(Guard::Required));
        assert_eq!(Guard::parse(Some("off")).ok(), Some(Guard::Off));
        let bad = Guard::parse(Some("no")).expect_err("an error");
        assert_eq!(bad.code.id, "FG6032");
    }

    fn files(set: &[(&str, &str)]) -> impl Fn(&Path) -> Option<String> {
        let set: Vec<(PathBuf, String)> = set
            .iter()
            .map(|(p, v)| (PathBuf::from(p), (*v).to_owned()))
            .collect();
        move |p: &Path| set.iter().find(|(q, _)| q == p).map(|(_, v)| v.clone())
    }

    const OWN: &str = "0::/user.slice/u.service\n";

    #[test]
    fn a_swap_total_without_its_unit_proves_nothing() {
        for text in ["SwapTotal: 0\n", "SwapTotal: 0 MB\n"] {
            assert!(no_swap(Some(text), Some(OWN), &files(&[])).is_err());
        }
    }

    #[test]
    fn guard_off_is_accepted_with_no_swap_on_the_machine_or_above_fastgate() {
        let none = files(&[]);
        let shown = no_swap(Some("SwapTotal:       0 kB\n"), Some(OWN), &none);
        assert!(shown.expect("no swap").contains("SwapTotal 0"));
        let above = files(&[
            (
                "/sys/fs/cgroup/user.slice/u.service/memory.swap.max",
                "max\n",
            ),
            ("/sys/fs/cgroup/user.slice/memory.swap.max", "0\n"),
        ]);
        let shown = no_swap(Some("SwapTotal: 8 kB\n"), Some(OWN), &above);
        let above = std::path::Path::new("user.slice").join("memory.swap.max");
        assert!(
            shown
                .expect("a limit above")
                .contains(&above.display().to_string())
        );
    }

    #[test]
    fn guard_off_on_a_machine_that_can_swap_is_refused_naming_the_check() {
        let open = files(&[(
            "/sys/fs/cgroup/user.slice/u.service/memory.swap.max",
            "max\n",
        )]);
        let found = no_swap(Some("SwapTotal: 8 kB\n"), Some(OWN), &open).expect_err("refused");
        assert!(found.contains("8 kB of swap"), "{found}");
        assert!(
            no_swap(None, None, &open).is_err(),
            "nothing readable is never a pass"
        );
        assert!(no_swap(Some("SwapTotal: 8 kB\n"), Some("1:name=x:/\n"), &open).is_err());
    }

    /// The exact words of the guard's refusals, which other platforms must not change on Linux.
    #[test]
    fn the_guard_refusals_keep_their_pinned_words() {
        let bad = Guard::parse(Some("bogus")).expect_err("an unknown value");
        assert_eq!(bad.code.id, code::BAD_GUARD.id);
        assert_eq!(
            bad.cause,
            "FASTGATE_GUARD=\"bogus\": it takes `required` or `off`"
        );
        let missing = unavailable("no user manager");
        assert_eq!(missing.code.id, code::NO_GUARD.id);
        #[cfg(target_os = "linux")]
        assert_eq!(
            missing.cause,
            "the memory guard cannot start: no user manager; no target ran. Set FASTGATE_GUARD=off \
             only on a machine with no user systemd, such as CI"
        );
        assert_eq!(
            off_warning("the machine has no swap (SwapTotal 0 kB)").cause,
            "FASTGATE_GUARD=off: children run with no memory guard, and no peak memory is \
             measured; no swap: the machine has no swap (SwapTotal 0 kB)"
        );
    }
}
