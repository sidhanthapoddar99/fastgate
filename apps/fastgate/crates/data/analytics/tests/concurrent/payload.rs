//! A file a reader can check for wholeness: `FGT1`, the body length and an FNV-1a sum, then the body.

pub(crate) fn payload(writer: u32, round: u32) -> Vec<u8> {
    let len = 16_384 + (writer * 977 + round * 131) % 49_152;
    let mut x = u64::from(writer) << 32 | u64::from(round) | 1;
    let body: Vec<u8> = (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x.to_le_bytes()[0]
        })
        .collect();
    let mut out = b"FGT1".to_vec();
    out.extend_from_slice(&len.to_le_bytes());
    out.extend_from_slice(&fnv(&body).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// Whether `bytes` is one whole payload.
pub(crate) fn whole(bytes: &[u8]) -> bool {
    if bytes.len() < 16 || &bytes[..4] != b"FGT1" {
        return false;
    }
    let len = u32::from_le_bytes(bytes[4..8].try_into().unwrap_or_default());
    let sum = u64::from_le_bytes(bytes[8..16].try_into().unwrap_or_default());
    usize::try_from(len).is_ok_and(|l| bytes.len() == 16 + l) && fnv(&bytes[16..]) == sum
}
