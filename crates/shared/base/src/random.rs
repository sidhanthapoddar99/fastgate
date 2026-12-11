//! Fresh random UUIDs, for names and identities no other process can pick.

use std::io;

/// Where [`uuid`] reads from, for error messages.
#[cfg(target_os = "linux")]
pub const SOURCE: &str = "/proc/sys/kernel/random/uuid";
/// Where [`uuid`] reads from, for error messages.
#[cfg(not(target_os = "linux"))]
pub const SOURCE: &str = "the system's random source";

/// A fresh random version-4 UUID as 36 lowercase characters. Linux gives one through `/proc`;
/// elsewhere it is made from 16 bytes of the system's random source.
pub fn uuid() -> io::Result<String> {
    #[cfg(target_os = "linux")]
    {
        Ok(std::fs::read_to_string(SOURCE)?.trim().to_owned())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let mut bytes = [0u8; 16];
        getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
        Ok(format_v4(bytes))
    }
}

/// The text of a version-4 UUID made from `bytes`, with its version and variant bits set.
#[cfg_attr(target_os = "linux", allow(dead_code))]
fn format_v4(mut bytes: [u8; 16]) -> String {
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_made_uuid_has_the_version_4_shape() {
        let text = format_v4([0xff; 16]);
        assert_eq!(text, "ffffffff-ffff-4fff-bfff-ffffffffffff");
        let fresh = uuid().expect("a uuid");
        assert_eq!(fresh.len(), 36);
        assert!(fresh.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'));
        assert_ne!(fresh, uuid().expect("another"));
    }
}
