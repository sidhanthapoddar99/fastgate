//! `go.mod`, which lists every module of the build from Go 1.17 on. `go.sum` also holds versions
//! that Go looked at and did not choose, so it is not read.

use super::{Lock, Package};
use std::collections::HashMap;

/// The first Go whose `go.mod` names the modules that others bring in.
const COMPLETE: (u32, u32) = (1, 17);

pub(super) fn read(text: &str) -> Result<Lock, String> {
    let (mut needs, mut replaced) = (Vec::new(), HashMap::new());
    let mut go = None;
    let mut block = String::new();
    for line in text.lines() {
        let (line, comment) = line.split_once("//").unwrap_or((line, ""));
        let line = line.trim();
        if line == ")" {
            block.clear();
            continue;
        }
        if let Some(name) = line.strip_suffix('(') {
            name.trim().clone_into(&mut block);
            continue;
        }
        let mut words: Vec<&str> = line
            .split_whitespace()
            .map(|w| w.trim_matches('"'))
            .collect();
        if block.is_empty() && !words.is_empty() {
            let verb = words.remove(0);
            if verb == "go" {
                go = words.first().and_then(|version| two(version));
                continue;
            }
            directive(verb, &words, comment, &mut needs, &mut replaced);
        } else {
            directive(&block, &words, comment, &mut needs, &mut replaced);
        }
    }
    if go.is_none_or(|go| go < COMPLETE) && !needs.is_empty() {
        return Err("it asks for a Go before 1.17, so it names only the direct modules".to_owned());
    }
    let mut lock = Lock::default();
    for (name, version, direct) in needs {
        let other = (replaced.get(&(name, version))).or_else(|| replaced.get(&(name, "")));
        let (name, version) = match other {
            Some((_, "")) => {
                lock.elsewhere += 1;
                continue;
            }
            Some(other) => *other,
            None => (name, version),
        };
        lock.packages.push(Package {
            name: name.to_owned(),
            version: version.to_owned(),
            development: false,
            by: direct.then(|| name.to_owned()),
        });
    }
    Ok(lock)
}

type Module<'a> = (&'a str, &'a str);

fn directive<'a>(
    verb: &str,
    words: &[&'a str],
    comment: &str,
    needs: &mut Vec<(&'a str, &'a str, bool)>,
    replaced: &mut HashMap<Module<'a>, Module<'a>>,
) {
    match (verb, words) {
        ("require", [name, version]) => {
            needs.push((name, version, !comment.trim_start().starts_with("indirect")));
        }
        // A folder has no version, and leaves nothing a list could name.
        ("replace", [name, "=>", to @ ..]) => {
            replaced.insert((name, ""), pair(to));
        }
        ("replace", [name, version, "=>", to @ ..]) => {
            replaced.insert((name, version), pair(to));
        }
        _ => {}
    }
}

fn pair<'a>(to: &[&'a str]) -> Module<'a> {
    match to {
        [name, version] => (name, version),
        _ => ("", ""),
    }
}

/// The first two numbers of a version such as `1.24.3`.
fn two(version: &str) -> Option<(u32, u32)> {
    let mut numbers = version.split('.').map(|n| n.parse().ok());
    Some((numbers.next()??, numbers.next().flatten().unwrap_or(0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_modules_of_the_build_are_read_with_their_replacements() {
        let lock = read(
            r#"module example.com/app

go 1.24.3

require example.com/web v1.2.3
require (
	example.com/deep v0.0.0-20260101000000-abcdefabcdef // indirect
	example.com/old v1.0.0
	example.com/local v1.0.0 // indirect
	example.com/some v2.0.0+incompatible
)

replace example.com/old => example.com/new v1.1.0

replace (
	example.com/local => ../local
	example.com/some v1.0.0 => example.com/other v1.0.0
)
"#,
        )
        .expect("reads");
        let seen: Vec<_> = (lock.packages.iter())
            .map(|p| (p.name.as_str(), p.version.as_str(), p.by.is_some()))
            .collect();
        let expected = [
            ("example.com/web", "v1.2.3", true),
            (
                "example.com/deep",
                "v0.0.0-20260101000000-abcdefabcdef",
                false,
            ),
            ("example.com/new", "v1.1.0", true),
            ("example.com/some", "v2.0.0+incompatible", true),
        ];
        assert_eq!(seen, expected);
        assert_eq!(lock.elsewhere, 1);
    }

    #[test]
    fn an_older_go_names_too_little() {
        assert!(read("module a\ngo 1.16\nrequire b v1.0.0\n").is_err());
        assert!(read("module a\nrequire b v1.0.0\n").is_err());
        assert_eq!(read("module a\n").expect("reads"), Lock::default());
    }
}
