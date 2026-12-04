//! Reconstruct the launch settings shared by the native adapter and its tree recipe.

use super::{Ctx, RustfmtSource, Scope, checked_args, invoke, launch, normalized, rust};
use crate::{Mode, Tool, Unit, inputs, process};
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct RecipeCommands {
    pub probe: Command,
    pub check: Command,
    /// Known inputs to operand expansion. A tool's traced discovery can refine these further.
    pub operands: Vec<String>,
    /// Parent-side selections that give rustfmt its per-source edition argument.
    pub rustfmt: Vec<RustfmtSource>,
    /// Expected initial exec paths. Rustfmt can invoke Cargo for the file's edition.
    pub launches: Vec<PathBuf>,
}

/// Builds launch templates without invoking a tool or creating a build directory. The adapter
/// schema binds late argv decisions based on recorded discovery or manifest contents.
pub fn recipe_commands(
    unit: &Unit,
    ctx: Ctx<'_>,
    scope: Scope<'_>,
) -> Result<RecipeCommands, String> {
    if ctx.mode != Mode::Check {
        return Err("only native check mode can be reused".into());
    }
    let unit = normalized(unit, ctx.root)?;
    let ctx = Ctx { threads: 1, ..ctx };
    let rust = unit
        .tool
        .rust()
        .then(|| rust::launch(&unit, ctx.root))
        .transpose()
        .map_err(|why| why.cause)?;
    let operands = operands(&unit, ctx, scope)?;
    let argv = checked_args(&unit, &ctx).map_err(|why| why.cause)?;
    let probe = command(
        &unit,
        &ctx,
        rust.as_ref(),
        &invoke::version_words(&unit),
        &[],
        false,
    )?;
    let check = command(
        &unit,
        &ctx,
        rust.as_ref(),
        &argv.words(&unit.args, &operands.given),
        &argv.env,
        unit.tool == Tool::Clippy,
    )?;
    let launches = launches(unit.tool, &probe, rust.as_ref())?;
    Ok(RecipeCommands {
        probe,
        check,
        operands: operands.files,
        rustfmt: operands.rustfmt,
        launches,
    })
}

fn launches(
    tool: Tool,
    probe: &Command,
    rust: Option<&rust::Launch>,
) -> Result<Vec<PathBuf>, String> {
    let mut paths = vec![outer_program(probe)?];
    if tool == Tool::Rustfmt
        && let Some(rust) = rust
    {
        paths.push(rust.program(Tool::Clippy));
    }
    Ok(paths
        .into_iter()
        .map(|path| path.components().collect())
        .collect())
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Operands {
    given: Vec<String>,
    files: Vec<String>,
    rustfmt: Vec<RustfmtSource>,
}

fn operands(unit: &Unit, ctx: Ctx<'_>, scope: Scope<'_>) -> Result<Operands, String> {
    use crate::tool::Discovery;
    let discovery = unit.tool.discovery();
    if discovery == Discovery::ProjectFile {
        return Ok(Operands::default());
    }
    let paths = inputs::paths(unit, ctx.root, ctx.project_files)?;
    let rustfmt = if unit.tool == Tool::Rustfmt {
        rust::format_sources(unit, ctx.root, &paths.tree, scope)?.collect::<Result<Vec<_>, _>>()?
    } else {
        Vec::new()
    };
    Ok(Operands {
        given: paths.given,
        files: paths
            .tree
            .into_iter()
            .filter(|path| scope.allows(path))
            .collect(),
        rustfmt,
    })
}

fn command(
    unit: &Unit,
    ctx: &Ctx<'_>,
    rust: Option<&rust::Launch>,
    words: &[String],
    env: &[(String, String)],
    recorded_clippy: bool,
) -> Result<Command, String> {
    let argv = invoke::command_line(unit, rust, None, words);
    let cwd = unit.cwd(ctx.root);
    let launch = process::Launch {
        argv: &argv,
        cwd: &cwd,
        cores: ctx.threads,
        limit: ctx.limit,
        checker_arg: None,
        cargo: None,
        target: process::Target {
            unit: &unit.name,
            root: ctx.root,
            role: process::Role::Check,
        },
    };
    process::command(
        &launch,
        invoke::environment(unit, ctx, env, rust, recorded_clippy),
    )
    .map_err(|_| "could not reconstruct the native launch".into())
}

fn outer_program(command: &Command) -> Result<PathBuf, String> {
    let program = command
        .get_program()
        .to_str()
        .ok_or("the launcher name is not UTF-8")?;
    let cwd = command.get_current_dir().unwrap_or(Path::new("."));
    // Rust's pinned program is absolute. The other adapters' outer resolver uses the inherited
    // PATH; the retired child must independently prove it executed this exact winner.
    launch::program(cwd, program, true).map_err(|_| "could not resolve the native launcher".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Control;
    use std::fs;
    use std::time::Duration;

    #[test]
    fn nearer_manifest_changes_the_rustfmt_recipe() {
        let fixture = fixture();
        let root = fixture.path();
        let before = binding(root);
        fs::write(
            root.join("nested/Cargo.toml"),
            "[package]\nedition = '2024'\n",
        )
        .unwrap();
        assert_ne!(before, binding(root));
    }

    #[test]
    fn nearer_edition_config_changes_the_rustfmt_recipe() {
        let fixture = fixture();
        let root = fixture.path();
        let before = binding(root);
        fs::write(root.join("nested/rustfmt.toml"), "edition = '2024'\n").unwrap();
        assert_ne!(before, binding(root));
    }

    #[test]
    fn the_clippy_tree_recipe_sets_incremental_zero_only_for_the_check() {
        let fixture = fixture();
        let unit = Unit {
            name: "clippy".into(),
            tool: Tool::Clippy,
            root: String::new(),
            paths: Vec::new(),
            launcher: Vec::new(),
            executable: None,
            version: "0.1.100".into(),
            project_file: None,
            args: Vec::new(),
        };
        let ctx = Ctx {
            root: fixture.path(),
            project_files: &[],
            tracked_files: &[],
            mode: Mode::Check,
            threads: 1,
            limit: Duration::from_secs(1),
            control: Control::default(),
        };
        let commands = recipe_commands(&unit, ctx, Scope::Full).unwrap();
        let incremental = |command: &Command| {
            command
                .get_envs()
                .find(|(name, _)| *name == "CARGO_INCREMENTAL")
                .map(|(_, value)| value.map(std::ffi::OsStr::to_owned))
        };
        assert_eq!(incremental(&commands.check), Some(Some("0".into())));
        assert_eq!(incremental(&commands.probe), None);
    }

    fn binding(root: &Path) -> impl std::fmt::Debug + PartialEq {
        let unit = Unit {
            name: "format".into(),
            tool: Tool::Rustfmt,
            root: String::new(),
            paths: Vec::new(),
            launcher: Vec::new(),
            executable: None,
            version: "1.11.0".into(),
            project_file: None,
            args: Vec::new(),
        };
        let files = ["nested/src/lib.rs".into()];
        let ctx = Ctx {
            root,
            project_files: &files,
            tracked_files: &files,
            mode: Mode::Check,
            threads: 1,
            limit: Duration::from_secs(1),
            control: Control::default(),
        };
        operands(&unit, ctx, Scope::Full).unwrap()
    }

    fn fixture() -> tempfile::TempDir {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        fs::create_dir_all(&base).unwrap();
        let dir = tempfile::tempdir_in(base.canonicalize().unwrap()).unwrap();
        fs::create_dir_all(dir.path().join("nested/src")).unwrap();
        fs::write(dir.path().join("nested/src/lib.rs"), "").unwrap();
        fs::write(
            dir.path().join("Cargo.toml"),
            "[package]\nedition = '2021'\n",
        )
        .unwrap();
        fs::write(dir.path().join("rustfmt.toml"), "max_width = 100\n").unwrap();
        dir
    }
}
