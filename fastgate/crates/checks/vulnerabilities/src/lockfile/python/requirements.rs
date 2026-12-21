//! `requirements*.txt`, which is a lockfile only where every line names one exact version.

use crate::lockfile::{Lock, Package};

pub(in crate::lockfile) fn read(text: &str) -> Result<Lock, String> {
    let mut lock = Lock {
        members: Some(Vec::new()),
        ..Lock::default()
    };
    let text = text.trim_start_matches('\u{feff}');
    let text = text.replace("\\\r\n", " ").replace("\\\n", " ");
    for line in text.lines() {
        // A `#` starts a comment at the start of a line or after a space; an address can hold one.
        let mut words = line
            .split_whitespace()
            .take_while(|word| !word.starts_with('#'))
            .peekable();
        let Some(first) = words.peek().copied() else {
            continue;
        };
        if first.starts_with('-') {
            let option: Vec<&str> = words.collect();
            match meaning(&option.join(" "))? {
                Meaning::Package => lock.elsewhere += 1,
                Meaning::Nothing => {}
            }
            continue;
        }
        let words: Vec<&str> = words.collect();
        if words.contains(&"@")
            || words.iter().any(|word| word.contains("://"))
            || first.starts_with(['.', '/'])
        {
            lock.elsewhere += 1;
            continue;
        }
        let (name, version) =
            exact(&words).ok_or_else(|| format!("`{first}` has no exact version"))?;
        lock.packages.push(Package {
            name,
            version,
            development: false,
            by: None,
        });
    }
    Ok(lock)
}

/// The name and the one version of `web[fast] == 1.0 ; python_version > '3' --hash=…`.
fn exact(words: &[&str]) -> Option<(String, String)> {
    let need: String = words
        .iter()
        .take_while(|word| !word.starts_with('-'))
        .copied()
        .collect();
    let need = need.split(';').next()?;
    let (name, version) = need.split_once("==")?;
    let version = version.trim_start_matches('=');
    let plain = |text: &str, more: &[char]| {
        !text.is_empty() && (text.chars()).all(|c| c.is_ascii_alphanumeric() || more.contains(&c))
    };
    let name = match name.split_once('[') {
        None => name,
        Some((name, extras)) => {
            let extras = extras.strip_suffix(']')?;
            plain(extras, &['-', '_', '.', ',']).then_some(name)?
        }
    };
    (plain(name, &['-', '_', '.']) && plain(version, &['.', '+', '!', '-', '_']))
        .then(|| (name.to_owned(), version.to_owned()))
}

/// What an option line means here.
enum Meaning {
    /// It installs a package from a folder or a repository.
    Package,
    Nothing,
}

/// An option line. Another file of requirements in the project is checked by its own name, so only
/// one that is not found that way is missing here.
fn meaning(line: &str) -> Result<Meaning, String> {
    let option = line.strip_prefix('-').unwrap_or(line);
    let (option, file) = match option.starts_with('-') {
        true => option.split_once([' ', '=']).unwrap_or((option, "")),
        // `-r other.txt`, and `-rother.txt` as well.
        false => option.split_at_checked(1).unwrap_or((option, "")),
    };
    let file = file.trim();
    match option {
        "r" | "-requirement" | "c" | "-constraint" => {}
        // The project itself installs nothing that a list could name.
        "e" | "-editable" if file.contains("://") => return Ok(Meaning::Package),
        _ => return Ok(Meaning::Nothing),
    }
    let mut folders: Vec<&str> = file.split(['/', '\\']).collect();
    let name = folders.pop().unwrap_or(file);
    let here = !file.contains("://")
        && !(folders.iter()).any(|part| matches!(*part, "" | ".." | "vendor" | "node_modules"));
    match crate::lockfile::kind(name) {
        Some((_, crate::lockfile::Format::Requirements)) if here => Ok(Meaning::Nothing),
        _ => Err(format!("it takes in `{file}`, which is not read")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_lines_are_read_in_every_form_pip_writes() {
        let lock = read(
            "\u{feff}first==0.1\n# made by pip-compile\n--index-url https://example.com/simple\n-r requirements-base.txt\n\
             web[fast]==1.0 ; python_version >= '3.12'  # via app\n\
             deep==2.0 \\\n    --hash=sha256:aa \\\n    --hash=sha256:bb\n\
             Spaced == 3.0\nexact===4.0\nfork @ git+https://example.com/fork@abc\n-e .\n\
             -e git+https://example.com/more#egg=more\n-egit+https://example.com/most#egg=most\ntabs==5.0\t# via app\n\
             more==6.0 \\\n\t--hash=sha256:cc\nset==7.0 -C key=value\n",
        )
        .expect("reads");
        let seen: Vec<_> = (lock.packages.iter())
            .map(|p| (p.name.as_str(), p.version.as_str()))
            .collect();
        let expected = [
            ("first", "0.1"),
            ("web", "1.0"),
            ("deep", "2.0"),
            ("Spaced", "3.0"),
            ("exact", "4.0"),
            ("tabs", "5.0"),
            ("more", "6.0"),
            ("set", "7.0"),
        ];
        assert_eq!(seen, expected);
        assert_eq!(lock.elsewhere, 3);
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
            "web==",
            "-r ../requirements.txt",
            "-r https://example.com/requirements.txt",
            "-cbase.txt",
            "-r requirements\\..\\requirements.txt",
            "web[fast]>=1.0,==2.0",
        ] {
            assert!(read(line).is_err(), "{line}");
        }
    }
}
