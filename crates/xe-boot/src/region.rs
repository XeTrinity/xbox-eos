//! The regions a console with our own kernel can be made for.
//!
//! Hong Kong and the rest of Asia are missing because sources contradict each
//! other about their number, and China because it is not known whether consoles
//! were made for it.

use serde::de::{IntoDeserializer, value::Error};
use serde::{Deserialize, Serialize};
use xe_kernel::region;

/// Why `--region` is refused.
pub const NEEDS_UPDATE: &str =
    "--region is only for a console that starts from Microsoft's update (--update). One with your own NAND files keeps its region.";

/// `north-america` and so on in the settings and on the command line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Region {
    #[default]
    NorthAmerica,
    Europe,
    /// And New Zealand.
    Australia,
    Japan,
    Korea,
}

impl Region {
    /// What the factory puts into such a console. Those for Europe, Australia
    /// and Korea are from logs of real consoles that their owners published,
    /// made by xeBuild. There is none of a Japanese one. The Xenia project
    /// (`xam_locale.cc`) and abgx360 have its number for games; it plays DVDs of
    /// region 2, and NTSC-J is the name of Japan's television standard. With the
    /// numbers for games, the initial setup in Microsoft's update offers the
    /// United Kingdom, Australia, Japan and Korea first (observed).
    pub fn settings(self) -> region::Region {
        const NTSC_J: u32 = 0x200;
        const PAL: u32 = 0x300;
        let (games, television, dvd) = match self {
            Region::NorthAmerica => return region::Region::NORTH_AMERICA,
            Region::Europe => (0x02FE, PAL, 2),
            Region::Australia => (0x0201, PAL, 4),
            Region::Japan => (0x0101, NTSC_J, 2),
            Region::Korea => (0x01FC, NTSC_J, 3),
        };
        region::Region { games, television, dvd }
    }
}

impl std::str::FromStr for Region {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        Region::deserialize(s.into_deserializer()).map_err(|e: Error| format!("no such region: {e}"))
    }
}
