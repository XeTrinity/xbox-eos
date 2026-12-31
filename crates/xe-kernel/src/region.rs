//! Where a console was sold, as its kernel tells it to programs.

/// The three settings that a factory gives a console for its region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Region {
    /// Which games start: the number of a byte in [`Xex::regions`], and the bits
    /// of that byte that count.
    ///
    /// [`Xex::regions`]: crate::xex::Xex::regions
    pub games: u16,
    /// The television standard: 0x100 for NTSC-M, 0x200 for NTSC-J and 0x300
    /// for PAL.
    pub television: u32,
    pub dvd: u32,
}

xe_state::state!(Region { games, television, dvd });

impl Default for Region {
    fn default() -> Self {
        Region::NORTH_AMERICA
    }
}

impl Region {
    /// As consoles for North America have it (observed).
    pub const NORTH_AMERICA: Region = Region { games: 0xFF, television: 0x100, dvd: 1 };

    /// Whether a title that is made for the regions `allowed` starts (observed
    /// with a real kernel, whose region was changed in memory).
    pub(crate) fn starts(self, allowed: u32) -> bool {
        let [byte, bits] = self.games.to_be_bytes();
        allowed.checked_shr(8 * byte as u32).unwrap_or(0) & bits as u32 != 0
    }

    /// The television standard as the picture's description has it (observed).
    pub(crate) fn standard(self) -> u32 {
        self.television >> 8
    }
}
