//! The variables that a command of a service gives later commands and the tests.
use super::Env;

/// What stands in `bytes`, one `NAME=value` in each line. The last line of a name counts.
pub(super) fn read(bytes: &[u8]) -> Result<Env, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "`$FASTGATE_ENV` holds no text")?;
    let mut env = Env::new();
    for line in text.lines().filter(|line| !line.is_empty()) {
        let (name, value) = line
            .split_once('=')
            .ok_or_else(|| format!("`{line}` in `$FASTGATE_ENV` is no NAME=value"))?;
        if !fastgate_base::env::resource_output_name(name) || value.contains(['\0', '\r']) {
            return Err(format!(
                "`{name}` in `$FASTGATE_ENV` cannot be set for a test"
            ));
        }
        env.insert(name.into(), value.into());
    }
    Ok(env)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_gives_the_tests_plain_values_under_names_of_their_own() {
        let env = read(b"FILE=/a/b\nQUERY=x=y\n\nEMPTY=\nFILE=/c\n").unwrap();
        let found: Vec<_> = env
            .iter()
            .map(|(name, value)| (&**name, &**value))
            .collect();
        assert_eq!(found, [("EMPTY", ""), ("FILE", "/c"), ("QUERY", "x=y")]);
        for text in [
            &b"PATH=override"[..],
            b"FASTGATE_ID=other",
            b"malformed",
            b"FILE=one\0two",
            b"FILE=one\rtwo",
            b"FILE=\xff",
        ] {
            let said = String::from_utf8_lossy(text);
            assert!(read(text).is_err(), "{said}");
        }
    }
}
