//! Discs that were installed on a drive or bought as a download (SVOD). The
//! Xenia project (`stfs_container_device.cc`) describes them, and a game that
//! the dashboard installed is laid out like that.
//!
//! A signed package has the descriptor, and the disc is in files next to it. A
//! file starts with a block of hashes, and in front of each 204 blocks of the
//! disc is another one.

use xe_machine::disc::BLOCK as SECTOR;
use xe_machine::disc_volume::{self, Entry, Header};

use crate::kernel::status;
use crate::storage::Res;

const BLOCK: u64 = 0x1000;
/// Blocks of the disc behind a block of hashes, and how many times that is in
/// a file.
const GROUP: u64 = 204;
const GROUPS: u64 = 203;
/// Bytes of the descriptor.
pub const DESCRIPTOR: usize = 0x24;
/// A bit of its flags: the block with the header of the disc's file system comes
/// first, wherever the others start.
const HEADER_FIRST: u8 = 0x40;
/// Where that block is on a disc.
const HEADER: u64 = 16;

/// Reads bytes of a file, by number: from where on, and how many.
pub type Read<'a> = dyn FnMut(usize, u64, usize) -> Res<Vec<u8>> + 'a;

#[derive(Default)]
pub struct Installed {
    header_first: bool,
    /// The first block of the disc that is there.
    first: u64,
    blocks: u64,
    root: [u32; 2],
    /// When the disc was made.
    pub date: u64,
}

xe_state::state!(Installed { header_first, first, blocks, root, date });

impl Installed {
    /// What the descriptor tells. [`Installed::open`] has to follow.
    pub fn new(descriptor: &[u8; DESCRIPTOR]) -> Self {
        let header_first = descriptor[0x18] & HEADER_FIRST != 0;
        // Without the header's.
        let blocks = descriptor[0x19..0x1C].iter().fold(0, |v, &b| v << 8 | b as u64) + header_first as u64;
        let first = descriptor[0x1C..0x1F].iter().rev().fold(0, |v, &b| v << 8 | b as u64);
        Installed { header_first, first, blocks, ..Installed::default() }
    }

    /// Find the root folder.
    pub fn open(&mut self, read: &mut Read) -> Res<()> {
        let head = self.read(HEADER * BLOCK, disc_volume::HEADER, read)?;
        let Header { root, date } = disc_volume::header(&head).ok_or(status::UNRECOGNIZED_VOLUME)?;
        (self.root, self.date) = (root, date);
        Ok(())
    }

    /// How many files it is in.
    pub fn files(&self) -> usize {
        self.blocks.div_ceil(GROUP * GROUPS) as usize
    }

    /// Blocks as a disc has them.
    pub fn sectors(&self) -> u64 {
        self.blocks * (BLOCK / SECTOR as u64)
    }

    /// What is at a path. The empty path is the root folder.
    pub fn entry(&self, path: &str, read: &mut Read) -> Res<Option<Entry>> {
        disc_volume::entry(self.root, path, |place| self.place(place, read))
    }

    /// What is in a folder.
    pub fn list(&self, folder: [u32; 2], read: &mut Read) -> Res<Vec<Entry>> {
        disc_volume::list(folder, |place| self.place(place, read))
    }

    fn place(&self, [block, bytes]: [u32; 2], read: &mut Read) -> Res<Vec<u8>> {
        self.read(block as u64 * SECTOR as u64, bytes as usize, read)
    }

    /// Read bytes from a place on the disc on.
    pub fn read(&self, mut at: u64, bytes: usize, read: &mut Read) -> Res<Vec<u8>> {
        let mut data = Vec::with_capacity(bytes);
        while data.len() < bytes {
            let (block, skip) = (at / BLOCK, at % BLOCK);
            let (n, row) = if self.header_first && block == HEADER {
                (0, 1)
            } else {
                let n = block.checked_sub(self.first).ok_or(status::DISK_CORRUPT)? + self.header_first as u64;
                (n, GROUP - n % GROUP)
            };
            if n >= self.blocks {
                return Err(status::DISK_CORRUPT);
            }
            let inside = n % (GROUP * GROUPS);
            let place = (2 + inside / GROUP + inside) * BLOCK + skip;
            let now = (row * BLOCK - skip).min((bytes - data.len()) as u64);
            let part = read((n / (GROUP * GROUPS)) as usize, place, now as usize)?;
            if part.len() as u64 != now {
                return Err(status::DISK_CORRUPT);
            }
            data.extend(part);
            at += now;
        }
        Ok(data)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// The files of a disc whose blocks have their number everywhere, and its
    /// descriptor.
    pub fn files(blocks: &[Vec<u8>], first: u32) -> (Vec<Vec<u8>>, [u8; DESCRIPTOR]) {
        let hashes = vec![0xFF; BLOCK as usize];
        let file = |blocks: &[Vec<u8>]| {
            let groups = blocks.chunks(GROUP as usize).map(|group| [&hashes[..], &group.concat()].concat());
            [&hashes[..], &groups.collect::<Vec<_>>().concat()].concat()
        };
        let mut descriptor = [0; DESCRIPTOR];
        descriptor[0] = DESCRIPTOR as u8;
        descriptor[0x18] = HEADER_FIRST;
        descriptor[0x19..0x1C].copy_from_slice(&(blocks.len() as u32 - 1).to_be_bytes()[1..]);
        descriptor[0x1C..0x1F].copy_from_slice(&first.to_le_bytes()[..3]);
        (blocks.chunks((GROUP * GROUPS) as usize).map(file).collect(), descriptor)
    }

    #[test]
    fn blocks_are_found_behind_hashes_and_in_the_next_file() {
        const FIRST: u32 = 1000;
        let all = (GROUP * GROUPS) as u32 + 3;
        let blocks: Vec<_> = (0..all).map(|n| n.to_be_bytes().repeat(BLOCK as usize / 4)).collect();
        let (files, descriptor) = files(&blocks, FIRST);
        let disc = Installed::new(&descriptor);
        assert_eq!([disc.files(), files.len()], [2, 2]);
        let mut read = |file: usize, at: u64, bytes: usize| Ok(files[file][at as usize..][..bytes].to_vec());
        // Block 0 is the header's, so what is on the disc at `FIRST` is block 1.
        for n in [1, GROUP as u32 - 1, all - 4] {
            let at = (FIRST + n - 1) as u64 * BLOCK;
            let data = disc.read(at + BLOCK - 4, 8, &mut read).unwrap();
            assert_eq!(data, [n.to_be_bytes(), (n + 1).to_be_bytes()].concat());
        }
        assert_eq!(disc.read(HEADER * BLOCK, 4, &mut read), Ok(vec![0; 4]));
        assert_eq!(disc.read((FIRST + all - 1) as u64 * BLOCK, 4, &mut read), Err(status::DISK_CORRUPT));
        assert_eq!(disc.read(0, 4, &mut read), Err(status::DISK_CORRUPT));
    }
}
