//! The app and its DirectML worker must agree on the pack, CLI name and VRAM budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Model {
    AniSora,
    Wan13B,
}

impl Model {
    pub fn id(self) -> &'static str {
        match self {
            Self::AniSora => "anisora",
            Self::Wan13B => "wan13b",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::AniSora => "AniSora",
            Self::Wan13B => "Wan 1.3B",
        }
    }

    pub fn directory(self) -> &'static str {
        match self {
            Self::AniSora => "ai-pack-anisora",
            Self::Wan13B => "ai-pack-wan13b",
        }
    }

    /// Decimal GB free beside other processes. The Wan stack peaked at
    /// ~5.7 GiB (6.1 GB) in the benchmark. Leave room for driver allocations.
    pub fn free_gb(self) -> f64 {
        match self {
            Self::AniSora => 12.0,
            Self::Wan13B => 7.0,
        }
    }

    /// A 12 GB card (Windows shows a little less than its 12.9 decimal GB; 11 GB cards end at
    /// 11.8). AniSora fits there only with the fast files, see SMALL_FREE_GB in anisora.rs.
    pub fn small_card(self, card_gb: f64) -> bool {
        self == Self::AniSora && (12.0..self.free_gb() + 1.).contains(&card_gb)
    }
}
