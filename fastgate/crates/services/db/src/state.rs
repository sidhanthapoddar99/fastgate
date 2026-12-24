//! What a database gives a case, as one digest that can be told without a server.

use crate::spec::{Database, Expansion, Hook};
use crate::{docker, inputs, server, template};
use sha2::{Digest, Sha256};

/// The digest of the template's own key, which holds the server, its image by content and the files
/// that build the template, and of what each copy gets beside it: the variables, and the hooks with
/// the files that their words name. It starts nothing and pulls no image, so an image that Docker
/// does not hold is an error.
pub fn state(db: &Database) -> fastgate_diag::Result<String> {
    digest(db, &docker::local_image_id(&db.server.image)?)
}

fn digest(db: &Database, image: &str) -> fastgate_diag::Result<String> {
    let hook = |hook: &Hook| {
        let files = inputs::hash_named_files(&db.project_root, &hook.command)?;
        // A hook may now depend on the owner's start ticks. Invalidate earlier hooked
        // passes once, keeping the per-copy PID and start time out of the stable key.
        Ok((
            fastgate_base::env::DB_WRAPPER_BIRTH_ENV,
            // The second argument grammar also unescapes closing braces.
            match hook.expand {
                Expansion::Literal => "Literal",
                Expansion::Copy => "Copy-v2",
                Expansion::Schema => "Schema-v2",
            },
            hook.command.clone(),
            hook.cases.clone(),
            files,
        ))
    };
    let hooks = [&db.after_copy, &db.before_drop]
        .into_iter()
        .chain(db.before_rename.is_some().then_some(&db.before_rename))
        .map(|one| one.as_ref().map(hook).transpose())
        .collect::<fastgate_diag::Result<Vec<_>>>()?;
    let key = template::key(db, &server::identity(&db.server, image, 0))?;
    // A case's connection limit decides whether it can pass, so a pass is kept under its own.
    let all = (
        key,
        &db.env,
        hooks,
        ("connections-per-case", db.connections_per_case),
    );
    let bytes = serde_json::to_vec(&all).expect("a database's state serializes");
    Ok(fastgate_base::hex::encode(Sha256::digest(bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::Spec;

    /// A database built from `db/*.sql` by `build.sh`, with `hook.sh` after each copy.
    fn migrated(root: &std::path::Path) -> Database {
        let words = |file: &str| vec!["sh".to_owned(), file.to_owned()];
        Database {
            project_id: "p".into(),
            name: "d".into(),
            project_root: root.into(),
            server: Spec {
                image: "postgres:18".into(),
                initdb_args: Vec::new(),
                settings: Vec::new(),
                container_named: false,
                shards: 1,
                max_connections: 100,
                memory: "1g".into(),
                tmpfs: "1g".into(),
            },
            schemas: vec!["s".into()],
            inputs: vec!["db/*.sql".into()],
            build: words("build.sh"),
            build_env: Default::default(),
            build_program: None,
            env: Default::default(),
            before_rename: None,
            after_copy: Some(Hook {
                expand: Default::default(),
                command: words("hook.sh"),
                cases: Vec::new(),
            }),
            before_drop: None,
            connections_per_case: 16,
            idle_stop: std::time::Duration::ZERO,
        }
    }

    #[test]
    fn an_added_or_deleted_migration_a_seed_and_a_removed_script_change_the_state() {
        let root = tempfile::tempdir().expect("a project");
        let path = |name: &str| root.path().join(name);
        std::fs::create_dir(path("db")).expect("a folder");
        for name in ["db/1.sql", "db/seed.sql", "build.sh", "hook.sh"] {
            std::fs::write(path(name), "one").expect("a file");
        }
        let db = migrated(root.path());
        let state = || digest(&db, "sha256:1").expect("a state");
        let template = || {
            let identity = server::identity(&db.server, "sha256:1", 0);
            template::key(&db, &identity).expect("a template key")
        };
        let mut seen = vec![state()];
        let mut built = template();
        let mut changed = |what: &str, rebuilds: bool| {
            let now = state();
            assert!(!seen.contains(&now), "{what}");
            seen.push(now);
            let before = std::mem::replace(&mut built, template());
            assert_eq!(built != before, rebuilds, "{what}");
        };
        std::fs::write(path("db/2.sql"), "two").expect("an added migration");
        changed("an added migration", true);
        std::fs::remove_file(path("db/1.sql")).expect("a deleted migration");
        changed("a deleted migration", true);
        std::fs::write(path("db/seed.sql"), "two").expect("a seed");
        changed("the seed", true);
        std::fs::write(path("hook.sh"), "two").expect("a hook");
        changed("the hook's script, which builds no template", false);
        std::fs::remove_file(path("hook.sh")).expect("a removed hook script");
        changed("a removed hook script", false);
        std::fs::remove_file(path("build.sh")).expect("a removed build script");
        changed("a removed build script", true);
    }

    /// A migration tool found on the search path, upgraded in place with every word and input the
    /// same, builds a new template, so no case gets one the old tool built.
    #[test]
    fn a_build_tool_changed_in_place_changes_the_template() {
        let root = tempfile::tempdir().expect("a project");
        let tools = tempfile::tempdir().expect("a tool folder");
        std::fs::create_dir(root.path().join("db")).expect("a folder");
        for name in ["db/1.sql", "build.sh", "hook.sh"] {
            std::fs::write(root.path().join(name), "one").expect("a file");
        }
        let tool = tools.path().join("migrate");
        std::fs::write(&tool, "version one").expect("a tool");
        let mut db = migrated(root.path());
        db.build = vec!["migrate".into(), "up".into()];
        db.build_program = Some(tool.clone());
        let identity = server::identity(&db.server, "sha256:1", 0);
        let template = || template::key(&db, &identity).expect("a template key");
        let state = || digest(&db, "sha256:1").expect("a state");
        let (built, before) = (template(), state());
        std::fs::write(&tool, "version two, upgraded").expect("an upgraded tool");
        assert_ne!(template(), built, "the template");
        assert_ne!(state(), before, "the state a pass is keyed by");
    }

    /// What a lookup knows of the build's variables: a placeholder of the checkout is expanded as
    /// the build expands it, and one of the build's own server is unknown.
    #[test]
    fn a_lookup_knows_the_build_variables_that_need_no_server() {
        let root = tempfile::tempdir().expect("a project");
        let mut db = migrated(root.path());
        db.build_env = [
            ("PATH", "{root}/bin"),
            ("TARGET", "{url}"),
            ("MODE", "plain"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .into();
        let known = template::known_build_env(&db);
        let bin = format!("{}/bin", root.path().display());
        assert_eq!(known["PATH"], Some(bin));
        assert_eq!(known["TARGET"], None);
        assert_eq!(known["MODE"].as_deref(), Some("plain"));
    }

    #[test]
    fn each_thing_that_a_case_gets_is_in_the_state() {
        let root = tempfile::tempdir().expect("a project");
        let write = |name: &str, text: &str| {
            std::fs::write(root.path().join(name), text).expect("a file");
        };
        write("m.sql", "one");
        write("build.sh", "one");
        write("hook.sh", "one");
        let words = |file: &str| vec!["sh".to_owned(), file.to_owned()];
        let db = Database {
            project_id: "p".into(),
            name: "d".into(),
            project_root: root.path().into(),
            server: Spec {
                image: "postgres:18".into(),
                initdb_args: Vec::new(),
                settings: Vec::new(),
                container_named: false,
                shards: 1,
                max_connections: 100,
                memory: "1g".into(),
                tmpfs: "1g".into(),
            },
            schemas: vec!["s".into()],
            inputs: vec!["m.sql".into()],
            build: words("build.sh"),
            build_env: [("URL".to_owned(), "{url}".to_owned())].into(),
            build_program: None,
            env: [("APP_URL".to_owned(), "{url}".to_owned())].into(),
            before_rename: None,
            after_copy: Some(Hook {
                expand: Default::default(),
                command: words("hook.sh"),
                cases: Vec::new(),
            }),
            before_drop: None,
            connections_per_case: 16,
            idle_stop: std::time::Duration::ZERO,
        };
        let of = |db: &Database, image: &str| digest(db, image).expect("a state");
        let first = of(&db, "sha256:1");
        assert_eq!(of(&db, "sha256:1"), first, "nothing changed");
        assert_ne!(of(&db, "sha256:2"), first, "another image");
        type Change = fn(&mut Database);
        let changes: [(&str, Change); 11] = [
            ("a setting", |db| db.server.settings.push("fsync=on".into())),
            ("the schemas", |db| db.schemas.push("t".into())),
            ("the build", |db| db.build.push("more".into())),
            ("a build variable", |db| {
                db.build_env.insert("URL".into(), "{base}".into());
            }),
            ("a variable", |db| {
                db.env.insert("APP_URL".into(), "{base}".into());
            }),
            ("a hook's words", |db| {
                db.after_copy.as_mut().unwrap().command.push("more".into());
            }),
            ("a hook's cases", |db| {
                db.after_copy.as_mut().unwrap().cases.push("a".into());
            }),
            ("expansion", |db| {
                db.after_copy.as_mut().unwrap().expand = crate::spec::Expansion::Schema
            }),
            ("schema setup", |db| db.before_rename = db.after_copy.take()),
            ("which hook", |db| db.before_drop = db.after_copy.take()),
            ("connections per case", |db| db.connections_per_case += 1),
        ];
        for (what, change) in changes {
            let mut other = db.clone();
            change(&mut other);
            assert_ne!(of(&other, "sha256:1"), first, "{what}");
        }
        let mut setup = db.clone();
        setup.before_rename = setup.after_copy.take();
        let before = of(&setup, "sha256:1");
        write("hook.sh", "two");
        assert_ne!(of(&setup, "sha256:1"), before);
        write("hook.sh", "one");
        for name in ["m.sql", "build.sh", "hook.sh"] {
            write(name, "two");
            assert_ne!(of(&db, "sha256:1"), first, "{name}");
            write(name, "one");
            assert_eq!(of(&db, "sha256:1"), first, "{name}");
        }
    }
}
