//! Lowercase hex, two digits per byte, as digests and opaque names are written.

const DIGITS: &[u8; 16] = b"0123456789abcdef";

/// `bytes` as lowercase hex.
pub fn encode(bytes: impl AsRef<[u8]>) -> String {
    let mut out = String::with_capacity(bytes.as_ref().len() * 2);
    push(&mut out, bytes);
    out
}

/// Appends `bytes` to `out` as lowercase hex.
pub fn push(out: &mut String, bytes: impl AsRef<[u8]>) {
    for byte in bytes.as_ref() {
        out.push(char::from(DIGITS[usize::from(byte >> 4)]));
        out.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_byte_matches_the_formatter() {
        let all: Vec<u8> = (0..=u8::MAX).collect();
        let expected: String = all.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(encode(&all), expected);
        assert_eq!(encode([]), "");
    }

    #[test]
    fn push_appends() {
        let mut out = "ab/".to_owned();
        push(&mut out, [0x0f, 0xa0]);
        assert_eq!(out, "ab/0fa0");
    }
}
