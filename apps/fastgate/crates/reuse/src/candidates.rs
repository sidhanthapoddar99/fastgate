use fastgate_passes::{MAX_CANDIDATES, Segments};
use fastgate_tree::Digest;

/// Tries the checkout's last shape first, followed by the newest distinct shared shapes.
pub(crate) fn ordered(
    segments: &Segments<'_>,
    sealed: Option<Digest>,
    weak: &Digest,
) -> fastgate_diag::Result<impl Iterator<Item = Digest> + use<>> {
    let recent = segments.candidates(weak)?;
    Ok(sealed
        .into_iter()
        .chain(recent.into_iter().filter(move |tree| Some(*tree) != sealed))
        .take(MAX_CANDIDATES))
}
