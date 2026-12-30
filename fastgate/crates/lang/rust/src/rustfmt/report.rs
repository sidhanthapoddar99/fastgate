//! Read the file paths rustfmt reports in its short check mode.

use fastgate_diag::findings::finding::{Finding, Level, Place, lexical, slashed};
use fastgate_exec::process::capture::Output;
use fastgate_lint::run::invoke::excerpt;

/// The files that rustfmt would change. One that it could not format is only an error on stderr, and
/// the exit code of both is the same, so beside such an error the names on stdout prove nothing. A
/// warning there is no error, such as one about a setting that only a nightly rustfmt knows.
pub(crate) fn read(out: &Output, place: Place<'_>) -> Result<Vec<Finding>, String> {
    let error = |line: &str| {
        let start = line.get(..5);
        start.is_some_and(|start| start.eq_ignore_ascii_case("error"))
    };
    if out.code != Some(0)
        && let Some(line) = out.stderr.lines().find(|line| error(line))
    {
        return Err(format!("could not format every file: {}", excerpt(line)));
    }
    out.stdout
        .lines()
        .map(|file| {
            let path = lexical(&place.cwd.join(file));
            let relative = path.strip_prefix(place.root).map_err(|_| {
                format!(
                    "rustfmt reported a path outside the project: {}",
                    excerpt(file)
                )
            })?;
            let file = slashed(relative);
            Ok(Finding {
                file: Some(file),
                rule: Some("format".into()),
                ..Finding::new(Level::Error, "rustfmt would change this file")
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{Output, Place, read};
    use std::path::Path;

    #[test]
    fn a_warning_is_a_remark_and_an_error_hides_a_file() {
        let root = Path::new(if cfg!(windows) { "C:/p" } else { "/p" });
        let place = Place { root, cwd: root };
        let warning = "Warning: can't set `wrap_comments = true`, unstable features are only available in nightly channel.\n";
        let read = |code, stdout: &str, stderr: &str| {
            let (stdout, stderr) = (stdout.to_owned(), format!("{warning}{stderr}"));
            let code = Some(code);
            let out = Output {
                code,
                stdout,
                stderr,
            };
            read(&out, place).map(|found| found.len())
        };
        assert_eq!(read(0, "", ""), Ok(0));
        assert_eq!(read(1, "a.rs\n", ""), Ok(1));
        for error in [
            "error: this file contains an unclosed delimiter\n",
            "error[internal]: left behind trailing whitespace\n",
            "Error writing files: failed to resolve mod `gone`\n",
        ] {
            assert!(read(1, "a.rs\n", error).is_err(), "{error}");
        }
    }
}
