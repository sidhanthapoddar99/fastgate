//! Delimiters in quoted filenames, fd annotations and decoded structs are data.

pub(crate) fn split(args: &str) -> Option<Vec<&str>> {
    let mut fields = Vec::new();
    let mut start = 0;
    let mut stack = Vec::new();
    let mut quoted = false;
    let mut escaped = false;
    for (i, c) in args.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if c == '\\' {
            escaped = true;
            continue;
        }
        if stack.last() == Some(&'>') {
            if c == '<' {
                stack.push('>');
            } else if c == '>' {
                stack.pop();
            } else if c == '[' && protocol_detail(&args[..i]) {
                stack.push(']');
            }
            continue;
        }
        if c == '"' {
            quoted = !quoted;
        } else if !quoted && c == ',' && stack.is_empty() {
            fields.push(args[start..i].trim());
            start = i + 1;
        } else if !quoted {
            delimiter(&mut stack, c)?;
        }
    }
    if quoted || escaped || !stack.is_empty() {
        return None;
    }
    fields.push(args[start..].trim());
    Some(fields)
}

// strace prints socket data as PROTO:[local->peer,"path"]. It quotes the
// socket path, and the peer separator is inside the protocol's square brackets.
fn protocol_detail(prefix: &str) -> bool {
    prefix
        .rsplit_once('<')
        .and_then(|(_, kind)| kind.strip_suffix(':'))
        .is_some_and(|kind| {
            kind.starts_with(|c: char| c.is_ascii_alphabetic())
                && kind
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_/".contains(&c))
        })
}

fn delimiter(stack: &mut Vec<char>, c: char) -> Option<()> {
    match c {
        '(' => stack.push(')'),
        '[' => stack.push(']'),
        '{' => stack.push('}'),
        '<' => stack.push('>'),
        ')' | ']' | '}' if stack.pop() != Some(c) => return None,
        _ => {}
    }
    Some(())
}

pub(super) fn annotation(fd: &str) -> Option<&str> {
    let (_, path) = fd.trim().split_once('<')?;
    let path = path.strip_suffix('>')?;
    let path = path.split_once('<').map_or(path, |(path, _)| path);
    path.starts_with('/').then_some(path)
}

/// The character device number in a descriptor such as `3</dev/null<char 1:3>>`, which strace
/// prints in decimal after the path. `None` for any other descriptor, a block device included.
pub(super) fn char_device(fd: &str) -> Option<(u32, u32)> {
    let (_, label) = fd.trim().split_once('<')?;
    let (_, device) = label.strip_suffix('>')?.split_once('<')?;
    let (major, minor) = device
        .strip_suffix('>')?
        .strip_prefix("char ")?
        .split_once(':')?;
    Some((major.parse().ok()?, minor.parse().ok()?))
}

pub(super) fn quoted(field: &str) -> Option<String> {
    decode(field.strip_prefix('"')?.strip_suffix('"')?)
}

pub(super) fn decode(field: &str) -> Option<String> {
    let mut bytes = field.bytes().peekable();
    let mut path = Vec::with_capacity(field.len());
    while let Some(c) = bytes.next() {
        path.push(if c == b'\\' { escape(&mut bytes)? } else { c });
    }
    if path.contains(&0) {
        return None;
    }
    String::from_utf8(path).ok()
}

fn escape(bytes: &mut std::iter::Peekable<std::str::Bytes<'_>>) -> Option<u8> {
    let c = bytes.next()?;
    Some(match c {
        b'\\' | b'"' => c,
        b'n' => b'\n',
        b'r' => b'\r',
        b't' => b'\t',
        b'v' => 11,
        b'f' => 12,
        b'b' => 8,
        b'a' => 7,
        b'x' => {
            let hi = char::from(bytes.next()?).to_digit(16)?;
            let lo = char::from(bytes.next()?).to_digit(16)?;
            u8::try_from(hi * 16 + lo).ok()?
        }
        b'0'..=b'7' => octal(c - b'0', bytes)?,
        _ => return None,
    })
}

fn octal(first: u8, bytes: &mut std::iter::Peekable<std::str::Bytes<'_>>) -> Option<u8> {
    let mut value = first;
    for _ in 0..2 {
        let Some(d @ b'0'..=b'7') = bytes.peek().copied() else {
            break;
        };
        bytes.next();
        value = value.checked_mul(8)?.checked_add(d - b'0')?;
    }
    Some(value)
}
