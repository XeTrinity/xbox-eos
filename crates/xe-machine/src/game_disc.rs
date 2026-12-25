//! What makes a disc a game: its security sector, and the questions the
//! console asks the drive to tell a pressed disc from a copy.
//!
//! The sector lies outside the blocks an image holds, so it comes from a file
//! of its own next to the image. It says where the game partition is, and
//! holds a table of questions with their answers, encrypted for the console.
//!
//! **Stand-in:** a real drive finds the answers on the disc. Some are values
//! stored there, others the angle between two places, which it measures. An
//! image has neither, so the emulated drive reads the answers from the table,
//! with the key the console's own hypervisor has in memory.
//!
//! **Stand-in:** when some games start, the hypervisor asks for more angles,
//! from a list it has in memory in plain form. The emulated drive looks them up
//! there. One question is about two places in no list. The hypervisor accepts
//! any angle for that, and gets 0.
//!
//! **Stand-in:** an image without its security sector still plays. The drive
//! shows it with a sector made here, which holds questions of our own and says
//! in plain words that Microsoft did not sign it. `hle.rs` accepts that note
//! in place of the signature, and only there: a sector from a disc goes through
//! the real check.
//!
//! Worked out from the hypervisor's side of the exchange; the layout of the
//! sector is also described by redumper.

use crate::disc::{BLOCK, STRUCTURE_HEADER};
use crate::disc_volume::Volume;
use crate::dvd_auth;
use std::io::{Error, ErrorKind, Result};
use std::path::Path;

/// The mode page that tests the disc.
pub const PAGE: u8 = 0x3E;
/// The mode page that asks for the angle between two blocks. Byte 2 of its
/// secret has the first block, byte 6 the second, byte 12 the angle.
pub const ANGLE_PAGE: u8 = 0x39;
/// Degrees, which stand in a question where the angle will be.
const CIRCLE: u16 = 360;
pub const SECTOR: usize = 2048;
/// The part of the sector that is sent encrypted with the session key.
const SECRET: std::ops::Range<usize> = 0x11..0x661;
const COUNT: usize = 0x301;
const TABLE: std::ops::Range<usize> = 0x304..0x400;
/// The end of the table is not a whole cipher block, and is left as it is.
const TABLE_SECRET: usize = 240;
/// The part of a sector that is encrypted with a key only the console has.
pub const QUESTIONS: std::ops::Range<usize> = TABLE.start..TABLE.start + TABLE_SECRET;
/// The hash of everything before it, which Microsoft's signature covers.
const HASH: usize = 0x4CB;
pub const SIGNATURE: usize = HASH + 20;
/// What stands where a signature would.
pub const NOTE: &[u8] = b"xbox-eos made this security sector for an image that came without one. It is not signed by Microsoft; the emulator accepts it in place of a signature.";
/// Where the tables of hashes are in the game partition, and the hash of the
/// first.
const HASHES: usize = 0x100;
/// The programs on the disc have the same number.
const MEDIA_ID: usize = 0x460;
/// Blocks in a piece of the disc that is hashed, and in a table of hashes.
const PIECE: usize = 16;
/// Empty on the disc, for older and newer discs. Programs that read discs put
/// what they found out about the drive's answers here.
const NOTES: [std::ops::Range<usize>; 2] = [0x200..0x2D4, 0x20..0xF4];
/// Physical number of a disc's first block.
const FIRST: u32 = 0x3_0000;
const LAYERS: u32 = 2;
/// Where the hypervisor and its data are in memory.
const HYPERVISOR: usize = 0x4_0000;

/// The kind of question that ends the test.
const LAST: u8 = 0xE0;
/// Set in kinds that ask for an angle.
const ANGLE: u8 = 0x20;

/// Kinds from 0xF0 are only there to fill the table.
fn known(kind: u8) -> bool {
    matches!(kind, 1 | 0x14 | 0x15 | 0x24 | 0x25 | LAST | 0xF0..)
}

pub struct Game {
    pub sector: [u8; SECTOR],
    /// The game partition within the image.
    pub start: u32,
    pub blocks: u32,
    /// Blocks the drive shows after the game partition that the image does
    /// not have.
    made: Vec<u8>,
    /// The questions, once they have been looked for.
    pub questions: Option<Vec<Question>>,
}

pub struct Question {
    kind: u8,
    id: u8,
    asked: [u8; 4],
    answer: [u8; 4],
}

impl Game {
    pub fn new(sector: &[u8], image_blocks: u32) -> Result<Self> {
        let bad = |why: &str| Error::new(ErrorKind::InvalidData, why);
        let file: [u8; SECTOR] = sector.try_into().map_err(|_| bad("not a security sector (2048 bytes)"))?;
        let genuine = |s: &[u8; SECTOR]| xe_crypto::sha1(&[&(HASH as u32).to_le_bytes(), &s[..HASH]]) == s[HASH..HASH + 20];
        let versions = NOTES.map(|notes| {
            let mut s = file;
            s[notes].fill(0);
            s
        });
        let sector = *versions.iter().find(|s| genuine(s)).ok_or_else(|| bad("the security sector is damaged"))?;
        let word = |at: usize| u32::from_be_bytes(sector[at..at + 4].try_into().unwrap());
        let (first, layer_end) = (word(4), word(12));
        let place = || {
            let start = first.checked_sub(FIRST)?;
            let blocks = layer_end.checked_sub(first)?.checked_add(1)?.checked_mul(2)?;
            (start.checked_add(blocks)? <= image_blocks).then_some((start, blocks))
        };
        let (start, blocks) =
            place().ok_or_else(|| bad("the security sector is not from this disc, or the image is not of the whole disc"))?;
        Ok(Game { sector, start, blocks, made: Vec::new(), questions: None })
    }

    /// For an image without a usable security sector. `None` if there is no
    /// Xbox 360 game on it.
    pub fn stand_in(path: &Path, image_blocks: u32) -> Result<Option<Self>> {
        let Some(mut volume) = Volume::open(path)?.filter(|v| !v.original_xbox()) else { return Ok(None) };
        let Some(media_id) = volume.media_id()? else { return Ok(None) };
        let start = volume.start();
        let blocks = image_blocks - start;
        let made = hash_tables(&volume.read([0, (PIECE * BLOCK) as u32], PIECE * BLOCK)?);

        let first = FIRST + start;
        let mut sector = [0; SECTOR];
        let mut put = |at: usize, data: &[u8]| sector[at..at + data.len()].copy_from_slice(data);
        put(0, &[0xE1, 0x0F, 0x31, 0x10]);
        put(4, &first.to_be_bytes());
        put(8, &(!first & 0xFF_FFFF).to_be_bytes());
        put(12, &(first + blocks.div_ceil(2) - 1).to_be_bytes());
        put(HASHES, &blocks.to_be_bytes());
        put(HASHES + 4, &((made.len() / BLOCK) as u32).to_be_bytes());
        put(HASHES + 8, &xe_crypto::sha1(&[&made[..PIECE * BLOCK]]));
        put(MEDIA_ID, &media_id);
        // The hypervisor wants four questions about the disc, one of the first
        // kind and the last one.
        let kinds = [0x14, 0x14, 0x14, 0x14, 1, LAST];
        let questions: Vec<_> = (1..).zip(kinds).map(|(id, kind)| Question { kind, id, asked: [id; 4], answer: [0; 4] }).collect();
        put(COUNT - 1, &[2, kinds.len() as u8]);
        for (i, q) in questions.iter().enumerate() {
            put(TABLE.start + 12 * i, &[&[q.kind, q.id, 0, 0], &q.asked[..], &q.answer].concat());
        }
        put(SIGNATURE, NOTE);
        let hash = xe_crypto::sha1(&[&(HASH as u32).to_le_bytes(), &sector[..HASH]]);
        sector[HASH..SIGNATURE].copy_from_slice(&hash);
        Ok(Some(Game { sector, start, blocks, made, questions: Some(questions) }))
    }

    /// Number of blocks the drive shows, of an image of `image_blocks`.
    pub fn shown(&self, playing: bool, image_blocks: u32) -> u32 {
        if playing { self.blocks + (self.made.len() / BLOCK) as u32 } else { (image_blocks - self.blocks).max(LAYERS) }
    }

    /// What a drive says of the physical format of the disc around the game: two
    /// layers, each with half of the blocks. Without it the console calls the
    /// disc unreadable.
    pub fn physical(&self, image_blocks: u32) -> Vec<u8> {
        let layer_end = FIRST + self.shown(false, image_blocks) / LAYERS - 1;
        let mut data = vec![0; BLOCK];
        for (at, v) in [(0, 0x0102_3110), (4, FIRST), (8, !layer_end & 0xFF_FFFF), (12, layer_end)] {
            data[at..at + 4].copy_from_slice(&v.to_be_bytes());
        }
        data
    }

    /// The last of `count` blocks from `block` on that the image does not have.
    pub fn made(&self, block: u32, count: u32) -> &[u8] {
        let end = (block + count).saturating_sub(self.blocks);
        &self.made[(end - end.min(count)) as usize * BLOCK..end as usize * BLOCK]
    }

    /// Block `n` of what the drive shows before the disc has passed: all but
    /// the game.
    pub fn outside(&self, n: u32) -> u32 {
        if n < self.start { n } else { n + self.blocks }
    }

    /// The answer to READ DVD STRUCTURE.
    pub fn sealed(&self, [key, iv]: &[[u8; 16]; 2]) -> Vec<u8> {
        let mut data = [&STRUCTURE_HEADER, &self.sector[..]].concat();
        dvd_auth::encrypt(key, *iv, &mut data[4..][SECRET]);
        data
    }

    fn open(&self, key: &[u8; 16]) -> Option<Vec<Question>> {
        let mut table: [u8; TABLE.end - TABLE.start] = self.sector[TABLE].try_into().unwrap();
        // One block shows most wrong keys, and there are many to try.
        dvd_auth::decrypt(key, [0; 16], &mut table[..16]);
        if !known(table[0]) || !known(table[12]) {
            return None;
        }
        table.copy_from_slice(&self.sector[TABLE]);
        dvd_auth::decrypt(key, [0; 16], &mut table[..TABLE_SECRET]);
        let four = |b: &[u8]| b.try_into().unwrap();
        let entries = table.chunks_exact(12).take(self.sector[COUNT] as usize);
        let questions: Vec<_> =
            entries.map(|e| Question { kind: e[0], id: e[1], asked: four(&e[4..8]), answer: four(&e[8..12]) }).collect();
        questions.iter().all(|q| known(q.kind)).then_some(questions)
    }

    /// Open the table of questions with the key from the console's memory.
    pub fn find_questions(&self, ram: &[u8]) -> Vec<Question> {
        let ram = &ram[..ram.len().min(HYPERVISOR)];
        ram.windows(16).step_by(4).find_map(|key| self.open(key.try_into().unwrap())).unwrap_or_default()
    }

    /// The page that answers the console's, and whether the disc has now
    /// passed.
    pub fn answer(&self, session: &[[u8; 16]; 2], sent: &[u8]) -> Option<(Vec<u8>, bool)> {
        let mut secret: [u8; 16] = sent.get(..16)?.try_into().ok()?;
        dvd_auth::decrypt(&session[0], sent.get(16..32)?.try_into().ok()?, &mut secret);
        let q = self.questions.iter().flatten().find(|q| q.id == secret[5])?;
        // The last question's words are the numbers of the four before it.
        if q.kind != LAST && q.asked != secret[6..10] {
            return None;
        }
        let mut answer = q.answer;
        if q.kind & ANGLE != 0 {
            answer.reverse();
        }
        secret[10..14].copy_from_slice(&answer);
        Some((page(secret, session), q.kind == LAST))
    }
}

/// The answer to a page that asks for an angle. `None` if `sent` has its angle
/// already.
pub fn angle(session: &[[u8; 16]; 2], sent: &[u8], ram: &[u8]) -> Option<Vec<u8>> {
    let mut secret: [u8; 16] = sent.get(..16)?.try_into().ok()?;
    dvd_auth::decrypt(&session[0], session[1], &mut secret);
    if secret[12..14] != CIRCLE.to_be_bytes() {
        return None;
    }
    // An entry of the list: three bytes for each block, two for the angle.
    let blocks = [&secret[3..6], &secret[7..10]].concat();
    let entries = ram[..ram.len().min(HYPERVISOR)].as_chunks::<8>().0.iter().filter(|e| e[..6] == blocks);
    let mut angles = entries.map(|e| u16::from_be_bytes([e[6], e[7]])).filter(|&a| a < CIRCLE);
    // One question is about blocks in no list, and any angle will do.
    secret[12..14].copy_from_slice(&angles.next().unwrap_or(0).to_be_bytes());
    Some(page(secret, session))
}

/// Two tables that let the hypervisor compare pieces of the disc it picks. The
/// first has the hashes of all others, which have those of the pieces.
/// Ours name the first piece of the partition every time.
fn hash_tables(piece: &[u8]) -> Vec<u8> {
    /// The hypervisor reads up to this many pieces in a row, and needs one
    /// more on the disc.
    const PICKED: usize = 12;
    const HEADER: usize = 0x24;
    let hash = |data: &[u8]| xe_crypto::sha1(&[data]).first_chunk::<16>().copied().unwrap();
    let mut second = vec![0; PIECE * BLOCK];
    second.as_chunks_mut().0[..PICKED].fill(hash(piece));
    let mut first = vec![0; PIECE * BLOCK];
    // How far apart picked pieces are, where the second table is, the number of
    // pieces, and how many second tables there are, twice.
    for (at, v) in [(4, 0u32), (0x10, 1), (0x14, PICKED as u32 + 1), (0x18, 1), (0x1C, 1)] {
        first[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    first[HEADER..HEADER + 16].copy_from_slice(&hash(&second));
    [first, second].concat()
}

fn page(secret: [u8; 16], [key, iv]: &[[u8; 16]; 2]) -> Vec<u8> {
    let mut data = [secret, *iv].concat();
    dvd_auth::encrypt(key, *iv, &mut data[..16]);
    data
}

/// The page before the first question. The console takes the vector for
/// everything about this disc from it.
pub fn greeting(session: &[[u8; 16]; 2]) -> Vec<u8> {
    let mut secret = [0; 16];
    [secret[1], secret[3], secret[4]] = [1, 0xE1, 3];
    page(secret, session)
}
