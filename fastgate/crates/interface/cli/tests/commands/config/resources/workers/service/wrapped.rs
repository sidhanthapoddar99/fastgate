//! A command of a service is a plain line: the one that ends it runs as it is written, as `run` does.
use super::super::warm::GC;
use super::place::{PLACES, kept, log, places};
use super::*;

/// Programs that start another one and need the files of the project, as the real ones do.
const STARTERS: [(&str, &str); 3] = [
    ("uv", "test -f pyproject.toml && shift && exec \"$@\""),
    ("poetry", "test -f pyproject.toml && shift && exec \"$@\""),
    ("npx", "test -f package.json && exec sh \"$@\""),
];

/// Two services at a place, with the starters on `PATH`. The command that ends one says in which
/// `A` it ran.
fn starters(check: impl FnOnce(&Project, &Path, &[(&str, &str)])) {
    places(|p, state, env| {
        let tools = state.join("tools");
        for (name, body) in STARTERS {
            fs::create_dir_all(&tools).unwrap();
            common::write_script(&tools.join(name), &format!("#!/bin/sh\n{body}\n"));
        }
        let root = p.dir.path();
        common::write_script(
            &root.join("wrap.sh"),
            "#!/bin/sh\nexport A=script\nexec \"$@\"\n",
        );
        for file in ["pyproject.toml", "package.json", "api/file.txt"] {
            common::write(root, file, "");
        }
        let script = fs::read_to_string(root.join("place.sh")).unwrap();
        let script = script.replace("/word\")\" >>", "/word\")${A:+ in $A}\" >>");
        assert!(script.contains("in $A"), "{script}");
        common::write(root, "place.sh", &script);
        common::commit(root, "programs that start others");
        let path = format!("{}:{}", tools.display(), std::env::var("PATH").unwrap());
        check(p, state, &[env, &[("PATH", path.as_str())]].concat());
    });
}

/// Runs the group of the service `fixed`, and gives what the service then said.
fn run(p: &Project, state: &Path, env: &[(&str, &str)]) -> Result<String, String> {
    fs::remove_file(state.join("log")).unwrap_or_default();
    let (doc, out) = p.json(&["run", "api.fixed", "--no-cache", "--json"], env);
    match out.status.success() {
        true => Ok(log(state)),
        false => Err(doc["diagnostics"].to_string()),
    }
}

/// `text` is the `cleanup` of the service `fixed` from now on.
fn end_with(p: &Project, state: &Path, text: &str) {
    let services = PLACES.replace("ROOT", state.to_str().unwrap());
    let services = services.replacen("[sh, place.sh, end]", text, 1);
    common::write(p.dir.path(), ".fastgate/resources/places.yaml", &services);
}

#[test]
fn a_service_starts_and_ends_with_any_line_that_a_shell_could_run() {
    starters(|p, state, env| {
        let plain = "[sh, place.sh, end]";
        let mut wrong = Vec::new();
        for (wrap, cleanup, end) in [
            ("[uv, run]", plain, "end one"),
            ("[poetry, run]", plain, "end one"),
            ("[nice, -n, '5']", plain, "end one"),
            ("[env, A=b]", plain, "end one in b"),
            ("[./wrap.sh]", plain, "end one in script"),
            ("", "[uv, run, sh, place.sh, end]", "end one"),
            ("", "[npx, place.sh, end]", "end one"),
            ("", "[env, A=b, sh, place.sh, end]", "end one in b"),
            ("", "[sh, -c, 'cd api && sh ../place.sh end']", "end one"),
        ] {
            let config = match wrap {
                "" => String::new(),
                wrap => format!("checks: {{ wrap: {wrap} }}\n"),
            };
            common::write(p.dir.path(), ".fastgate/fastgate.yaml", &config);
            end_with(p, state, cleanup);
            let ran = run(p, state, env);
            let (gc, _) = p.json(GC, env);
            let (said, left) = (log(state), kept(p, env));
            if ran.as_deref() != Ok("start one") || said != format!("start one, {end}") || left > 0
            {
                wrong.push(format!(
                    "{wrap} {cleanup}: {ran:?}, {said}, {left} left, {gc}"
                ));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    });
}

/// The script as it was fits what it started. When it needs more of the project than fastgate
/// kept, the line runs once more in the project as it is now.
#[test]
fn an_edit_of_the_script_that_ends_a_service_never_keeps_it_alive() {
    starters(|p, state, env| {
        let script = fs::read_to_string(p.dir.path().join("place.sh")).unwrap();
        for (cleanup, end) in [
            ("[sh, place.sh, end]", "end one"),
            ("[env, A=b, sh, place.sh, end]", "end one in b"),
            ("[uv, run, sh, place.sh, end]", "END one"),
        ] {
            common::write(p.dir.path(), "place.sh", &script);
            end_with(p, state, cleanup);
            assert_eq!(run(p, state, env).as_deref(), Ok("start one"), "{cleanup}");
            let edited = script.replace("echo \"end ", "echo \"END ");
            common::write(p.dir.path(), "place.sh", &edited);
            let (doc, out) = p.json(GC, env);
            assert!(out.status.success(), "{cleanup}: {doc:#}");
            assert_eq!(log(state), format!("start one, {end}"), "{cleanup}");
            assert_eq!(kept(p, env), 0, "{cleanup}");
        }
    });
}

/// Nothing could end such a service, so it never starts, and `check` says so before.
#[test]
fn a_program_that_is_not_there_is_named_by_check_with_its_line() {
    starters(|p, state, env| {
        end_with(p, state, "[no-such-program, end]");
        let why = run(p, state, env).unwrap_err();
        let place = "places.yaml:7";
        for told in ["`no-such-program` is not on `PATH`", place] {
            assert!(why.contains(told), "{told}: {why}");
        }
        assert_eq!(log(state), "");
        let (doc, out) = p.json(&["check", "--json"], env);
        assert!(out.status.success(), "{doc:#}");
        let told = doc["diagnostics"].as_array().unwrap().iter();
        let told: Vec<_> = told.filter(|d| d["code"] == "FG6024").collect();
        assert_eq!(told.len(), 1, "{doc:#}");
        for part in [
            "places.fixed",
            "`no-such-program` is not on `PATH`",
            "places.yaml",
        ] {
            assert!(told[0].to_string().contains(part), "{part}: {doc:#}");
        }
        assert_eq!(told[0]["location"]["line"], 7, "{doc:#}");
        // A file that `run` builds can still be missing.
        end_with(p, state, "[bin/ender, end]");
        let (doc, _) = p.json(&["check", "--json"], env);
        assert!(!doc.to_string().contains("FG6024"), "{doc:#}");
    });
}

/// A service program named by path warns with FG6024 when neither an earlier `run` step nor a
/// recipe builds it, and stays quiet when a recipe writes that file.
#[test]
fn a_missing_path_program_of_a_service_warns_without_a_recipe() {
    starters(|p, state, env| {
        let root = p.dir.path();
        let services = PLACES
            .replace("ROOT", state.to_str().unwrap())
            .replacen("[sh, place.sh, start]", "[./bin/missing, start]", 1);
        common::write(root, ".fastgate/resources/places.yaml", &services);
        let (doc, out) = p.json(&["check", "--json"], env);
        assert!(out.status.success(), "{doc:#}");
        let told: Vec<_> = doc["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|d| d["code"] == "FG6024")
            .collect();
        assert_eq!(told.len(), 1, "{doc:#}");
        assert!(
            told[0].to_string().contains("./bin/missing"),
            "{doc:#}"
        );
        // When a recipe writes that path, `check` stays quiet.
        common::write(
            root,
            ".fastgate/recipes/build.yaml",
            "run: [sh, -c, 'true']\nreads: [place.sh]\nwrites: [bin/missing]\n",
        );
        let (doc, out) = p.json(&["check", "--json"], env);
        assert!(out.status.success(), "{doc:#}");
        assert!(!doc.to_string().contains("FG6024"), "{doc:#}");
    });
}

/// A worktree is removed when its work is merged, and its services stay on. A command that needs more
/// of the project than was kept can't end one any more, and the message names the way out.
#[test]
fn a_service_ends_after_its_project_was_deleted() {
    for (cleanup, end) in [
        ("[sh, place.sh, end]", "end one"),
        ("[env, A=b, sh, place.sh, end]", "end one in b"),
        ("[sh, -c, 'cd api && sh ../place.sh end']", "end one"),
        ("[uv, run, sh, place.sh, end]", ""),
    ] {
        starters(|p, state, env| {
            end_with(p, state, cleanup);
            assert_eq!(run(p, state, env).as_deref(), Ok("start one"), "{cleanup}");
            fs::remove_dir_all(p.dir.path()).unwrap();
            let other = Project::new(&[(".fastgate/fastgate.yaml", "")]);
            let home = p.home.path().join(".fastgate");
            let home = ("FASTGATE_HOME", home.to_str().unwrap());
            let env = &[env, &[home]].concat();
            let (doc, out) = other.json(GC, env);
            if !end.is_empty() {
                assert!(out.status.success(), "{cleanup}: {doc:#}");
                assert_eq!(log(state), format!("start one, {end}"), "{cleanup}");
                return;
            }
            let told = doc["diagnostics"][0]["cause"].as_str().unwrap();
            let (_, folder) = told.split_once("delete the folder ").unwrap();
            fs::remove_dir_all(folder.split_once(" and run").unwrap().0).unwrap();
            let (doc, out) = other.json(GC, env);
            assert!(out.status.success(), "{doc:#}");
            assert_eq!(kept(&other, env), 0, "{doc:#}");
        });
    }
}
