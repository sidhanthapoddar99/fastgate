//! An unchanged block rests on the short record of its last look, and nothing that counts slips
//! past that one.

use super::super::record::Record;
use super::{Moment, NONE, Project, copies, git, target};
use fastgate_base::fs::file::QUIET;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::Duration;

/// Two blocks, one behind the other, and one that starts a program. Their full records say nothing
/// any more.
fn rested() -> Project {
    let recipes = "[recipe.gen]\nrun = [['sh', 's/gen.sh', 'RAN']]\n\
                   reads = ['in', 'run.log', 'cache']\nwrites = ['out']\n\
                   [recipe.tool]\nrun = [['RAN.tool'], ['touch', 'tool.out']]\n\
                   reads = ['in2']\nwrites = ['tool.out']\n"
        .to_owned()
        + &copies(
            "behind",
            "in2",
            "behind.out",
            "depends-on = ['gen']\nreads = ['in2']",
        );
    let boundary = format!("paths = ['**']\n{}", target("['behind', 'tool']"));
    let script = "echo gen >> $1\ngit describe --tags --always\nmkdir -p out\necho one > out/gen\n";
    let files = [
        (".gitignore", "/out/\n*.out\n*.log\ncache/\n"),
        (".fastgate/boundaries/all.toml", &boundary),
        ("s/gen.sh", script),
        ("in", "one\n"),
        ("in2", "one\n"),
        ("run.log", "one\n"),
        ("cache/one", "one\n"),
    ];
    let project = Project::new(&recipes, &files);
    let tool = tool(&project);
    std::fs::write(&tool, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&tool, PermissionsExt::from_mode(0o755)).unwrap();
    git(&project.loaded.root, &["add", "--all"]);
    git(&project.loaded.root, &["commit", "--quiet", "-m", "one"]);
    assert_eq!(project.make(), ["behind", "gen"]);
    // From then on the times of the files vouch for them.
    std::thread::sleep(QUIET + Duration::from_millis(100));
    assert_eq!(project.make(), NONE);
    project.with(None, |blocks| {
        for name in ["gen", "behind", "tool"] {
            let _ = blocks.keep(name, Record::default(), &Moment::default());
        }
    });
    project
}

fn tool(project: &Project) -> PathBuf {
    project.dir.path().join("ran.tool")
}

fn due(project: &Project) -> Vec<String> {
    project.due().into_iter().map(|(name, _)| name).collect()
}

/// Any file that Git lists sends each block to its full record, and here that has it run.
#[test]
fn a_block_rests_on_its_short_record_until_anything_that_it_depends_on_moves() {
    if crate::test_process::reran() {
        return;
    }
    let project = rested();
    let root = &project.loaded.root;
    assert_eq!(due(&project), NONE, "no full record was needed");
    for name in ["in", "s/gen.sh", "run.log", "cache/one"] {
        let text = std::fs::read_to_string(project.path(name)).unwrap();
        project.write(name, &format!("{text}# more\n"));
        assert!(due(&project).contains(&"gen".into()), "{name}");
        project.write(name, &text);
        assert_eq!(due(&project), NONE, "{name} is back");
    }
    for new in ["new", "cache/two", "out/more"] {
        project.write(new, "");
        assert!(due(&project).contains(&"gen".into()), "{new}");
        std::fs::remove_file(project.path(new)).unwrap();
        assert_eq!(due(&project), NONE, "{new} is gone");
    }
    git(root, &["tag", "v1"]);
    assert_eq!(due(&project), ["behind", "gen"], "a script asks Git");
    git(root, &["tag", "--delete", "v1"]);
    assert_eq!(due(&project), NONE);
    let text = std::fs::read(tool(&project)).unwrap();
    std::fs::write(tool(&project), text).unwrap();
    assert_eq!(due(&project), ["tool"], "another build of a program");
    // The same length, so only its times tell.
    project.write("out/gen", "two\n");
    assert_eq!(due(&project), ["behind", "gen", "tool"], "a made file");
}

#[test]
fn a_run_that_began_leaves_no_short_record_behind() {
    if crate::test_process::reran() {
        return;
    }
    let project = rested();
    project.with(None, |blocks| {
        blocks.begin("gen", project.dir.path(), &Moment::default());
    });
    assert_eq!(due(&project), ["behind", "gen"]);
}
