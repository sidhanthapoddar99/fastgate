//! Fixed-width little-endian fields read out of a byte slice. Every reader checks its bounds and
//! returns `None` past the end, so no offset in a file can make the crate panic.

/// The `N` bytes at `at`, or `None` when they run past the end.
pub(crate) fn array<const N: usize>(bytes: &[u8], at: usize) -> Option<&[u8; N]> {
    let end = at.checked_add(N)?;
    bytes.get(at..end)?.try_into().ok()
}

pub(crate) fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    array::<2>(bytes, at).map(|b| u16::from_le_bytes(*b))
}

pub(crate) fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    array::<4>(bytes, at).map(|b| u32::from_le_bytes(*b))
}

pub(crate) fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    array::<8>(bytes, at).map(|b| u64::from_le_bytes(*b))
}

/// The `index`-th element of `width` bytes in `column`, or `None` past the end.
pub(crate) fn element(column: &[u8], width: usize, index: u32) -> Option<&[u8]> {
    let start = (index as usize).checked_mul(width)?;
    column.get(start..start.checked_add(width)?)
}
