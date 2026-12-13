//! The nearest entry of the 256-colour table, for terminals without 24-bit colour.

/// The steps of the 6 by 6 by 6 cube.
const STEPS: [u8; 6] = [0, 95, 135, 175, 215, 255];

/// The nearest of the cube and the grey ramp together, because a dark tint is far from the cube's
/// first step and close to a grey.
pub(super) fn nearest((r, g, b): (u8, u8, u8)) -> u8 {
    let far = |x: (u8, u8, u8)| {
        let d = |a: u8, b: u8| u32::from(a.abs_diff(b)).pow(2);
        d(r, x.0) + d(g, x.1) + d(b, x.2)
    };
    let step = |v: u8| {
        (0u8..6)
            .min_by_key(|i| STEPS[usize::from(*i)].abs_diff(v))
            .unwrap_or(0)
    };
    let (cr, cg, cb) = (step(r), step(g), step(b));
    let at = |i: u8| STEPS[usize::from(i)];
    let cube = (16 + 36 * cr + 6 * cg + cb, far((at(cr), at(cg), at(cb))));
    let grey = (0u8..24)
        .map(|i| (232 + i, far((8 + 10 * i, 8 + 10 * i, 8 + 10 * i))))
        .min_by_key(|(_, far)| *far)
        .unwrap_or(cube);
    if grey.1 < cube.1 { grey.0 } else { cube.0 }
}

#[cfg(test)]
mod tests {
    use super::nearest;

    #[test]
    fn a_dark_tint_is_a_grey_and_never_pure_navy() {
        for tint in [(34, 39, 54), (26, 40, 66), (26, 44, 41)] {
            assert!((234..=237).contains(&nearest(tint)), "{tint:?}");
        }
    }

    #[test]
    fn plain_colours_are_themselves() {
        assert_eq!(nearest((0, 0, 0)), 16);
        assert_eq!(nearest((255, 0, 0)), 196);
        assert_eq!(nearest((255, 255, 255)), 231);
        assert_eq!(nearest((128, 128, 128)), 244);
    }
}
