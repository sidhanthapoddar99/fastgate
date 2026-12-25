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
            let key = if spec.release.is_some() {
                "release"
            } else if !spec.stop.is_empty() {
                "stop"
            } else {
                return None;
            };
            if let Some(service) = &spec.service {
                return Some(format!(
                    "`{}` needs Linux with systemd, because it stays on after the run. Here, give \
                     the line of its `run` that starts it `background: true`, and no `cleanup` \
                     under `refresh`: then it ends with the run",
                    service.name
                ));
            }
            Some(format!(
                "resource `{name}` has `{key}` commands, which need Linux with systemd. Here, use \
                 files or a `background` server with `stop: []`"
            ))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::{Find, LoadOptions, load};

    const START: &str = "inputs: []\nstart: [{run: ['true']}]\n";

    fn refusal(resource: &str) -> Option<String> {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in [
            ("fastgate.toml", ""),
            (".fastgate/resources/web.yaml", resource),
            (
                ".fastgate/boundaries/api.toml",
                "paths=['**']\n[target.a]\nrunner='command'\ncommand=['true']\nresources=['web']\n",
            ),
        ] {
            let path = dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let find = Find::File(dir.path().join("fastgate.toml"));
        let loaded = load(&LoadOptions::files_only(find)).unwrap();
        let jobs = loaded.config.graph.leaves("a").unwrap();
        external(&loaded, jobs.iter().map(|leaf| &leaf.id))
    }

    #[test]
    fn only_commands_that_outlive_the_run_are_refused() {
        assert_eq!(refusal(&format!("{START}stop: []\n")), None);
        let stop = refusal(&format!("{START}stop: [{{run: ['true']}}]\n"));
        assert!(stop.unwrap().contains("`web` has `stop` commands"));
        let kept = format!(
            "{START}prepare: [{{run: ['true']}}]\nready: [{{run: ['true']}}]\nrelease: [{{run: ['true']}}]\nstop: []\n"
        );
        assert!(
            refusal(&kept)
                .unwrap()
                .contains("`web` has `release` commands")
        );
    }
}
