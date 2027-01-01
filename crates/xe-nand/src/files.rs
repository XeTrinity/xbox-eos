//! The files in the console's flash: the dashboard, the system's other programs and
//! some data of the console's own.
//!
//! One block has the list. Of its pages, those with an even number say for each
//! block of the flash which one follows it, in 16 bits. The others have 32 bytes for
//! each file: its name, first block, size and date. (Free60 has the same, "NAND File
//! System"; checked on dumps of a Trinity and two Coronas.)

use crate::NandImage;
use crate::image::{EMMC_TABLES, PAGE, SpareLayout};

pub const BLOCK: usize = 0x4000;
const LIST: u8 = 0x30;
const ENTRY: usize = 0x20;
const NAME: usize = 22;
const DELETED: u8 = 5;
/// The bits that number a block. All of them are set in the last one of a file.
const NUMBER: u16 = 0x1FFF;
const FREE: u16 = 0x1FFE;

pub struct Files {
    /// Where the list is.
    at: usize,
    next: Vec<u16>,
    entries: Vec<[u8; ENTRY]>,
}

impl Files {
    pub fn of(flash: &NandImage) -> Result<Files, String> {
        const NONE: &str = "there is no list of files in this flash";
        if flash.layout == Some(SpareLayout::BigBlock) {
            return Err("the files in flash of this size are not known yet".into());
        }
        let at = flash.newest(LIST).ok_or(NONE)? / BLOCK * BLOCK;
        let pages = flash.slice(at, BLOCK).map_err(|_| NONE)?.as_chunks::<PAGE>().0;
        let part = |odd: usize| pages.iter().skip(odd).step_by(2).flatten().copied().collect::<Vec<u8>>();
        let next = part(0).as_chunks().0.iter().map(|&n| u16::from_be_bytes(n)).collect();
        Ok(Files { at, next, entries: part(1).as_chunks().0.to_vec() })
    }

    /// Whether a console starts whatever is in this block: no part of a file is, none of
    /// the programs that start it, nor the list. Settings are in such blocks.
    pub fn is_free(&self, flash: &NandImage, block: usize) -> bool {
        let free = self.next.get(block).is_some_and(|n| n & NUMBER == FREE) && block != self.at / BLOCK;
        // The tables of settings on eMMC, which say where the list is as well.
        free || flash.is_emmc() && EMMC_TABLES.contains(&(block * BLOCK))
    }

    pub fn read(&self, flash: &NandImage, name: &str) -> Option<Vec<u8>> {
        let e = &self.entries[self.find(name)?];
        let size = u32::from_be_bytes(e[NAME + 2..NAME + 6].try_into().unwrap()) as usize;
        let mut data = Vec::new();
        for block in self.blocks(e) {
            data.extend(flash.slice(block * BLOCK, BLOCK).ok()?);
        }
        data.truncate(size);
        (data.len() == size).then_some(data)
    }

    fn find(&self, wanted: &str) -> Option<usize> {
        self.entries.iter().position(|e| in_use(e) && name(e).eq_ignore_ascii_case(wanted))
    }

    /// Ends early at a damaged link.
    fn blocks(&self, e: &[u8; ENTRY]) -> Vec<usize> {
        let mut blocks = Vec::new();
        let mut at = u16::from_be_bytes([e[NAME], e[NAME + 1]]) & NUMBER;
        while let Some(&next) = self.next.get(at as usize)
            && blocks.len() < self.next.len()
        {
            blocks.push(at as usize);
            at = next & NUMBER;
        }
        blocks
    }
}

/// The number of updates in the console's `secdata.bin`, or None if it is damaged or
/// another console's. It starts with an HMAC-SHA1 of the rest, which is encrypted
/// (RC4) with a key made from that (observed; the same on a Trinity and a Corona).
pub fn secdata_updates(file: &[u8], cpu_key: &[u8; 16]) -> Option<u8> {
    const UPDATES: usize = 9;
    let (sum, data) = file.split_first_chunk::<16>()?;
    let mut data = data.to_vec();
    xe_crypto::rc4(&xe_crypto::hmac_sha1(cpu_key, &[sum])[..16], &mut data);
    (xe_crypto::hmac_sha1(cpu_key, &[&data])[..16] == *sum).then(|| data.get(UPDATES).copied())?
}

fn in_use(e: &[u8; ENTRY]) -> bool {
    !matches!(e[0], 0 | DELETED | 0xFF)
}

fn name(e: &[u8; ENTRY]) -> String {
    let end = e[..NAME].iter().position(|&b| b == 0).unwrap_or(NAME);
    String::from_utf8_lossy(&e[..end]).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::{SPARE, edc_ok};

    const ROOT: usize = 40;
    const BLOCKS: usize = 64;

    /// With an older and a newer list in blocks 39 and 40, settings in 41 and 20
    /// blocks at the start that are not for files.
    fn flash(layout: SpareLayout) -> NandImage {
        let mut data = vec![0; BLOCKS * BLOCK];
        data[..2].copy_from_slice(&[0xFF, 0x4F]);
        let mut n = NandImage::from_bytes(data).unwrap();
        n.layout = Some(layout);
        n.spare = Some(vec![[0xFF; SPARE]; BLOCKS * BLOCK / PAGE]);
        for (block, sequence) in [(ROOT - 1, 1), (ROOT, 2), (ROOT + 1, 0)] {
            n.write_block(block, &[]);
            for s in &mut n.spare.as_mut().unwrap()[block * BLOCK / PAGE..][..BLOCK / PAGE] {
                s[0xC] = if block > ROOT { 0x31 } else { LIST };
                s[if layout == SpareLayout::SmallBlock { 2 } else { 0 }] = sequence;
            }
        }
        let next = (0..0x1000).map(|b| if (20..BLOCKS).contains(&b) && b != ROOT { FREE } else { 0x1FFB }).collect();
        Files { at: ROOT * BLOCK, next, entries: vec![[0; ENTRY]; 0x100] }.save(&mut n);
        n
    }

    impl Files {
        /// Put a file in, from block `first` on.
        fn write(&mut self, flash: &mut NandImage, name: &str, data: &[u8], first: usize) {
            let blocks = data.len().div_ceil(BLOCK).max(1);
            for i in 0..blocks {
                let part = data.get(i * BLOCK..).unwrap_or_default();
                flash.write_block(first + i, &part[..part.len().min(BLOCK)]);
                self.next[first + i] = if i + 1 < blocks { (first + i + 1) as u16 } else { NUMBER };
            }
            let e = self.entries.iter_mut().find(|e| !in_use(e)).unwrap();
            e[..name.len()].copy_from_slice(name.as_bytes());
            e[NAME..NAME + 2].copy_from_slice(&(first as u16).to_be_bytes());
            e[NAME + 2..NAME + 6].copy_from_slice(&(data.len() as u32).to_be_bytes());
        }

        fn save(&self, flash: &mut NandImage) {
            let next: Vec<u8> = self.next.iter().flat_map(|n| n.to_be_bytes()).collect();
            let parts = [next.as_chunks::<PAGE>().0, self.entries.as_flattened().as_chunks::<PAGE>().0];
            for i in 0..BLOCK / PAGE {
                flash.write_page(self.at / PAGE + i, &parts[i % 2][i / 2]);
            }
        }
    }

    #[test]
    fn files_are_read_by_their_list() {
        for layout in [SpareLayout::SmallBlock, SpareLayout::BigOnSmall] {
            let mut n = flash(layout);
            let mut files = Files::of(&n).unwrap();
            let (one, two) = (vec![1; BLOCK + 5], vec![2; 3 * BLOCK]);
            files.write(&mut n, "ONE.XEX", &one, 20);
            files.write(&mut n, "Two.xex", &two, 23);
            files.write(&mut n, "none", &[], 22);
            files.save(&mut n);

            let files = Files::of(&n).unwrap();
            assert_eq!(["one.xex", "two.xex", "none"].map(|f| files.read(&n, f).unwrap()), [one, two, vec![]]);
            assert!(files.read(&n, "three").is_none());
            assert_eq!([0, 20, ROOT, ROOT + 1, BLOCKS - 1].map(|b| files.is_free(&n, b)), [false, false, false, true, true]);
            let (block, spare) = (22, n.spare.as_ref().unwrap());
            assert_eq!(layout.block_id(&spare[block * BLOCK / PAGE]), block as u16);
            for page in [block * BLOCK / PAGE, ROOT * BLOCK / PAGE] {
                assert!(edc_ok(&n.data[page * PAGE..][..PAGE], &spare[page]));
            }
        }
    }

    #[test]
    fn a_damaged_list_is_survived() {
        let mut n = flash(SpareLayout::BigOnSmall);
        let mut files = Files::of(&n).unwrap();
        files.write(&mut n, "loop", &[1; 2 * BLOCK], 20);
        files.next[21] = 20;
        assert!(files.read(&n, "loop").is_some());
        files.entries[0][NAME..NAME + 2].copy_from_slice(&[0x1F, 0]);
        assert!(files.read(&n, "loop").is_none());
        n.spare = Some(vec![[0; SPARE]; 1]);
        assert!(Files::of(&n).is_err());
    }
}
