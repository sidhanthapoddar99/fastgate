//! What a resource may ask for on macOS, where a run has no scope that a later run can find again.
use fastgate_diag::{Diagnostic, Result, codes::run::CANNOT_START};
use fastgate_workspace::config::{JobId, Loaded};

/// Refuses, before anything starts, a command that only Linux can finish for a killed run.
pub(super) fn check<'a>(loaded: &Loaded, jobs: impl Iterator<Item = &'a JobId>) -> Result<()> {
    if !fastgate_exec::isolation::host::COPIES_SHARE_GRANT {
        return Ok(());
    }
    external(loaded, jobs).map_or(Ok(()), |why| {
        Err(Diagnostic::error(&CANNOT_START, why).boxed())
    })
}

fn external<'a>(loaded: &Loaded, jobs: impl Iterator<Item = &'a JobId>) -> Option<String> {
    jobs.flat_map(|id| loaded.resource_closure(&loaded.config.runs[id.run_name()].resources))
        .find_map(|name| {
            let spec = &loaded.project.resource[&name].value;
            if spec.release.is_none() && spec.stop.is_empty() {
                return None;
            }
            Some(format!(
                "`{}` needs Linux with systemd, because it stays on after the run. Here, give \
                 the line of its `run` that starts it `background: true`, and take `refresh` \
                 out: then it ends with the run, and all its tests share it",
                spec.service.name
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::{Find, LoadOptions, load, test_project};

    /// Why macOS refuses a check with this service, if it does.
    fn refused(service: &str) -> Option<String> {
        let dir = tempfile::tempdir().unwrap();
        let services = format!("services:\n  server: {{ {service} }}\n");
        let boundary = "paths: ['**']\ncustom:\n  \
                        a: { type: test, run: ['true'], reads: [], resources: [web] }\n";
        test_project::write(
            dir.path(),
            &[
                ("resources/web.yaml", &services),
                ("boundaries/api.yaml", boundary),
            ],
        );
        let find = Find::Upward(dir.path().to_owned());
        let loaded = load(&LoadOptions::files_only(find)).unwrap();
        let jobs = loaded.config.graph.leaves("api.a").unwrap();
        external(&loaded, jobs.iter().map(|leaf| &leaf.id))
    }

    #[test]
    fn only_a_service_that_ends_with_the_run_is_taken() {
        let watched = "run: [{ run: ['true'], background: true }], ready: ['true']";
        assert_eq!(refused(watched), None);
        for service in [
            "run: ['true'], cleanup: ['true']",
            "run: ['true']",
            &format!("{watched}, refresh: {{ run: ['true'], cleanup: ['true'] }}"),
        ] {
            let why = refused(service).unwrap_or_else(|| panic!("{service} stays on"));
            assert!(why.contains("`web.server` needs Linux"), "{why}");
        }
    }
}
