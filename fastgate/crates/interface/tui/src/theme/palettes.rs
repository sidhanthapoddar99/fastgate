//! The colours themselves. Each colour added for the full-screen view has its entry of the
//! 256-colour table beside it, chosen by eye where the nearest one would meet a neighbour.

pub(super) type Rgb = (u8, u8, u8);

/// A colour, and the entry that stands for it without 24-bit colour.
#[derive(Debug, Clone, Copy)]
pub(super) struct Shade(pub(super) Rgb, pub(super) u8);

pub(super) struct Palette {
    pub(super) bg: Rgb,
    /// Behind the selected row.
    pub(super) raised: Shade,
    /// Inside a box and the side menu: a step above the ground, or the ground itself in the
    /// pure black themes, where only the edges part the boxes.
    pub(super) panel: Shade,
    /// The edge of a box, and the empty part of a thin bar.
    pub(super) border: Shade,
    pub(super) text: Rgb,
    pub(super) dim: Rgb,
    pub(super) faint: Rgb,
    pub(super) accent: Rgb,
    pub(super) ok: Rgb,
    pub(super) warn: Rgb,
    pub(super) bad: Rgb,
    pub(super) info: Rgb,
    /// One-value bars and charts: never good or bad.
    pub(super) measure: Shade,
    /// Waited, got ready, built, tested, finished up: one hue, far from the accent and the signs.
    pub(super) phases: [Shade; 5],
}

pub(super) const VIOLET: Palette = Palette {
    bg: (14, 16, 22),
    raised: Shade((34, 39, 54), 235),
    panel: Shade((19, 22, 30), 234),
    border: Shade((44, 50, 68), 237),
    text: (214, 218, 228),
    dim: (139, 147, 167),
    faint: (84, 92, 112),
    accent: (167, 139, 250),
    ok: (107, 207, 142),
    warn: (229, 192, 123),
    bad: (240, 113, 120),
    info: (97, 175, 239),
    measure: Shade((142, 133, 176), 103),
    phases: [
        Shade((134, 149, 156), 246),
        Shade((191, 229, 245), 253),
        Shade((18, 174, 219), 38),
        Shade((140, 215, 244), 117),
        Shade((156, 197, 214), 250),
    ],
};

pub(super) const BLUE: Palette = Palette {
    bg: (10, 15, 26),
    raised: Shade((26, 40, 66), 235),
    panel: Shade((14, 21, 36), 234),
    border: Shade((36, 54, 86), 237),
    text: (212, 222, 238),
    dim: (134, 152, 182),
    faint: (78, 96, 128),
    accent: (96, 165, 250),
    ok: (110, 207, 151),
    warn: (229, 192, 123),
    bad: (240, 113, 120),
    info: (125, 211, 252),
    measure: Shade((113, 142, 179), 67),
    phases: [
        Shade((151, 143, 154), 246),
        Shade((235, 213, 242), 189),
        Shade((192, 131, 211), 140),
        Shade((226, 186, 239), 182),
        // The nearest entry is the one tested already has.
        Shade((204, 180, 211), 250),
    ],
};

pub(super) const GREEN: Palette = Palette {
    bg: (10, 18, 17),
    raised: Shade((26, 44, 41), 235),
    panel: Shade((14, 24, 23), 233),
    border: Shade((38, 60, 56), 236),
    text: (212, 226, 221),
    dim: (134, 160, 152),
    faint: (80, 104, 98),
    accent: (64, 208, 200),
    ok: (134, 214, 110),
    warn: (229, 192, 123),
    bad: (240, 113, 120),
    info: (103, 190, 232),
    measure: Shade((104, 153, 128), 66),
    phases: [
        Shade((143, 145, 159), 246),
        Shade((215, 219, 252), 189),
        Shade((143, 148, 237), 104),
        Shade((191, 197, 255), 153),
        Shade((183, 187, 222), 146),
    ],
};

pub(super) const DARK: Palette = Palette {
    bg: (0, 0, 0),
    raised: Shade((36, 36, 36), 235),
    panel: Shade((8, 8, 8), 232),
    border: Shade((52, 52, 52), 236),
    text: (222, 222, 222),
    dim: (150, 150, 150),
    faint: (96, 96, 96),
    accent: (240, 178, 76),
    ok: (107, 207, 142),
    warn: (250, 226, 110),
    bad: (240, 113, 120),
    info: (97, 175, 239),
    measure: Shade((163, 135, 95), 137),
    phases: [
        Shade((136, 148, 158), 246),
        Shade((198, 226, 251), 189),
        Shade((79, 166, 233), 39),
        Shade((156, 209, 255), 117),
        Shade((164, 194, 220), 250),
    ],
};

/// No hue at all: what needs attention is brighter.
pub(super) const GREY: Palette = Palette {
    bg: (16, 16, 16),
    raised: Shade((48, 48, 48), 236),
    panel: Shade((22, 22, 22), 233),
    border: Shade((64, 64, 64), 238),
    text: (220, 220, 220),
    dim: (150, 150, 150),
    faint: (98, 98, 98),
    accent: (255, 255, 255),
    ok: (140, 140, 140),
    warn: (196, 196, 196),
    bad: (255, 255, 255),
    info: (176, 176, 176),
    measure: Shade((150, 150, 150), 246),
    phases: [
        Shade((146, 146, 146), 246),
        Shade((230, 230, 230), 254),
        Shade((150, 150, 150), 246),
        Shade((228, 228, 228), 254),
        Shade((160, 160, 160), 247),
    ],
};

/// Silver on pure black: the brightest words need attention, and the signs keep their hue.
pub(super) const ONYX: Palette = Palette {
    bg: (0, 0, 0),
    raised: Shade((38, 38, 38), 235),
    panel: Shade((0, 0, 0), 16),
    border: Shade((76, 76, 76), 239),
    text: (228, 228, 228),
    dim: (160, 160, 160),
    faint: (100, 100, 100),
    accent: (255, 255, 255),
    ok: (110, 230, 190),
    warn: (236, 200, 80),
    bad: (240, 90, 80),
    info: (120, 176, 232),
    measure: Shade((150, 160, 176), 247),
    phases: [
        Shade((150, 146, 170), 247),
        Shade((222, 214, 250), 189),
        Shade((150, 130, 240), 105),
        Shade((196, 184, 255), 183),
        Shade((176, 170, 214), 146),
    ],
};

/// Cyan on pure black.
pub(super) const ABYSS: Palette = Palette {
    bg: (0, 0, 0),
    raised: Shade((18, 34, 50), 235),
    panel: Shade((0, 0, 0), 16),
    border: Shade((40, 72, 100), 238),
    text: (214, 228, 242),
    dim: (140, 162, 186),
    faint: (84, 102, 124),
    accent: (64, 220, 255),
    ok: (150, 232, 150),
    warn: (240, 204, 96),
    bad: (255, 104, 120),
    info: (120, 150, 255),
    measure: Shade((96, 150, 200), 68),
    phases: [
        Shade((156, 146, 160), 247),
        Shade((236, 214, 244), 225),
        Shade((196, 128, 224), 176),
        Shade((226, 184, 242), 183),
        Shade((204, 180, 214), 182),
    ],
};

/// Orange on pure black.
pub(super) const EMBER: Palette = Palette {
    bg: (0, 0, 0),
    raised: Shade((46, 34, 26), 235),
    panel: Shade((0, 0, 0), 16),
    border: Shade((96, 72, 54), 239),
    text: (238, 228, 216),
    dim: (172, 156, 140),
    faint: (112, 100, 88),
    accent: (255, 150, 64),
    ok: (90, 224, 200),
    warn: (246, 214, 92),
    bad: (230, 80, 100),
    info: (120, 184, 236),
    measure: Shade((196, 150, 110), 173),
    phases: [
        Shade((140, 150, 162), 246),
        Shade((204, 228, 252), 189),
        Shade((80, 164, 236), 75),
        Shade((160, 206, 255), 153),
        Shade((166, 192, 218), 146),
    ],
};
