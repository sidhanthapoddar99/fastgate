//! `requirements*.txt`, which is a lockfile only where every line names one exact version.

use crate::lockfile::{Lock, Package};

pub(in crate::lockfile) fn read(text: &str) -> Result<Lock, String> {
    let mut lock = Lock::default();
    let text = text.replace("\\\r\n", " ").replace("\\\n", " ");
    for line in text.lines() {
        // A `#` starts a comment at the start of a line or after a space; an address can hold one.
        let line = if line.trim_start().starts_with('#') {
            ""
        } else {
            line
        };
        let line = line.split(" #").next().unwrap_or_default().trim();
        if line.is_empty() {
            continue;
        }
        if let Some(option) = line.strip_prefix('-') {
            included(option)?;
            continue;
        }
        let need = line.split([';', ' ']).next().unwrap_or_default();
        if line.contains(" @ ") || line.contains("://") || line.starts_with(['.', '/']) {
            lock.elsewhere += 1;
            continue;
        }
        // `name == 1.0` is allowed too.
        let spec: String = line
            .split([';'])
            .next()
            .unwrap_or_default()
            .split(" --")
            .next()
            .unwrap_or_default()
            .split_whitespace()
            .collect();
        let Some((name, version)) = spec.split_once("==") else {
            return Err(format!("`{need}` has no exact version"));
        };
        let version = version.trim_start_matches('=');
        if version.contains(['*', ',', '<', '>', '!', '~']) || name.ends_with(['<', '>', '!', '~'])
        {
            return Err(format!("`{need}` has no exact version"));
        }
        lock.packages.push(Package {
            name: name.split('[').next().unwrap_or(name).to_owned(),
            version: version.to_owned(),
            development: false,
            by: None,
        });
    }
    Ok(lock)
}

/// An option line. Another file of requirements is checked by its own name, so only one with
/// another name is missing here.
fn included(option: &str) -> Result<(), String> {
    let (option, file) = match option.split_once([' ', '=']) {
        Some((option, file)) => (option, file.trim()),
        // `-rother.txt`
        None if !option.starts_with('-') && option.len() > 1 && option.is_char_boundary(1) => {
            option.split_at(1)
        }
        None => (option, ""),
    };
    if !matches!(option, "r" | "-requirement" | "c" | "-constraint") {
        return Ok(());
    }
    let name = file.rsplit('/').next().unwrap_or(file);
    match crate::lockfile::kind(name) {
        Some((_, crate::lockfile::Format::Requirements)) => Ok(()),
        _ => Err(format!("it takes in `{file}`, which is not read")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_lines_are_read_in_every_form_pip_writes() {
        let lock = read(
            "# made by pip-compile\n--index-url https://example.com/simple\n-r requirements-base.txt\n\
             web[fast]==1.0 ; python_version >= '3.12'  # via app\n\
             deep==2.0 \\\n    --hash=sha256:aa \\\n    --hash=sha256:bb\n\
             Spaced == 3.0\nexact===4.0\nfork @ git+https://example.com/fork@abc\n-e .\n",
        )
        .expect("reads");
        let seen: Vec<_> = (lock.packages.iter())
            .map(|p| (p.name.as_str(), p.version.as_str()))
            .collect();
        let expected = [
            ("web", "1.0"),
            ("deep", "2.0"),
            ("Spaced", "3.0"),
            ("exact", "4.0"),
        ];
        assert_eq!(seen, expected);
        assert_eq!(lock.elsewhere, 1);
    }

    #[test]
    fn a_line_without_one_exact_version_makes_the_file_unknown() {
        for line in [
            "web",
            "web>=1.0",
            "web==1.*",
            "web==1.0,<2",
            "web~=1.0",
            "-r base.txt",
            "-cbase.txt",
        ] {
            assert!(read(line).is_err(), "{line}");
        }
    }
}
