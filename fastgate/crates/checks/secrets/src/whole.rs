//! A pattern can match a label, filler, a public certificate or just part of a checksum.

const BASE: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn decode(text: &str) -> Option<Vec<u8>> {
    let raw = text.trim_end_matches('=');
    let mut out = Vec::with_capacity(raw.len() * 3 / 4);
    let mut buffer = 0u16;
    for (i, c) in raw.char_indices() {
        buffer = (buffer << 6) | BASE.find(c)? as u16;
        // Four digits give a byte after the second, third and fourth.
        if !i.is_multiple_of(4) {
            out.push((buffer >> (6 - 2 * (i % 4))) as u8);
        }
    }
    (raw.len() % 4 != 1).then_some(out)
}

fn private(body: &str) -> bool {
    let (mut encoded, mut code, mut headed) = (String::new(), false, false);
    let letters = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).count();
    for line in body.lines().map(str::trim_start) {
        let line = line.split(" //").next().unwrap_or_default();
        if line.find(": ").is_some_and(|i| i < 16) || line.starts_with('=') {
            headed |= line.contains(": ");
            continue;
        }
        let parts = line.split(|c: char| !BASE.contains(c) && !" =".contains(c));
        let run = parts.max_by_key(|s| s.len()).unwrap_or_default();
        code |= letters(line) > letters(run) + 2;
        // A byte-string prefix can stand alone just before the closing marker.
        let piece = |s: &&str| letters(s) > 0 && (run.len() > 2 || run == line);
        encoded.extend(run.split(' ').filter(piece));
    }
    let data = decode(&encoded).unwrap_or_default();
    let [first, second, rest @ ..] = data.as_slice() else {
        return false;
    };
    // DER names its own length, so it proves a key whatever stands around the lines.
    let long = usize::from(*second).saturating_sub(128);
    let (size, rest) = rest.split_at(long.min(rest.len()));
    let size = size.iter().fold(0, |a, &b| a << 8 | usize::from(b));
    let der = *first == 0x30 && rest.len() == if long == 0 { (*second).into() } else { size };
    data.len() >= 32 && (der || !code && (headed || *first != 0x30))
}

fn word(s: &str) -> bool {
    let upper = s.bytes().all(|b| b.is_ascii_uppercase());
    let lower = s.bytes().skip(1).all(|b| b.is_ascii_lowercase());
    s.len() <= 3 || s.len() <= 14 && s.as_bytes()[0].is_ascii_alphabetic() && (upper || lower)
}

fn key(text: &str, deep: bool) -> bool {
    if text.contains("-----BEGIN ") {
        let escapes = ["\\n", "\\r", "\\t", "\\/", "\\u002B"];
        let pairs = escapes.into_iter().zip(["\n", "\n", "\n", "/", "+"]);
        let pem = pairs.fold(text.to_owned(), |s, (from, to)| s.replace(from, to));
        return pem.split("-----BEGIN ").skip(1).any(|block| {
            let mut parts = block.split("-----");
            let kind = parts.next().unwrap_or_default();
            kind.contains("PRIVATE KEY") && parts.next().is_some_and(private)
        });
    }
    let printable = |c: char| !c.is_control() || matches!(c, '\n' | '\r' | '\t');
    let runs = text.split(|c: char| !BASE.contains(c) && !"=_-".contains(c));
    runs.filter(|s| s.len() >= 8).any(|run| {
        // In name=value the name is outside the encoded text.
        let payload = run.trim_end_matches('=').rsplit('=').next().unwrap_or(run);
        if deep
            && let Some(decoded) = decode(payload).and_then(|d| String::from_utf8(d).ok())
            && decoded.chars().all(printable)
        {
            return key(&decoded, false);
        }
        let mixed = run.contains(|c: char| c.is_ascii_uppercase())
            && run.contains(|c: char| c.is_ascii_lowercase())
            && run.contains(|c: char| c.is_ascii_digit());
        let words = run.split(|c: char| !c.is_ascii_alphanumeric()).all(word);
        // In a random text no character fills more than half.
        let filler = BASE.chars().any(|c| 2 * run.matches(c).count() > run.len());
        !words && !filler && (mixed || run.len() >= 16)
    })
}

fn fragment(before: &str, value: &str, after: &str) -> bool {
    let boundary = |c: char| !BASE.contains(c);
    let left = before.rsplit(boundary).next().unwrap_or_default();
    let right = after.split(boundary).next().unwrap_or_default();
    let n = left.len() + value.len() + right.len();
    // Shorter checksums are as long as a key with a bit of a path.
    let checksum = n % 4 != 1 && [32, 48, 64].contains(&(n * 3 / 4));
    n > value.len() && checksum && !value.contains(boundary)
}

pub(super) fn possible(value: &str, context: &str) -> bool {
    let good = value.is_empty() || key(value, true);
    let Some((before, after)) = context.split_once(value) else {
        return good;
    };
    let raw = value.trim_end_matches('=');
    if good {
        return raw.is_empty() || !fragment(before, raw, after);
    }
    let depth = |s: &str| s.len() - s.trim_start().len();
    let line = before.rsplit('\n').next().unwrap_or_default();
    let inside = |s: &&str| depth(s) >= depth(line) && s.trim() != "---";
    let following = after.lines().skip(1).take(40);
    // An entry starts its line, so the user of a curl call is none.
    !line.contains(char::is_alphanumeric)
        && raw.lines().next().is_some_and(|s| s.contains([':', '=']))
        && following
            .take_while(|s| s.trim().is_empty() || inside(s))
            .filter(|s| depth(s) == depth(line))
            .any(|s| s.split_once([':', '=']).is_some_and(|(_, v)| key(v, true)))
}
