//! A step starts in the environment it inherits, not in its target's. When the target's own `env`
//! sets a variable that decides what the step finds, such as `PATH`, `NODE_PATH` or `HOME`, the
//! key must look where the step looks.

use super::whole::{COMMAND, Project, why};
use crate::common::document;
use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

const SYSTEM: &str = "/usr/bin:/bin";

/// `t` with its own `env` line `own`, needing the step `s` whose command is `step`.
fn stepped(own: &str, step: &str) -> String {
    format!("{COMMAND}env = {{ {own} }}\nneeds = ['s']\n[step.s]\ncommand = {step}\n")
}

/// A folder outside the checkout that everybody may search.
fn folder() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("a folder");
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).expect("searchable");
    dir
}

fn tool(dir: &Path, exit: u8) {
    crate::common::write_script(&dir.join("tool"), &format!("#!/bin/sh\nexit {exit}\n"));
}

/// Runs `t` with `env` around fastgate, and returns the report, its exit code and whether the
/// test started.
fn run(project: &Project, env: &[(&str, &str)]) -> (Value, i32, bool) {
    let before = project.ran();
    let (report, exit) = document(&output(project, env));
    (report, exit, project.ran() > before)
}

/// Runs `t` with `env` around fastgate.
fn output(project: &Project, env: &[(&str, &str)]) -> std::process::Output {
    let mut command = project.sample.kept_command();
    command
        .args(["run", "--json", "t"])
        .envs(env.iter().copied());
    command.output().expect("the binary runs")
}

/// The first run with `env` passes, and the same run again reuses its pass.
#[track_caller]
fn kept(project: &Project, env: &[(&str, &str)]) {
    let (report, exit, ran) = run(project, env);
    assert!(exit == 0 && ran, "{report}");
    let (report, exit, ran) = run(project, env);
    assert!(exit == 0 && !ran, "the same files reuse the pass: {report}");
}

#[test]
fn a_step_program_counts_where_the_steps_own_search_path_finds_it() {
    let (inherited, own) = (folder(), folder());
    for dir in [inherited.path(), own.path()] {
        tool(dir, 0);
    }
    let path = format!("{}:{SYSTEM}", inherited.path().display());
    let config = format!("PATH = '{}:{SYSTEM}'", own.path().display());
    let project = Project::command(&stepped(&config, "['tool']"));
    let env = [("PATH", path.as_str())];
    let (report, exit, ran) = run(&project, &env);
    assert!(exit == 0 && ran, "{report}");
    let (report, exit, ran) = run(&project, &env);
    assert!(exit == 0 && !ran, "the same files reuse the pass: {report}");
    // Only the program the step finds changes; neither search path does.
    tool(inherited.path(), 1);
    let report = crate::common::assert_step_blocked(&output(&project, &env), "s", "t");
    crate::common::assert_moved(&report, "t", "tools");
}

#[test]
fn a_step_program_only_on_the_steps_own_search_path_keeps_its_pass() {
    let (inherited, own) = (folder(), folder());
    tool(inherited.path(), 0);
    let path = format!("{}:{SYSTEM}", inherited.path().display());
    let config = format!("PATH = '{}:{SYSTEM}'", own.path().display());
    let project = Project::command(&stepped(&config, "['tool']"));
    let env = [("PATH", path.as_str())];
    let (report, exit, ran) = run(&project, &env);
    assert!(exit == 0 && ran, "{report}");
    let (report, exit, ran) = run(&project, &env);
    assert!(
        exit == 0 && !ran,
        "the step finds its program, so the pass holds: {report}"
    );
}

#[test]
fn a_module_folder_outside_the_checkout_that_only_the_step_inherits_runs_fresh() {
    let beside = folder();
    let beside = beside.path().to_str().expect("a plain path");
    for name in ["PYTHONPATH", "NODE_PATH"] {
        let project = Project::command(&stepped(&format!("{name} = 'data'"), "['true']"));
        for _ in 0..2 {
            let (report, exit, ran) = run(&project, &[(name, beside)]);
            assert!(exit == 0 && ran, "{name}: {report}");
            assert!(why(&report).contains(name), "{name}: {report}");
        }
    }
}

#[test]
fn the_settings_a_step_reads_in_the_home_it_inherits_count() {
    let own = folder();
    let config = format!("HOME = '{}'", own.path().display());
    let project = Project::command(&stepped(&config, "['git', '--version']"));
    let home = project.sample.home.path().join("fastgate");
    project.fresh_once("the first run");
    let settings = home.join(".gitconfig");
    fs::write(&settings, "").expect("written");
    project.fresh_once("the step's git has settings now");
    fs::write(&settings, "# more\n").expect("written");
    project.fresh_once("the settings the step's git reads changed");
}

/// A target that runs in `app`, with the step `s` whose command is `step`.
fn in_app(step: &str) -> Project {
    let config = COMMAND.replace("'sh', 'note'", "'sh', '../note'");
    let project = Project::command(&format!(
        "{config}cwd = 'app'\nneeds = ['s']\n[step.s]\ncommand = {step}\n"
    ));
    project.write("app/.keep", "");
    crate::common::commit(project.root(), "the folder the target runs in");
    project
}

/// Two steps run one script, each in its own environment: the script is read once in each, in
/// either order, so what it reaches in either counts.
#[test]
fn one_script_that_two_steps_run_in_two_environments_is_read_in_each() {
    for needs in ["['a', 'b']", "['b', 'a']"] {
        let project = Project::command(&format!(
            "{COMMAND}env = {{ TOOL = 'git' }}\nneeds = {needs}\n\
             [step.a]\ncommand = ['sh', 'run.sh']\n\
             [step.b]\ncommand = ['sh', 'run.sh']\nenv = {{ TOOL = 'true' }}\n"
        ));
        project.write("run.sh", "\"$TOOL\" config --global --get review.ok\n");
        crate::common::commit(project.root(), "the script both steps run");
        let env = [("TOOL", "git")];
        // The first run sets the fixture's home up; its step finds no setting yet.
        output(&project, &env);
        let settings = project.sample.home.path().join("fastgate/.gitconfig");
        fs::write(&settings, "[review]\n\tok = true\n").expect("written");
        kept(&project, &env);
        fs::write(&settings, "").expect("written");
        crate::common::assert_step_blocked(&output(&project, &env), "a", "t");
    }
}

/// A version manager can choose by folder. The step starts at the project root, so its program is
/// the one the manager chooses there, even when the target runs in another folder with the same
/// environment.
#[test]
fn a_step_program_counts_as_its_manager_chooses_it_at_the_project_root() {
    let (root_tool, app_tool, shims, manager) = (folder(), folder(), folder(), folder());
    for dir in [root_tool.path(), app_tool.path()] {
        crate::common::write_script(&dir.join("foo"), "#!/bin/sh\nexit 0\n");
    }
    let mise = manager.path().join("mise");
    crate::common::write_script(
        &mise,
        &format!(
            "#!/bin/sh\nchoose() {{ case \"$PWD\" in */app) echo {}/foo;; *) echo {}/foo;; esac; }}\n\
             if [ \"$(basename \"$0\")\" = mise ]; then\n\
             [ \"$1\" = which ] && choose; [ \"$1\" = config ] && echo '[]'; exit 0; fi\n\
             exec \"$(choose)\" \"$@\"\n",
            app_tool.path().display(),
            root_tool.path().display()
        ),
    );
    std::os::unix::fs::symlink(&mise, shims.path().join("foo")).expect("a stand-in");
    let project = in_app("['foo']");
    let path = format!("{}:{SYSTEM}", shims.path().display());
    let env = [("PATH", path.as_str())];
    kept(&project, &env);
    crate::common::write_script(&root_tool.path().join("foo"), "#!/bin/sh\nexit 1\n");
    crate::common::assert_step_blocked(&output(&project, &env), "s", "t");
}

/// A relative module folder means another folder for a step at the project root than for a
/// target in `app`.
#[test]
fn a_relative_module_folder_counts_from_the_folder_the_step_starts_in() {
    let project = in_app("['true']");
    let beside = tempfile::tempdir_in(project.root().parent().expect("a parent")).expect("beside");
    let name = beside
        .path()
        .file_name()
        .expect("a name")
        .to_str()
        .expect("text");
    let relative = format!("../{name}");
    for _ in 0..2 {
        let (report, exit, ran) = run(&project, &[("PYTHONPATH", &relative)]);
        assert!(exit == 0 && ran, "{report}");
        assert!(why(&report).contains("PYTHONPATH"), "{report}");
    }
}

/// Stand-ins for `docker`, `podman` and `nerdctl` in `bin`. Each answers `image inspect` with the ID in
/// `<images>/<engine>-<DOCKER_HOST or none>`, and runs a container only when that ID is `good`.
fn engines(bin: &Path, images: &Path) {
    for engine in ["docker", "podman", "nerdctl"] {
        let script = format!(
            "#!/bin/sh\nid=$(cat '{}'/{engine}-\"${{DOCKER_HOST:-none}}\")\n\
             if [ \"$1 $2\" = 'image inspect' ]; then echo \"$id\"; exit 0; fi\n\
             [ \"$1\" = --version ] || [ \"$id\" = good ]\n",
            images.display()
        );
        crate::common::write_script(&bin.join(engine), &script);
    }
}

/// A target that declares `db:1`, with the step `s` whose command is `step` and the target's own
/// `env` entries `own`, and the engine stand-ins first on the search path.
fn declaring(own: &str, step: &str) -> (Project, tempfile::TempDir, tempfile::TempDir) {
    let (bin, images) = (folder(), folder());
    engines(bin.path(), images.path());
    let config = stepped(own, step).replace("needs =", "container-images = ['db:1']\nneeds =");
    (Project::command(&config), bin, images)
}

/// The images a step's containers start from are asked of the engine the step reaches.
#[test]
fn a_container_image_counts_in_the_engine_the_step_reaches() {
    let own = "DOCKER_HOST = 'target-host'";
    let (project, bin, images) = declaring(own, "['docker', 'run', 'db:1']");
    let image = |host: &str, id: &str| fs::write(images.path().join(host), id).expect("written");
    image("docker-target-host", "t1");
    image("docker-step-host", "good");
    let path = format!("{}:{SYSTEM}", bin.path().display());
    let env = [("PATH", path.as_str()), ("DOCKER_HOST", "step-host")];
    kept(&project, &env);
    image("docker-step-host", "bad");
    crate::common::assert_step_blocked(&output(&project, &env), "s", "t");
}

/// A target's declared images stay in its key whatever engine a step names, in its own context or
/// another: the target's tests can start their containers themselves, with the plain engine.
#[test]
fn a_declared_image_stays_in_the_key_whatever_engine_a_step_names() {
    for own in ["VARIANT = 'suite'", ""] {
        let (project, bin, images) = declaring(own, "['podman', '--version']");
        let image =
            |host: &str, id: &str| fs::write(images.path().join(host), id).expect("written");
        image("podman-none", "p1");
        image("docker-none", "d1");
        let path = format!("{}:{SYSTEM}", bin.path().display());
        let env = [("PATH", path.as_str()), ("DOCKER_HOST", "")];
        kept(&project, &env);
        image("docker-none", "d2");
        let (report, exit, ran) = run(&project, &env);
        assert!(
            exit == 0 && ran,
            "{own:?}: a changed image runs the target again: {report}"
        );
    }
}

/// A tool that only the target's command runs is asked only in the target's environment.
#[test]
fn a_tool_only_the_target_runs_is_not_asked_in_the_step_s_environment() {
    let (bin, venv) = (folder(), folder());
    fs::write(venv.path().join("pyvenv.cfg"), "home = /usr/bin\n").expect("written");
    let poetry = format!(
        "#!/bin/sh\nif [ \"$1 $2 $3\" = 'env info --path' ]; then echo '{}'; exit 0; fi\n\
         shift\nexec \"$@\"\n",
        venv.path().display()
    );
    crate::common::write_script(&bin.path().join("poetry"), &poetry);
    let own = format!("PATH = '{}:{SYSTEM}'", bin.path().display());
    let config = stepped(&own, "['true']").replace("'sh', 'note'", "'poetry', 'run', 'sh', 'note'");
    let project = Project::command(&config);
    kept(&project, &[("PATH", SYSTEM)]);
}

/// A target whose own command names Podman or nerdctl asks that engine alone for its images, so
/// it keeps its pass where Docker holds none.
#[test]
fn a_target_that_names_its_engine_keeps_its_pass_without_docker() {
    for engine in ["podman", "nerdctl"] {
        let (bin, images) = (folder(), folder());
        engines(bin.path(), images.path());
        fs::write(images.path().join(format!("{engine}-none")), "good").expect("written");
        let shell = format!("'sh', '-c', '{engine} run db:1 && sh note'");
        let command = COMMAND.replace("'sh', 'note'", &shell);
        let project = Project::command(&format!("{command}container-images = ['db:1']\n"));
        let path = format!("{}:{SYSTEM}", bin.path().display());
        kept(&project, &[("PATH", path.as_str()), ("DOCKER_HOST", "")]);
    }
}
