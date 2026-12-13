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

/// The 32 bytes that 64 hex digits write, or `None` for any other text.
pub fn decode32(text: &str) -> Option<[u8; 32]> {
    let mut digits = text.chars().map(|digit| digit.to_digit(16));
    let mut out = [0; 32];
    for byte in &mut out {
        let (high, low) = (digits.next()??, digits.next()??);
        *byte = u8::try_from(high << 4 | low).ok()?;
    }
    digits.next().is_none().then_some(out)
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
    fn thirty_two_bytes_come_back_and_nothing_else_decodes() {
        let bytes: [u8; 32] = std::array::from_fn(|at| at as u8 * 7);
        let text = encode(bytes);
        assert_eq!(decode32(&text), Some(bytes));
        for wrong in ["", &text[1..], &format!("{text}0"), &text.replace('0', "g")] {
            assert_eq!(decode32(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn push_appends() {
        let mut out = "ab/".to_owned();
        push(&mut out, [0x0f, 0xa0]);
        assert_eq!(out, "ab/0fa0");
    }
}
