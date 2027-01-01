//! Raw NAND images: spare-area detection, EDC checks, and the logical
//! (spare-stripped) view everything else reads from.

use xe_crypto::sha1;

pub const PAGE: usize = 0x200;
pub const SPARE: usize = 0x10;
pub const RAW_PAGE: usize = PAGE + SPARE;

const EMMC_SYSTEM: usize = 48 << 20;
pub(crate) const EMMC_TABLES: [usize; 2] = [0x2FE_8000, 0x2FE_C000];
/// Where one of its tables has the first block number.
const EMMC_BLOCKS: usize = 0x1C;

/// How the 16 spare bytes of each page are laid out. Differs by flash
/// controller and chip generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpareLayout {
    /// 16 MB parts on either controller: block id in bytes 0-1, 0x4000 blocks.
    SmallBlock,
    /// 64 MB parts on the original controller: block id in bytes 1-2, 0x4000 blocks.
    BigOnSmall,
    /// 256/512 MB parts on the newer controller: block id in bytes 1-2, 0x20000 blocks.
    BigBlock,
}

impl SpareLayout {
    pub fn block_size(self) -> usize {
        match self {
            SpareLayout::SmallBlock | SpareLayout::BigOnSmall => 0x4000,
            SpareLayout::BigBlock => 0x20000,
        }
    }

    /// Logical block id recorded in a page's spare bytes.
    pub fn block_id(self, s: &[u8]) -> u16 {
        match self {
            SpareLayout::SmallBlock => (((s[1] & 0xF) as u16) << 8) | s[0] as u16,
            SpareLayout::BigOnSmall | SpareLayout::BigBlock => (((s[2] & 0xF) as u16) << 8) | s[1] as u16,
        }
    }

    /// The spare bytes of a page in a block with part of a file, or of a program
    /// that starts the console, without the EDC.
    fn plain(self, block: u16) -> [u8; SPARE] {
        let mut s = [0; SPARE];
        let (id, good) = match self {
            SpareLayout::SmallBlock => (0, 5),
            SpareLayout::BigOnSmall => (1, 5),
            SpareLayout::BigBlock => (1, 0),
        };
        s[id..id + 2].copy_from_slice(&block.to_le_bytes());
        s[good] = 0xFF;
        s
    }

    /// The bad-block marker byte (0xFF means good).
    pub fn bad_block_byte(self, s: &[u8]) -> u8 {
        match self {
            SpareLayout::SmallBlock | SpareLayout::BigOnSmall => s[5],
            SpareLayout::BigBlock => s[0],
        }
    }

    /// Filesystem block type (low 6 bits of byte 0xC).
    pub fn fs_block_type(self, s: &[u8]) -> u8 {
        s[0xC] & 0x3F
    }
}

/// Compute the 360 NAND EDC for one page (512 data bytes plus the first
/// 12.75 bytes of its spare). Returns the four check bytes as they appear
/// in spare[0xC] (top two bits), spare[0xD], spare[0xE], spare[0xF].
pub fn edc(data: &[u8], spare: &[u8]) -> [u8; 4] {
    debug_assert_eq!(data.len(), PAGE);
    let word = |i: usize| -> u32 {
        let (src, off) = if i < 128 { (data, i * 4) } else { (spare, (i - 128) * 4) };
        u32::from_le_bytes(src[off..off + 4].try_into().unwrap())
    };
    let mut val: u32 = 0;
    let mut v: u32 = 0;
    for i in 0..0x1066usize {
        if i % 32 == 0 {
            v = !word(i / 32);
        }
        val ^= v & 1;
        v >>= 1;
        if val & 1 != 0 {
            val ^= 0x0695_4559;
        }
        val >>= 1;
    }
    val = !val;
    [((val << 6) & 0xC0) as u8, (val >> 2) as u8, (val >> 10) as u8, (val >> 18) as u8]
}

/// Write a correct EDC into `spare` for `data`.
pub fn fix_edc(data: &[u8], spare: &mut [u8]) {
    let e = edc(data, spare);
    spare[0xC] = (spare[0xC] & 0x3F) | e[0];
    spare[0xD] = e[1];
    spare[0xE] = e[2];
    spare[0xF] = e[3];
}

pub fn edc_ok(data: &[u8], spare: &[u8]) -> bool {
    let e = edc(data, spare);
    spare[0xC] & 0xC0 == e[0] && spare[0xD] == e[1] && spare[0xE] == e[2] && spare[0xF] == e[3]
}

/// Results of scanning every page's EDC.
#[derive(Debug, Clone, Default)]
pub struct EdcReport {
    pub good: usize,
    pub erased: usize,
    /// Indices of pages whose EDC did not match.
    pub bad_pages: Vec<usize>,
}

/// A loaded NAND image.
#[derive(Clone)]
pub struct NandImage {
    /// Logical contents with spare data removed.
    pub data: Vec<u8>,
    /// Spare bytes per page, if the dump had them.
    pub spare: Option<Vec<[u8; SPARE]>>,
    pub layout: Option<SpareLayout>,
    pub raw_len: usize,
}

impl NandImage {
    pub fn from_bytes(raw: Vec<u8>) -> Result<Self, String> {
        let raw_len = raw.len();
        if raw_len < 0x10000 {
            return Err(format!("{raw_len} bytes is too small to be a NAND image"));
        }
        if !matches!(raw[0], 0xFF | 0x0F) || raw[1] != 0x4F {
            return Err(format!("first bytes are {:02X} {:02X}; a 360 NAND starts with FF 4F (retail) or 0F 4F (devkit)", raw[0], raw[1]));
        }
        // Spare present if the size is a whole number of 528-byte pages and
        // the first pages' EDCs check out.
        let with_spare = raw_len % RAW_PAGE == 0 && {
            let n = (raw_len / RAW_PAGE).min(64);
            let ok = (0..n)
                .filter(|&p| {
                    let o = p * RAW_PAGE;
                    edc_ok(&raw[o..o + PAGE], &raw[o + PAGE..o + RAW_PAGE])
                })
                .count();
            ok * 2 > n
        };
        if !with_spare {
            return Ok(NandImage { data: raw, spare: None, layout: None, raw_len });
        }
        let pages = raw_len / RAW_PAGE;
        let mut data = Vec::with_capacity(pages * PAGE);
        let mut spare = Vec::with_capacity(pages);
        for p in 0..pages {
            let o = p * RAW_PAGE;
            data.extend_from_slice(&raw[o..o + PAGE]);
            spare.push(raw[o + PAGE..o + RAW_PAGE].try_into().unwrap());
        }
        let layout = detect_layout(&spare);
        Ok(NandImage { data, spare: Some(spare), layout, raw_len })
    }

    pub fn has_spare(&self) -> bool {
        self.spare.is_some()
    }

    /// Whether the console keeps its system on an eMMC chip instead of raw
    /// NAND. Such a chip has no spare data, and its first 48 MB are the system;
    /// no raw NAND has that size.
    pub fn is_emmc(&self) -> bool {
        self.spare.is_none() && self.data.len() == EMMC_SYSTEM
    }

    pub fn page_count(&self) -> usize {
        self.data.len() / PAGE
    }

    /// Check every page's EDC.
    pub fn check_edc(&self) -> Option<EdcReport> {
        let spare = self.spare.as_ref()?;
        let mut r = EdcReport::default();
        for (p, s) in spare.iter().enumerate() {
            let d = &self.data[p * PAGE..(p + 1) * PAGE];
            if s.iter().all(|&b| b == 0xFF) && d.iter().all(|&b| b == 0xFF) {
                r.erased += 1;
            } else if edc_ok(d, s) {
                r.good += 1;
            } else {
                r.bad_pages.push(p);
            }
        }
        Some(r)
    }

    /// Blocks whose first page carries a bad-block marker.
    pub fn bad_blocks(&self) -> Vec<usize> {
        let (Some(spare), Some(layout)) = (&self.spare, self.layout) else { return vec![] };
        let ppb = layout.block_size() / PAGE;
        (0..spare.len() / ppb).filter(|&b| layout.bad_block_byte(&spare[b * ppb]) != 0xFF).collect()
    }

    /// The logical contents with each block in its own place. If one goes bad,
    /// its copy is near the end, with the block's number in its spare data.
    /// Kernel 17559 looks for it there itself (observed), so a machine gets the
    /// contents as they are.
    pub fn in_order(mut self) -> Vec<u8> {
        if let (Some(spare), Some(layout)) = (&self.spare, self.layout) {
            let size = layout.block_size();
            for (from, spare) in spare.iter().step_by(size / PAGE).enumerate() {
                let to = layout.block_id(spare) as usize;
                if to < from && layout.bad_block_byte(spare) == 0xFF && (from + 1) * size <= self.data.len() {
                    self.data.copy_within(from * size..(from + 1) * size, to * size);
                }
            }
        }
        self.data
    }

    /// Where the newest copy is of what raw NAND calls block type `kind`: 0x30 is
    /// the list of files, 0x31 the settings. Of the settings a block has several
    /// copies, of 0x800 bytes each.
    pub fn newest(&self, kind: u8) -> Option<usize> {
        if let Some(spare) = &self.spare {
            // The names are free60's: FsSequence, from its lowest byte.
            let first = if self.layout? == SpareLayout::SmallBlock { 2 } else { 0 };
            let sequence = |s: &[u8; SPARE]| [6, 4, 3, first].map(|i| s[i]);
            let copies = spare.iter().enumerate().step_by(0x800 / PAGE).filter(|(_, s)| s[0xC] & 0x3F == kind);
            return copies.max_by_key(|&(p, s)| (sequence(s), p)).map(|(p, _)| p * PAGE);
        }
        let newest = self.emmc_tables().max_by_key(|t| u32::from_be_bytes(t[0x18..0x1C].try_into().unwrap()))?;
        let at = EMMC_BLOCKS + 4 * (kind as usize).checked_sub(0x30)?;
        let block = u16::from_be_bytes(*newest.get(at..)?.first_chunk()?);
        (block != 0).then_some(block as usize * 0x4000)
    }

    /// On eMMC one of two tables tells, by turns: a SHA-1 of the rest of it, a
    /// version at 0x18, then block and size of what raw NAND calls type 0x30,
    /// 0x31 and so on. These are the ones that are not damaged.
    fn emmc_tables(&self) -> impl Iterator<Item = &[u8]> {
        let tables = EMMC_TABLES.into_iter().filter_map(|t| self.data.get(t..t + PAGE));
        tables.filter(|t| sha1(&[&t[0x14..]]) == t[..0x14])
    }

    /// Write a block of 0x4000 bytes as one that has part of a file or an update slot,
    /// with zeros behind `data`.
    pub fn write_block(&mut self, block: usize, data: &[u8]) {
        for i in 0..0x4000 / PAGE {
            let page = block * (0x4000 / PAGE) + i;
            if let (Some(spare), Some(layout)) = (&mut self.spare, self.layout) {
                spare[page] = layout.plain(block as u16);
            }
            let mut whole = [0; PAGE];
            let part = data.get(i * PAGE..).unwrap_or_default();
            let len = part.len().min(PAGE);
            whole[..len].copy_from_slice(&part[..len]);
            self.write_page(page, &whole);
        }
    }

    /// Write a page and leave what its spare bytes say about it.
    pub fn write_page(&mut self, page: usize, data: &[u8; PAGE]) {
        self.data[page * PAGE..][..PAGE].copy_from_slice(data);
        if let Some(spare) = self.spare.as_mut().and_then(|s| s.get_mut(page)) {
            fix_edc(data, spare);
        }
    }

    pub fn slice(&self, off: usize, len: usize) -> Result<&[u8], String> {
        self.data
            .get(off..off.checked_add(len).ok_or("overflow")?)
            .ok_or_else(|| format!("range {off:#x}+{len:#x} is past the end of the image ({:#x})", self.data.len()))
    }

    pub fn u16_at(&self, off: usize) -> u16 {
        u16::from_be_bytes(self.data[off..off + 2].try_into().unwrap())
    }

    pub fn u32_at(&self, off: usize) -> u32 {
        u32::from_be_bytes(self.data[off..off + 4].try_into().unwrap())
    }
}

/// Pick the spare layout whose recorded block ids best match the physical
/// block numbers across the start of the image (where ids are 1:1).
fn detect_layout(spare: &[[u8; SPARE]]) -> Option<SpareLayout> {
    let mut best = None;
    let mut best_score = 0;
    for layout in [SpareLayout::SmallBlock, SpareLayout::BigOnSmall, SpareLayout::BigBlock] {
        let ppb = layout.block_size() / PAGE;
        let blocks = (spare.len() / ppb).min(32);
        let score = (1..blocks).filter(|&b| layout.block_id(&spare[b * ppb]) as usize == b).count();
        if score > best_score {
            best_score = score;
            best = Some(layout);
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edc_roundtrip_and_detects_flips() {
        let data: Vec<u8> = (0..PAGE).map(|i| (i * 7 + 3) as u8).collect();
        let mut spare = [0u8; SPARE];
        spare[0] = 5;
        fix_edc(&data, &mut spare);
        assert!(edc_ok(&data, &spare));
        let mut d2 = data.clone();
        d2[100] ^= 1;
        assert!(!edc_ok(&d2, &spare));
        let mut s2 = spare;
        s2[3] ^= 0x80;
        assert!(!edc_ok(&data, &s2));
    }

    #[test]
    fn emmc_is_told_by_its_size() {
        let image = |len| {
            let mut raw = vec![0; len];
            raw[..2].copy_from_slice(&[0xFF, 0x4F]);
            NandImage::from_bytes(raw).unwrap()
        };
        assert!(image(48 << 20).is_emmc());
        assert!(!image(16 << 20).is_emmc());
        assert!(!image(64 << 20).is_emmc());
    }

    #[test]
    fn a_block_that_went_bad_is_put_back_in_order() {
        const BLOCKS: usize = 0x20;
        for (layout, low, high, bad) in
            [(SpareLayout::SmallBlock, 0, 1, 5), (SpareLayout::BigOnSmall, 1, 2, 5), (SpareLayout::BigBlock, 1, 2, 0)]
        {
            let pages = layout.block_size() / PAGE;
            let page = |id: usize| {
                let mut s = [0; SPARE];
                (s[low], s[high], s[bad]) = (id as u8, (id >> 8) as u8, 0xFF);
                s
            };
            let data: Vec<u8> = (0..BLOCKS).flat_map(|b| vec![b as u8; pages * PAGE]).collect();
            let mut spare: Vec<_> = (0..BLOCKS).flat_map(|b| vec![page(b); pages]).collect();
            // The first copy of block 7 went bad as well. The last block is not used.
            for (at, id, marker) in [(7, 7, 0), (29, 7, 0), (30, 7, 0xFF), (31, 0xFFF, 0xFF)] {
                let mut s = page(id);
                s[bad] = marker;
                spare[at * pages..(at + 1) * pages].fill(s);
            }
            let image = |spare, layout| NandImage { data: data.clone(), spare, layout, raw_len: 0 };
            let mut order: Vec<u8> =
                image(Some(spare), Some(layout)).in_order().chunks(pages * PAGE).map(|b| b[pages * PAGE - 1]).collect();
            assert_eq!(std::mem::replace(&mut order[7], 7), 30, "{layout:?}");
            assert_eq!(order, (0..BLOCKS as u8).collect::<Vec<_>>(), "{layout:?}");
            assert!(image(None, None).in_order() == data);
        }
    }

    #[test]
    fn edc_covers_block_type_bits() {
        // The low 6 bits of spare[0xC] are inside the EDC; the top 2 are EDC.
        let data = vec![0u8; PAGE];
        let mut spare = [0u8; SPARE];
        fix_edc(&data, &mut spare);
        let mut s2 = spare;
        s2[0xC] ^= 0x01;
        assert!(!edc_ok(&data, &s2));
    }
}
