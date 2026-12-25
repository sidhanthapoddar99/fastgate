//! `fastgate resources gc` is always a way out: no change around a kept service leaves its memory
//! charged for good.
use super::super::warm::{GC, queue};
use super::place::{PLACES, kept, log, places};
use super::*;
use std::os::unix::fs::PermissionsExt;

/// A package update writes a new file, and a profiler or a backup gives the old one a second link.
#[test]
fn a_service_ends_after_an_update_of_the_installed_tool_that_ends_it() {
    places(|p, state, env| {
        let tools = state.join("tools");
        fs::create_dir(&tools).unwrap();
        let install = |text: &str| {
            let new = tools.join("new");
            fs::write(&new, text).unwrap();
            fs::set_permissions(&new, fs::Permissions::from_mode(0o755)).unwrap();
            fs::rename(new, tools.join("ender")).unwrap();
        };
        install("#!/bin/sh\nexec sh place.sh end\n");
        let services = PLACES.replace("ROOT", state.to_str().unwrap());
        let services = services.replacen("[sh, place.sh, end]", "[ender]", 1);
        common::write(p.dir.path(), ".fastgate/resources/places.yaml", &services);
        let path = format!("{}:{}", tools.display(), std::env::var("PATH").unwrap());
        let env = &[env, &[("PATH", path.as_str())]].concat();
        for change in ["a link", "an update"] {
            fs::remove_file(state.join("log")).unwrap_or_default();
            let (doc, out) = p.json(&["run", "api.fixed", "--no-cache", "--json"], env);
            assert!(out.status.success(), "{doc:#} {}", stderr(&out));
            match change {
                "a link" => fs::hard_link(tools.join("ender"), tools.join("again")).unwrap(),
                _ => install("#!/bin/sh\n# a newer version\nexec sh place.sh end\n"),
            }
            let (doc, out) = p.json(GC, env);
            assert!(out.status.success(), "{change}: {doc:#}");
            assert_eq!(log(state), "start one, end one", "{change}");
            assert_eq!(kept(p, env), 0, "{change}");
        }
    });
}

/// The next run or `gc` gives it back and says so once. Another home gives nothing back, because the
/// first one can be away for a while, such as on another disk. It names the way.
#[test]
fn a_service_whose_home_was_deleted_gives_its_memory_back() {
    places(|p, state, env| {
        let run = &["run", "api.own", "--no-cache", "--json"][..];
        let other = tempfile::tempdir().unwrap();
        let away = ("FASTGATE_HOME", other.path().to_str().unwrap());
        let charged = || queue(env).registered_services().unwrap().len();
        for (args, left) in [(run, 1), (GC, 0)] {
            fs::remove_file(state.join("log")).unwrap_or_default();
            let (doc, out) = p.json(run, env);
            assert!(out.status.success(), "{doc:#} {}", stderr(&out));
            assert_eq!((charged(), log(state).as_str()), (1, "start one"));
            fs::remove_dir_all(p.home.path().join(".fastgate")).unwrap();
            let from_other = [env, &[away]].concat();
            let text = p.run(&["resources", "gc"], &from_other).stdout;
            let text = String::from_utf8(text).unwrap();
            assert!(text.contains(" fastgate resources gc` gives its"), "{text}");
            assert_eq!(charged(), 1, "{text}");
            let (doc, out) = p.json(args, env);
            assert!(out.status.success(), "{args:?}: {doc:#}");
            let told = doc.to_string().matches("It may still run").count();
            assert!(told > 0, "{args:?}: {doc:#}");
            assert_eq!(charged(), left, "{args:?}: {doc:#}");
            let (doc, out) = p.json(GC, env);
            assert!(out.status.success(), "{doc:#}");
            assert!(!doc.to_string().contains("It may still run"), "{doc:#}");
            assert_eq!(charged(), 0);
        }
    });
}
