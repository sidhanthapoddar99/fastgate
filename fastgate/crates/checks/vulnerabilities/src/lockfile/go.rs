//! `go.mod`, which lists every module of the build from Go 1.17 on. `go.sum` also holds versions
//! that Go looked at and did not choose, so it is not read.

use super::{Lock, Package};
use std::collections::HashMap;

/// The first Go whose `go.mod` names the modules that others bring in.
const COMPLETE: (u32, u32) = (1, 17);

pub(super) fn read(text: &str) -> Result<Lock, String> {
    let (mut needs, mut replaced) = (Vec::new(), HashMap::new());
    let (mut go, mut module) = (None, false);
    let mut block = None;
    for line in text.trim_start_matches('\u{feff}').lines() {
        let (words, comment) = words(line)?;
        let (verb, words) = match (&words[..], block) {
            ([], _) => continue,
            ([")"], Some(_)) => {
                block = None;
                continue;
            }
            ([_, "()"], None) | ([_, "(", ")"], None) => continue,
            ([verb, "("], None) => {
                block = Some(*verb);
                continue;
            }
            (words, Some(verb)) => (verb, words),
            ([verb, words @ ..], None) => (*verb, words),
        };
        match verb {
            "module" => module = true,
            "go" => go = words.first().and_then(|version| two(version)),
            "require" | "replace" => {
                directive(verb, words, comment, &mut needs, &mut replaced)
                    .ok_or_else(|| format!("`{}` is not a line Go reads", line.trim()))?;
            }
            "toolchain" | "godebug" | "exclude" | "retract" | "tool" | "ignore" => {}
            _ => return Err(format!("fastgate does not know its `{verb}`")),
        }
    }
    if !module || block.is_some() {
        return Err("it is not a whole go.mod".to_owned());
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
            ..Package::default()
        });
    }
    Ok(lock)
}

/// The words of a line and the comment after them. A word in quotes can hold spaces.
fn words(line: &str) -> Result<(Vec<&str>, &str), String> {
    let (mut words, mut rest) = (Vec::new(), line.trim());
    while let Some(first) = rest.chars().next() {
        if let Some(comment) = rest.strip_prefix("//") {
            return Ok((words, comment));
        }
        let long = if matches!(first, '"' | '`') {
            let inside = &rest[1..];
            let end = inside.find(first);
            let end = end.ok_or_else(|| format!("`{line}` ends inside a quote"))?;
            words.push(&inside[..end]);
            end + 2
        } else {
            let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
            // A comment needs no space before it.
            let end = rest[..end].find("//").unwrap_or(end);
            words.push(&rest[..end]);
            end
        };
        rest = rest[long..].trim_start();
    }
    Ok((words, ""))
}

type Module<'a> = (&'a str, &'a str);

fn directive<'a>(
    verb: &str,
    words: &[&'a str],
    comment: &str,
    needs: &mut Vec<(&'a str, &'a str, bool)>,
    replaced: &mut HashMap<Module<'a>, Module<'a>>,
) -> Option<()> {
    match (verb, words) {
        ("require", [name, version]) => {
            needs.push((name, version, !comment.trim_start().starts_with("indirect")));
        }
        // A folder has no version, and leaves nothing a list could name.
        ("replace", [name, "=>", to @ ..]) => {
            replaced.insert((name, ""), pair(to)?);
        }
        ("replace", [name, version, "=>", to @ ..]) => {
            replaced.insert((name, version), pair(to)?);
        }
        _ => return None,
    }
    Some(())
}

fn pair<'a>(to: &[&'a str]) -> Option<Module<'a>> {
    match to {
        [name, version] => Some((name, version)),
        [_folder] => Some(("", "")),
        _ => None,
    }
}

/// The first two numbers of a version such as `1.24.3` or `1.24rc1`.
fn two(version: &str) -> Option<(u32, u32)> {
    let (first, rest) = version.split_once('.').unwrap_or((version, "0"));
    let end = rest.find(|c: char| !c.is_ascii_digit());
    let second = &rest[..end.unwrap_or(rest.len())];
    Some((first.parse().ok()?, second.parse().ok()?))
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
    fn a_line_is_read_as_go_reads_it() {
        let lock = read(
            "\u{feff}module \"example.com/app\"\ngo 1.24rc1\nrequire `example.com/a` v1.0.0//indirect\n\
             require example.com/b v1.0.0\nrequire ()\nexclude ( )\nreplace example.com/b => \"../my dir\"\n",
        );
        let lock = lock.expect("reads");
        assert_eq!(lock.packages.len(), 1);
        assert_eq!(lock.packages[0].name, "example.com/a");
        assert_eq!((lock.packages[0].by.as_ref(), lock.elsewhere), (None, 1));
        for strange in [
            "",
            "garbage text",
            "module a\nrequire (\n",
            "module a\ngo 1.20\nrequire ( b v1.0.0 )\n",
            "module a\ngo 1.20\nrequire (\nb v1.0.0 )\n",
        ] {
            assert!(read(strange).is_err(), "{strange}");
        }
    }

    #[test]
    fn an_older_go_names_too_little() {
        assert!(read("module a\ngo 1.16\nrequire b v1.0.0\n").is_err());
        assert!(read("module a\nrequire b v1.0.0\n").is_err());
        assert_eq!(read("module a\n").expect("reads"), Lock::default());
    }
}
