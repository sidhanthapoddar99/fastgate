//! Read rustfmt's progress and the names it prints for files with a diff.

use fastgate_base::fs::windows_rules::comparable;
use fastgate_diag::findings::finding::{Finding, Level, Place};
use fastgate_exec::process::capture::Output;
use fastgate_lint::parse::Report;
use fastgate_lint::run::invoke::excerpt;
use std::collections::HashMap;
use std::path::Path;

/// One timing line and two labels, plus the operand, its absolute path and a config path. On Windows
/// the operand is an absolute path too.
pub(super) fn allowance(root: &Path, files: &[String]) -> usize {
    let root = root.as_os_str().len();
    files.iter().fold(0usize, |total, file| {
        total.saturating_add(160 + 3 * root + 3 * file.len())
    })
}

/// A parse error shares the exit code of a diff. A warning about a setting is harmless.
pub(crate) fn read(out: &Output, place: Place<'_>, supplied: &[String]) -> Result<Report, String> {
    let error = |line: &str| {
        let start = line.get(..5);
        start.is_some_and(|start| start.eq_ignore_ascii_case("error"))
    };
    if out.code != Some(0)
        && let Some(line) = out.stderr.lines().find(|line| error(line))
    {
        return Err(format!("could not format every file: {}", excerpt(line)));
    }
    let folder = place
        .cwd
        .strip_prefix(place.root)
        .map_err(|_| "the working folder is outside the project")?;
    let mut operands = HashMap::with_capacity(supplied.len());
    for file in supplied {
        let word = Path::new(file)
            .strip_prefix(folder)
            .map_err(|_| "an operand is outside the working folder")?;
        operands.insert(word, file.as_str());
    }
    // rustfmt resolves each file first, which gives the path a prefix of its own on Windows.
    let operand = |name: &str| {
        let path = comparable(name);
        let path = Path::new(&*path);
        let path = path.strip_prefix(place.cwd).unwrap_or(path);
        operands
            .get(path.strip_prefix(".").unwrap_or(path))
            .copied()
    };
    let mut report = Report::default();
    let mut active = None;
    for line in out.stdout.lines().filter(|line| !line.is_empty()) {
        active = record(&mut report, line, active, &operand)?;
        report.checked = Some(report.sources.len());
    }
    Ok(report)
}

fn record<'a>(
    report: &mut Report,
    line: &str,
    active: Option<&'a str>,
    operand: &impl Fn(&str) -> Option<&'a str>,
) -> Result<Option<&'a str>, String> {
    if timing(line) {
        return Ok(None);
    }
    // A diff follows its progress line. Its name can itself start with "Formatting ".
    if let Some(file) = active
        && operand(line) == Some(file)
    {
        report.findings.push(Finding {
            file: Some(file.to_owned()),
            rule: Some("format".into()),
            ..Finding::new(Level::Error, "rustfmt would change this file")
        });
    } else if let Some(file) = line.strip_prefix("Formatting ").and_then(operand) {
        report.sources.push(file.to_owned());
        return Ok(Some(file));
    } else if !config(line, operand) {
        return Err(format!(
            "expected progress or a diff for the file being formatted, got {}",
            excerpt(line)
        ));
    }
    Ok(None)
}

fn timing(line: &str) -> bool {
    let Some((parse, format)) = line
        .strip_prefix("Spent ")
        .and_then(|s| s.strip_suffix(" secs in the formatting phase"))
        .and_then(|s| s.split_once(" secs in the parsing phase, and "))
    else {
        return false;
    };
    [parse, format].iter().all(|value| {
        value
            .parse::<f64>()
            .is_ok_and(|n| n.is_finite() && n >= 0.0)
    })
}

fn config<'a>(line: &str, operand: &impl Fn(&str) -> Option<&'a str>) -> bool {
    let Some(rest) = line.strip_prefix("Using rustfmt config file ") else {
        return false;
    };
    // Either path may itself contain " for ".
    rest.match_indices(" for ").any(|(at, separator)| {
        let path = &rest[at + separator.len()..];
        at > 0 && Path::new(path).is_absolute() && operand(path).is_some()
    })
}

#[cfg(test)]
mod tests {
    use super::{Output, Place, read};
    use std::path::Path;

    fn report(stdout: &str) -> Result<super::Report, String> {
        let root = Path::new(if cfg!(windows) { "C:/p" } else { "/p" });
        let cwd = root.join("app");
        let place = Place { root, cwd: &cwd };
        let out = Output {
            code: Some(0),
            stdout: stdout.to_owned(),
            ..Output::default()
        };
        let files = ["app/a b.rs", "app/Formatting a b.rs"].map(str::to_owned);
        read(&out, place, &files)
    }

    #[test]
    fn a_name_can_start_with_a_progress_label() {
        let out = "Formatting a b.rs\nFormatting Formatting a b.rs\nFormatting a b.rs\n";
        let got = report(out).unwrap();
        assert_eq!(got.sources, ["app/a b.rs", "app/Formatting a b.rs"]);
        assert_eq!(
            got.findings[0].file.as_deref(),
            Some("app/Formatting a b.rs")
        );
        assert!(report("Formatting Formatting a b.rs\na b.rs\n").is_err());
        assert!(report("Formatting outside.rs\n").is_err());
        assert!(report("a b.rs\n").is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_resolved_name_is_the_same_file() {
        let config = r"Using rustfmt config file \\?\C:\p\rustfmt.toml for \\?\C:\p\app\a b.rs";
        let out =
            format!("{config}\nFormatting \\\\?\\C:\\p\\app\\a b.rs\n\\\\?\\C:\\p\\app\\a b.rs\n");
        let got = report(&out).unwrap();
        assert_eq!(got.sources, ["app/a b.rs"]);
        assert_eq!(got.findings[0].file.as_deref(), Some("app/a b.rs"));
        assert!(report("Formatting \\\\?\\C:\\other\\a b.rs\n").is_err());
    }

    #[test]
    fn silence_differs_from_a_batch_skipped_in_full() {
        let root = if cfg!(windows) { "C:/p" } else { "/p" };
        let config = format!("Using rustfmt config file config for x.toml for {root}/app/a b.rs\n");
        let spent = "Spent 0.000 secs in the parsing phase, and 0.001 secs in the formatting phase";
        assert_eq!(report("").unwrap().checked, None);
        assert_eq!(report(&config).unwrap().checked, Some(0));
        assert_eq!(report(spent).unwrap().checked, Some(0));
        assert!(report("Spent nonsense\n").is_err());
    }

    #[test]
    fn verbose_lines_fit_beside_a_small_report_even_for_a_large_unit() {
        use fastgate_exec::process::capture::ByteBudget;
        let root = Path::new("/project/in/a/long/folder/under/a/workspace");
        let files: Vec<_> = (0..60_000)
            .map(|n| format!("src/generated/modules/batch_{n}/another/module.rs"))
            .collect();
        let file = files.last().unwrap();
        let line = format!(
            "Using rustfmt config file src/generated/modules/rustfmt.toml for {}/{file}\n\
             Formatting {file}\n\
             Spent 0.001 secs in the parsing phase, and 0.001 secs in the formatting phase\n",
            root.display()
        );
        let budget = ByteBudget::new(512);
        budget.allow_extra(super::allowance(root, &files));
        assert!(budget.limit() >= 512 + files.len() * line.len());
    }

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
            read(&out, place, &["a.rs".into()]).map(|found| found.findings.len())
        };
        assert_eq!(read(0, "", ""), Ok(0));
        assert_eq!(read(1, "Formatting a.rs\na.rs\n", ""), Ok(1));
        for error in [
            "error: this file contains an unclosed delimiter\n",
            "error[internal]: left behind trailing whitespace\n",
            "Error writing files: failed to resolve mod `gone`\n",
        ] {
            assert!(
                read(1, "Formatting a.rs\na.rs\n", error).is_err(),
                "{error}"
            );
        }
    }
}
