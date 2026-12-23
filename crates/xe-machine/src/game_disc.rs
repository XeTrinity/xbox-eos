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
//! Worked out from the hypervisor's side of the exchange; the layout of the
//! sector is also described by redumper.

use crate::disc::STRUCTURE_HEADER;
use crate::dvd_auth;
use std::io::{Error, ErrorKind, Result};

/// The mode page that tests the disc.
pub const PAGE: u8 = 0x3E;
pub const SECTOR: usize = 2048;
/// The part of the sector that is sent encrypted with the session key.
const SECRET: std::ops::Range<usize> = 0x11..0x661;
const COUNT: usize = 0x301;
const TABLE: std::ops::Range<usize> = 0x304..0x400;
/// The end of the table is not a whole cipher block, and is left as it is.
const TABLE_SECRET: usize = 240;
/// The hash of everything before it, which Microsoft's signature covers.
const HASH: usize = 0x4CB;
/// Empty on the disc, for older and newer discs. Programs that read discs put
/// what they found out about the drive's answers here.
const NOTES: [std::ops::Range<usize>; 2] = [0x200..0x2D4, 0x20..0xF4];
/// Physical number of a disc's first block.
const FIRST: u32 = 0x3_0000;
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
        let (start, blocks) = place().ok_or_else(|| bad("the security sector is not from this disc, or the image is not of the whole disc"))?;
        Ok(Game { sector, start, blocks, questions: None })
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
        let questions: Vec<_> = entries.map(|e| Question { kind: e[0], id: e[1], asked: four(&e[4..8]), answer: four(&e[8..12]) }).collect();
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
