//! Program membership is broader than semantic check coverage.

use crate::{
    run::{Ctx, invoke},
    tool::Argv,
};
use fastgate_workspace::check::Unit;
use serde::Deserialize;
use std::path::Path;

const MAX_SOURCE: usize = 64 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Effective {
    compiler_options: Options,
    #[serde(default)]
    references: Vec<serde::de::IgnoredAny>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Options {
    check_js: bool,
    no_check: bool,
}

pub(super) fn checked_sources(
    unit: &Unit,
    ctx: &Ctx<'_>,
    argv: &Argv,
    candidates: Vec<String>,
) -> invoke::Result<Vec<String>> {
    let mut words = argv.words(&unit.args, &[]);
    words.retain(|word| word != "--listFiles");
    words.push("--showConfig".into());
    let out = invoke::call(unit, ctx, &words, &argv.env)?;
    let error = |why: &str| invoke::unreadable(unit, why);
    if out.code != Some(0) || !out.stderr.is_empty() {
        return Err(error("could not verify the effective TypeScript options"));
    }
    let effective: Effective = serde_json::from_str(&out.stdout)
        .map_err(|_| error("could not read the effective TypeScript options"))?;
    if effective.compiler_options.no_check || !effective.references.is_empty() {
        return Err(error(
            "TypeScript disables checking or uses a referenced project with unverified coverage",
        ));
    }

    let mut checked = Vec::new();
    for file in candidates {
        if semantic_source(&file, &effective.compiler_options)
            && !unchecked_directive(&ctx.root.join(&file)).map_err(|_| {
                error("could not verify whether a TypeScript source disables checking")
            })?
        {
            checked.push(file);
        }
    }
    Ok(checked)
}

/// The sources a check that cannot show its effective options still checks whatever they say:
/// TypeScript files that are not declarations and do not turn checking off. No JavaScript file is
/// claimed, because only `checkJs` says whether one is checked.
pub(super) fn claimed_sources(
    ctx: &Ctx<'_>,
    candidates: Vec<String>,
) -> Result<Vec<String>, &'static str> {
    let options = Options::default();
    let mut claimed = Vec::new();
    for file in candidates {
        if semantic_source(&file, &options)
            && !unchecked_directive(&ctx.root.join(&file))
                .map_err(|()| "could not verify whether a TypeScript source disables checking")?
        {
            claimed.push(file);
        }
    }
    Ok(claimed)
}

fn semantic_source(file: &str, options: &Options) -> bool {
    if [".d.ts", ".d.mts", ".d.cts"]
        .iter()
        .any(|suffix| file.ends_with(suffix))
    {
        return false;
    }
    match Path::new(file).extension().and_then(|ext| ext.to_str()) {
        Some("ts" | "tsx" | "mts" | "cts") => true,
        Some("js" | "jsx" | "mjs" | "cjs") => options.check_js,
        _ => false,
    }
}

fn unchecked_directive(path: &Path) -> Result<bool, ()> {
    // A conservative byte check covers the directive regardless of comment syntax or encoding.
    let bytes = fastgate_base::fs::regular::read(path, MAX_SOURCE)
        .map_err(|_| ())?
        .ok_or(())?;
    if bytes.contains(&0) {
        return Err(());
    }
    Ok(bytes
        .windows(b"@ts-nocheck".len())
        .any(|word| word.eq_ignore_ascii_case(b"@ts-nocheck")))
}
