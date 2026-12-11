//! Each tool's version record, read exactly. The output of `--version` must be the one line the
//! tool prints, so a wrapper's banner, or a second version beside the tool's, is refused rather
//! than taken for the tool's own.

use fastgate_workspace::check::Tool;
use fastgate_workspace::check::tool::is_version;

/// The version in `output`, or why there is none: the only non-empty line must be the tool's own
/// record, as the tool's module reads it, or for a tool a language crate owns, as that language
/// reads it.
pub fn version_in(tool: Tool, output: &str) -> Result<String, String> {
    let lines: Vec<&str> = output.lines().filter(|l| !l.is_empty()).collect();
    let [line] = lines.as_slice() else {
        return Err(format!("{} lines where the tool prints one", lines.len()));
    };
    let rest = crate::tools::version(tool, line)
        .or_else(|| crate::language::of(tool).and_then(|language| language.version(tool, line)));
    match rest.filter(|v| is_version(v)) {
        Some(v) => Ok(v.to_owned()),
        None => Err(format!("the line is not {}'s version record", tool.name())),
    }
}
