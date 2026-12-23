//! A disc in the DVD drive: an image file of 2048 byte blocks, opened for
//! reading only.

use crate::game_disc::Game;
use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Block size of every disc.
pub const BLOCK: usize = 2048;

pub struct Disc {
    pub path: PathBuf,
    pub blocks: u32,
    /// Hash of the size and the first megabyte, to tell discs apart.
    pub id: [u8; 20],
    /// Set if the disc's security sector is there too, in a file next to the
    /// image with the ending `.security` or `.ss`.
    pub game: Option<Game>,
    file: File,
}

impl Disc {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        let blocks = u32::try_from(len / BLOCK as u64).ok().filter(|&n| n > 0 && len.is_multiple_of(BLOCK as u64));
        let blocks = blocks.ok_or_else(|| Error::new(ErrorKind::InvalidData, "not a disc image of 2048 byte blocks (.iso)"))?;
        let mut start = Vec::new();
        (&mut file).take(1 << 20).read_to_end(&mut start)?;
        let mut game = None;
        for ending in ["security", "ss"] {
            match std::fs::read(path.with_extension(ending)) {
                Ok(sector) => {
                    game = Some(Game::new(&sector, blocks)?);
                    break;
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(Disc { path: path.into(), blocks, id: xe_crypto::sha1(&[&len.to_le_bytes(), &start]), game, file })
    }

    pub fn read(&mut self, block: u32, count: u32) -> Result<Vec<u8>> {
        let mut data = vec![0; count as usize * BLOCK];
        self.file.seek(SeekFrom::Start(block as u64 * BLOCK as u64))?;
        self.file.read_exact(&mut data)?;
        Ok(data)
    }
}
