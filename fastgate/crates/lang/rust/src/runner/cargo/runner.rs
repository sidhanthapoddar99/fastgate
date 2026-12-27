//! The program Cargo puts before each test executable. Collect its settings on the same
//! walk as the test environment. Only a cfg runner needs the compiler's target facts.

use super::super::{Planned, incomplete, shared, test_profile};
use crate::cargo_files::{config_base, runners};
use fastgate_run::contract::RunCtx;
use std::collections::BTreeMap;
use std::path::Path;
use syn::{Expr, Lit, Meta, Token, punctuated::Punctuated};

#[derive(Default)]
pub(super) struct Settings {
    targets: Vec<String>,
    commands: BTreeMap<String, Vec<String>>,
}

impl Settings {
    pub(super) fn take(&mut self, file: &Path, doc: &toml::Value) -> Result<(), String> {
        test_profile::read_build_targets(doc, &mut self.targets);
        for (key, value) in runners(doc) {
            let base = config_base(file).ok_or("cannot place a Cargo runner")?;
            let words = self.commands.entry(key.clone()).or_default();
            let mut add = crate::cargo_files::runner_words(value).into_iter();
            if value.is_str() {
                words.clear();
            }
            if words.is_empty()
                && let Some(program) = add.next()
            {
                words.push(crate::toolchain::resolve_config_prog(base, program));
            }
            words.extend(add.map(String::from));
        }
        Ok(())
    }

    pub(super) fn resolve(
        self,
        ctx: &RunCtx<'_>,
        planned: &Planned<'_>,
    ) -> fastgate_diag::Result<Vec<String>> {
        let env = ctx
            .launcher
            .tool_environment(|key| key.starts_with("CARGO_TARGET_") && key.ends_with("_RUNNER"));
        if self.commands.is_empty() && env.is_empty() {
            return Ok(Vec::new());
        }
        let unknown = || incomplete(ctx, "cannot determine Cargo's test runner for this target");
        let triple = match ctx.launcher.variable("CARGO_BUILD_TARGET") {
            Some(target) => target,
            None => match self.targets.as_slice() {
                [] => shared::host_triple(ctx, planned.compiler).ok_or_else(unknown)?,
                [one] => one.clone(),
                _ => return Err(unknown()),
            },
        };
        if triple.is_empty() || triple.contains(['/', '\\']) || triple.ends_with(".json") {
            return Err(unknown());
        }
        let key = triple.to_ascii_uppercase().replace('-', "_");
        let key = format!("CARGO_TARGET_{key}_RUNNER");
        let command = if let Some(value) = env.get(std::ffi::OsStr::new(&key)) {
            let value = value.to_str().ok_or_else(unknown)?;
            value.split_whitespace().map(String::from).collect()
        } else if let Some(words) = self.commands.get(&triple) {
            words.clone()
        } else if let Some(words) = self.by_cfg(ctx, planned, &triple)? {
            words
        } else {
            return Ok(Vec::new());
        };
        if command.first().is_none_or(String::is_empty) {
            return Err(unknown());
        }
        Ok(command)
    }

    fn by_cfg(
        self,
        ctx: &RunCtx<'_>,
        planned: &Planned<'_>,
        triple: &str,
    ) -> fastgate_diag::Result<Option<Vec<String>>> {
        let mut choices = self
            .commands
            .into_iter()
            .filter(|(key, _)| key.starts_with("cfg("))
            .peekable();
        if choices.peek().is_none() {
            return Ok(None);
        }
        let cwd = ctx.run.cwd.as_deref().unwrap_or(ctx.root);
        let rustc = crate::toolchain::cargo_rustc(cwd, &|key| ctx.launcher.variable_os(key));
        let args = [
            rustc,
            "--print".into(),
            "cfg".into(),
            "--target".into(),
            triple.into(),
        ];
        let out = super::capture(ctx, &args, &[], planned.deadline, 256 * 1024)?;
        let unknown = || incomplete(ctx, "cannot determine Cargo's cfg test runner");
        let text = std::str::from_utf8(&out.stdout).map_err(|_| unknown())?;
        if out.end.killed || out.end.exit != Some(0) || text.trim().is_empty() {
            return Err(unknown());
        }
        let mut found = None;
        for (key, words) in choices {
            let meta = syn::parse_str(&key).map_err(|_| unknown())?;
            if matches_cfg(&meta, text).ok_or_else(unknown)? && found.replace(words).is_some() {
                return Err(incomplete(
                    ctx,
                    "multiple Cargo cfg runners match this target",
                ));
            }
        }
        Ok(found)
    }
}

fn matches_cfg(meta: &Meta, facts: &str) -> Option<bool> {
    let key = meta.path().get_ident()?.to_string();
    match meta {
        Meta::Path(_) => Some(facts.lines().any(|line| line == key)),
        Meta::NameValue(pair) => {
            let Expr::Lit(expr) = &pair.value else {
                return None;
            };
            let Lit::Str(value) = &expr.lit else {
                return None;
            };
            let pair = format!("{key}={:?}", value.value());
            Some(facts.lines().any(|line| line == pair))
        }
        Meta::List(list) => {
            let args = list
                .parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated)
                .ok()?;
            let mut values = args.iter().map(|arg| matches_cfg(arg, facts));
            match key.as_str() {
                "cfg" if args.len() == 1 => values.next()?,
                "not" if args.len() == 1 => Some(!values.next()??),
                "all" => values.try_fold(true, |a, b| Some(b? && a)),
                "any" => values.try_fold(false, |a, b| Some(b? || a)),
                _ => None,
            }
        }
    }
}
