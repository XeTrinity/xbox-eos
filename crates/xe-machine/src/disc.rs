//! A disc in the DVD drive: an image file of 2048 byte blocks, opened for
//! reading only.

use crate::game_disc::Game;
use crate::host_file::read_at;
use std::fs::File;
use std::io::{Error, ErrorKind, Read, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Block size of every disc.
pub const BLOCK: usize = 2048;

/// Comes before what READ DVD STRUCTURE returns: the length after the first
/// two bytes.
pub const STRUCTURE_HEADER: [u8; 4] = [8, 2, 0, 0];

/// The endings of files next to an image that say more about the disc: the security
/// sector, and what READ DVD STRUCTURE returns for formats 0 and 4.
const SECURITY: [&str; 2] = ["security", "ss"];
const STRUCTURES: [(u8, [&str; 2]); 2] = [(0, ["physical", "pfi"]), (4, ["manufacturer", "dmi"])];

/// Where those of an image can be.
pub fn beside(path: &Path) -> impl Iterator<Item = PathBuf> {
    let endings = SECURITY.into_iter().chain(STRUCTURES.into_iter().flat_map(|s| s.1));
    endings.map(|ending| path.with_extension(ending))
}

pub struct Disc {
    pub path: PathBuf,
    pub blocks: u32,
    /// Hash of the size and the first megabyte, to tell discs apart.
    pub id: [u8; 20],
    /// Set if there is a game on it. The disc's security sector is in a file
    /// next to the image with the ending `.security` or `.ss`; without a usable
    /// one the drive makes its own.
    pub game: Option<Game>,
    /// What READ DVD STRUCTURE returns, by format, from files next to the image
    /// as redumper names them. A game always has the first.
    pub structures: Vec<(u8, Vec<u8>)>,
    file: Arc<File>,
}

impl Disc {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        let blocks = u32::try_from(len / BLOCK as u64).ok().filter(|&n| n > 0 && len.is_multiple_of(BLOCK as u64));
        let blocks = blocks.ok_or_else(|| Error::new(ErrorKind::InvalidData, "not a disc image of 2048 byte blocks (.iso)"))?;
        let mut start = Vec::new();
        (&mut file).take(1 << 20).read_to_end(&mut start)?;
        let beside = |endings: [&str; 2]| -> Result<Option<Vec<u8>>> {
            for ending in endings {
                match std::fs::read(path.with_extension(ending)) {
                    Ok(data) if data.len() == BLOCK + STRUCTURE_HEADER.len() => return Ok(Some(data[STRUCTURE_HEADER.len()..].to_vec())),
                    Ok(data) => return Ok(Some(data)),
                    Err(e) if e.kind() == ErrorKind::NotFound => {}
                    Err(e) => return Err(e),
                }
            }
            Ok(None)
        };
        let game = match beside(SECURITY)?.map(|sector| Game::new(&sector, blocks)) {
            Some(Ok(game)) => Some(game),
            unusable => match Game::stand_in(path, blocks)? {
                Some(game) => Some(game),
                None => unusable.transpose()?,
            },
        };
        let mut structures = Vec::new();
        for (kind, endings) in STRUCTURES {
            structures.extend(beside(endings)?.map(|data| (kind, data)));
        }
        if let Some(game) = game.as_ref().filter(|_| structures.iter().all(|s| s.0 != 0)) {
            structures.push((0, game.physical(blocks)));
        }
        let id = xe_crypto::sha1(&[&len.to_le_bytes(), &start]);
        Ok(Disc { path: path.into(), blocks, id, game, structures, file: Arc::new(file) })
    }

    pub fn read(&self, block: u32, count: u32) -> impl FnOnce() -> Result<Vec<u8>> + Send + use<> {
        let file = self.file.clone();
        move || {
            let mut data = vec![0; count as usize * BLOCK];
            read_at(&file, block as u64 * BLOCK as u64, &mut data)?;
            Ok(data)
        }
    }
}
