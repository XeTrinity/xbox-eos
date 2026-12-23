//! Signed packages (games, demos, add-ons) and their installation on the
//! emulated hard drive. They come as the files a console keeps, or as `.xcp`,
//! the form Microsoft's servers hand them out in: a row of zlib streams.
//!
//! A package is one file, except that a whole game (from a disc) is a header
//! and the pieces of the disc, in a directory with `.data` after its name.
//! The pieces are checked against the hashes in the header. The header's
//! signature, and whether this console may play the game, are for the console
//! to judge: the package is installed as it is.

use std::fs::File;
use std::io::{BufRead, BufReader, Error, ErrorKind, Read, Result};
use std::path::{Path, PathBuf};

use flate2::bufread::ZlibDecoder;
use xe_crypto::sha1;

use crate::disk_image::DiskImage;
use crate::fatx::{STORAGE, Volume};

const BLOCK: usize = 0x1000;
const HASH: usize = 20;
/// Data blocks under one hash block, and hash blocks in a piece. The first
/// block of a piece has their hashes, then the hash of the next piece's first.
const BLOCKS: usize = 0xCC;
const GROUPS: usize = 0xCB;
const PIECE: usize = (1 + GROUPS * (1 + BLOCKS)) * BLOCK;
/// Where the hashed part of the header starts.
const HASHED: usize = 0x344;

fn invalid(what: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, what.into())
}

struct Unpack(Option<ZlibDecoder<BufReader<File>>>);

impl Read for Unpack {
    fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        while let Some(z) = &mut self.0 {
            let n = z.read(out)?;
            if n > 0 || out.is_empty() {
                return Ok(n);
            }
            let mut rest = self.0.take().unwrap().into_inner();
            if !rest.fill_buf()?.is_empty() {
                self.0 = Some(ZlibDecoder::new(rest));
            }
        }
        Ok(0)
    }
}

enum Pieces {
    /// Behind the header, in the same stream.
    Stream,
    Directory(PathBuf),
}

struct Disc {
    pieces: Pieces,
    count: usize,
    bytes: u64,
    root: [u8; HASH],
}

pub struct Package {
    data: Box<dyn Read>,
    header: Vec<u8>,
    /// Absent if the package is a single file.
    disc: Option<Disc>,
    file: String,
    kind: u32,
    pub title: u32,
    pub name: String,
}

fn signed(magic: &[u8]) -> bool {
    matches!(magic, b"LIVE" | b"PIRS")
}

impl Package {
    pub fn open(path: &Path) -> Result<Self> {
        let mut file = BufReader::with_capacity(1 << 20, File::open(path)?);
        let plain = signed(file.fill_buf()?.get(..4).unwrap_or_default());
        let mut data: Box<dyn Read> = if plain { Box::new(file) } else { Box::new(Unpack(Some(ZlibDecoder::new(file)))) };
        let strange = || invalid("not a package signed by Microsoft");
        let mut header = vec![0; BLOCK];
        data.read_exact(&mut header).map_err(|_| strange())?;
        let word = |at: usize| u32::from_be_bytes(header[at..at + 4].try_into().unwrap());
        let size = (word(0x340) as usize).next_multiple_of(BLOCK);
        if !signed(&header[..4]) || !(BLOCK..0x10_0000).contains(&size) {
            return Err(strange());
        }
        let id: String = header[0x32C..0x336].iter().map(|b| format!("{b:02X}")).collect();
        let file = path.file_name().and_then(|n| n.to_str()).filter(|n| plain && n.is_ascii() && n.len() <= 42);
        let file = file.map_or(id, str::to_owned);
        let disc = match word(0x3A9) {
            0 => None,
            1 => {
                let bytes = u64::from_be_bytes(header[0x3A1..0x3A9].try_into().unwrap());
                let count = word(0x39D) as usize;
                if bytes.div_ceil(PIECE as u64) != count as u64 || count == 0 || file.len() + 5 > 42 {
                    return Err(strange());
                }
                let mut beside = path.as_os_str().to_owned();
                beside.push(".data");
                let pieces = if plain { Pieces::Directory(beside.into()) } else { Pieces::Stream };
                Some(Disc { pieces, count, bytes, root: header[0x37D..0x37D + HASH].try_into().unwrap() })
            }
            _ => return Err(strange()),
        };
        let name = header[0x411..0x511].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]]));
        let name = char::decode_utf16(name.take_while(|&c| c != 0)).map(|c| c.unwrap_or('?')).collect();
        let (kind, title) = (word(0x344), word(0x360));
        header.resize(size, 0);
        data.read_exact(&mut header[BLOCK..])?;
        if sha1(&[&header[HASHED..]]) != header[0x32C..0x32C + HASH] {
            return Err(invalid("the package's header is damaged"));
        }
        Ok(Package { data, header, disc, file, kind, title, name })
    }

    /// Whether the package names a console, a profile or everyone as allowed
    /// to play it.
    pub fn licensed(&self) -> bool {
        self.header[0x22C..0x32C].iter().any(|&b| b != 0)
    }

    /// Copy the package to a formatted drive, telling `progress` the pieces
    /// done and their number.
    pub fn install(mut self, disk: &mut DiskImage, mut progress: impl FnMut(usize, usize)) -> Result<()> {
        let mut v = Volume::open(disk, STORAGE)?;
        let (title, kind) = (format!("{:08X}", self.title), format!("{:08X}", self.kind));
        let place = ["Content", "0000000000000000", &title, &kind];
        if v.exists(&[&place[..], &[&self.file]].concat())? {
            return Err(Error::new(ErrorKind::AlreadyExists, "it is on this hard drive already"));
        }
        // 2008-01-01, for want of a date in the package.
        let dates: [u8; 12] = std::array::from_fn(|i| [0x38, 0x21, 0, 0][i % 4]);
        if let Some(disc) = &self.disc {
            let (need, free) = (disc.bytes + (64 << 20), v.free_bytes());
            if free < need {
                let what = format!("the hard drive has too little room: {} MB free, {} MB needed", free >> 20, need >> 20);
                return Err(Error::new(ErrorKind::StorageFull, what));
            }
            let folder = v.make_directory(&[&place[..], &[&format!("{}.data", self.file)]].concat(), &dates)?;
            let (mut expect, mut left) = (disc.root, disc.bytes);
            let mut piece = Vec::new();
            for i in 0..disc.count {
                let name = format!("Data{i:04}");
                piece.resize(left.min(PIECE as u64) as usize, 0);
                left -= piece.len() as u64;
                match &disc.pieces {
                    Pieces::Stream => self.data.read_exact(&mut piece)?,
                    Pieces::Directory(d) => File::open(d.join(&name)).and_then(|mut f| f.read_exact(&mut piece))
                        .map_err(|e| Error::new(e.kind(), format!("{}: {e}", d.join(&name).display())))?,
                }
                expect = check(&piece, &expect).ok_or_else(|| invalid(format!("{name} of the package is damaged")))?;
                v.add_file(folder, &name, &piece, &dates)?;
                progress(i + 1, disc.count);
            }
        } else {
            self.data.read_to_end(&mut self.header)?;
        }
        let folder = v.make_directory(&place, &dates)?;
        v.add_file(folder, &self.file, &self.header, &dates)?;
        v.commit()
    }
}

/// Check a piece whose first block has the hash `expect`; the hash of the next
/// piece's first block, if all is well.
fn check(piece: &[u8], expect: &[u8; HASH]) -> Option<[u8; HASH]> {
    let (top, rest) = piece.split_at_checked(BLOCK)?;
    let groups: Vec<_> = rest.chunks((1 + BLOCKS) * BLOCK).zip(top.chunks_exact(HASH)).collect();
    let good = |(group, expect): &(&[u8], &[u8])| {
        let (hashes, blocks) = group.split_at_checked(BLOCK)?;
        let same = blocks.chunks(BLOCK).zip(hashes.chunks_exact(HASH)).all(|(b, h)| sha1(&[b]) == h);
        (same && sha1(&[hashes]) == *expect).then_some(())
    };
    let ok = sha1(&[top]) == *expect
        && std::thread::scope(|s| {
            let each = groups.len().div_ceil(8).max(1);
            let parts: Vec<_> = groups.chunks(each).map(|p| s.spawn(move || p.iter().all(|g| good(g).is_some()))).collect();
            parts.into_iter().all(|p| p.join().unwrap())
        });
    ok.then(|| top[GROUPS * HASH..][..HASH].try_into().unwrap())
}
