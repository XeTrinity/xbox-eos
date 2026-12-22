//! The NAND header at offset 0.
//!
//! Field offsets marked (free60) are documented on the Free60 wiki; the
//! others are from tooling convention and get confirmed against real dumps.

use crate::image::NandImage;

#[derive(Debug, Clone)]
pub struct NandHeader {
    pub magic: u16,
    pub build: u16,
    pub qfe: u16,
    pub flags: u16,
    /// Offset of the first bootloader, CB (free60).
    pub cb_offset: u32,
    /// Offset of the first CF / system update area (free60).
    pub cf1_offset: u32,
    pub copyright: String,
    pub kv_length: u32,
    pub sysupdate_offset: u32,
    pub patch_slots: u16,
    pub kv_version: u16,
    /// Keyvault offset (free60).
    pub kv_offset: u32,
    pub patch_slot_size: u32,
    pub smc_config_offset: u32,
    /// SMC length and offset (free60).
    pub smc_length: u32,
    pub smc_offset: u32,
}

impl NandHeader {
    pub fn parse(img: &NandImage) -> Result<Self, String> {
        if img.data.len() < 0x200 {
            return Err("image too small for a header".into());
        }
        let copyright: String = img.data[0x10..0x50]
            .iter()
            .take_while(|&&b| b != 0)
            .map(|&b| if b.is_ascii_graphic() || b == b' ' { b as char } else { '?' })
            .collect();
        Ok(NandHeader {
            magic: img.u16_at(0x0),
            build: img.u16_at(0x2),
            qfe: img.u16_at(0x4),
            flags: img.u16_at(0x6),
            cb_offset: img.u32_at(0x8),
            cf1_offset: img.u32_at(0xC),
            copyright,
            kv_length: img.u32_at(0x60),
            sysupdate_offset: img.u32_at(0x64),
            patch_slots: img.u16_at(0x68),
            kv_version: img.u16_at(0x6A),
            kv_offset: img.u32_at(0x6C),
            patch_slot_size: img.u32_at(0x70),
            smc_config_offset: img.u32_at(0x74),
            smc_length: img.u32_at(0x78),
            smc_offset: img.u32_at(0x7C),
        })
    }

    pub fn is_devkit(&self) -> bool {
        self.magic >> 8 == 0x0F
    }
}
