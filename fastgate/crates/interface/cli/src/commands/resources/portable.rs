//! What a resource may ask for on macOS, where a program in the background is part of its run.
use fastgate_diag::{Diagnostic, Result, codes::run::CANNOT_START};
use fastgate_workspace::config::{JobId, Loaded};

/// Refuses, before anything starts, a copy of a program that ends with a killed run. The copy's own
/// `cleanup` would find nothing to ask, so its receipt could never be given back.
pub(super) fn check<'a>(loaded: &Loaded, jobs: impl Iterator<Item = &'a JobId>) -> Result<()> {
    if !fastgate_exec::isolation::host::COPIES_SHARE_GRANT {
        return Ok(());
    }
    copies(loaded, jobs).map_or(Ok(()), |why| {
        Err(Diagnostic::error(&CANNOT_START, why).boxed())
    })
}

fn copies<'a>(loaded: &Loaded, jobs: impl Iterator<Item = &'a JobId>) -> Option<String> {
    jobs.flat_map(|id| loaded.resource_closure(&loaded.config.runs[id.run_name()].resources))
        .find_map(|name| {
            let spec = &loaded.project.resource[&name].value;
            if spec.release.is_some() || spec.stop.is_empty() {
                return None;
            }
            Some(format!(
                "`{}` has `background: true` and a `refresh` with its own `cleanup`, which needs \
                 Linux with systemd. On macOS, start it with `run` and `cleanup` instead of \
                 `background: true`, such as in a container, or take its `refresh` out",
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
        copies(&loaded, jobs.iter().map(|leaf| &leaf.id))
    }

    #[test]
    fn only_copies_of_a_program_that_ends_with_the_run_are_refused() {
        let watched = "run: [{ run: ['true'], background: true }], ready: ['true']";
        let refresh = "refresh: { run: ['true'], cleanup: ['true'] }";
        for service in [
            watched,
            "run: ['true'], cleanup: ['true']",
            "run: ['true']",
            &format!("run: ['true'], cleanup: ['true'], {refresh}"),
        ] {
            assert_eq!(refused(service), None, "{service}");
        }
        let why = refused(&format!("{watched}, {refresh}")).expect("its copies cannot be ended");
        assert!(why.contains("`web.server` has `background: true`"), "{why}");
    }
}
