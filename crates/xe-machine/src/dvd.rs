//! The DVD drive: a packet (ATAPI) device.

use crate::ata::{MICROSECOND, Reply, Task, Unit};
use crate::disc::{BLOCK, Disc};
use crate::dvd_auth;
use xe_state::State;

/// Ticks before the drive starts to answer, and bytes moved in each after
/// that. A tradeoff: like the hard drive it does not take time to seek.
const LATENCY: u64 = 200 * MICROSECOND;
const BYTES_PER_TICK: u64 = 1;

/// Sense key, additional code, qualifier.
type Sense = [u8; 3];
const NOTHING: Sense = [0, 0, 0];
const NO_DISC: Sense = [2, 0x3A, 1];
const NO_DISC_TRAY_OPEN: Sense = [2, 0x3A, 2];
const BAD_COMMAND: Sense = [5, 0x20, 0];
const BAD_ADDRESS: Sense = [5, 0x21, 0];
const BAD_FIELD: Sense = [5, 0x24, 0];
const UNREADABLE: Sense = [3, 0x11, 0];
/// The disc has no key the drive could check: it is not a game.
const NOT_A_GAME: Sense = [5, 0x6F, 1];

/// Mode pages start after a header of this size.
const HEADER: usize = 8;
/// The page with the speed the disc turns at.
const SPEED: u8 = 0x20;
/// The speed at first. The kernel asks again and again while it is 0.
const SPINNING: u8 = 3;
/// Most blocks moved by one command.
const MOST: u32 = 0x100;

const LOG: usize = 512;

pub struct Dvd {
    /// What the drive says it is. The keyvault holds the same bytes, and
    /// the kernel compares them.
    pub inquiry: [u8; 36],
    /// The key shared with the console, from its keyvault.
    pub key: Option<[u8; 16]>,
    pub tray_open: bool,
    pub disc: Option<Disc>,
    /// What to have in the tray instead, as soon as it is open.
    pub next: Option<Option<Disc>>,
    sense: Sense,
    /// What the console set the speed page to.
    speed: Vec<u8>,
    /// The console's questions with the answers a drive gives.
    pub answers: dvd_auth::Answers,
    /// The page the console last sent to test the drive, and the answer.
    answer: Option<(u8, Vec<u8>)>,
    /// Session key and vector.
    session: Option<[[u8; 16]; 2]>,
    /// Host file errors, for the user.
    pub trouble: Vec<String>,
    /// Packets received and the sense key they ended with, for reports.
    pub log: Vec<([u8; 12], u8)>,
}

impl Default for Dvd {
    fn default() -> Self {
        let mut inquiry = [b' '; 36];
        inquiry[..8].copy_from_slice(&[0x05, 0x80, 0x00, 0x32, 0x5B, 0, 0, 0]);
        inquiry[8..23].copy_from_slice(b"XBOX-EOSDVD-ROM");
        Dvd {
            inquiry,
            key: None,
            tray_open: false,
            disc: None,
            next: None,
            sense: NOTHING,
            speed: [&[SPINNING][..], &[0; 9]].concat(),
            answers: Vec::new(),
            answer: None,
            session: None,
            trouble: Vec::new(),
            log: Vec::new(),
        }
    }
}

impl Dvd {
    /// Whether the console and the drive have recognised each other.
    pub fn trusted(&self) -> bool {
        self.session.is_some()
    }

    fn ready(&mut self) -> Result<&mut Disc, Sense> {
        if self.tray_open {
            return Err(NO_DISC_TRAY_OPEN);
        }
        self.disc.as_mut().ok_or(NO_DISC)
    }

    fn read(&mut self, block: u32, count: u32) -> Result<Vec<u8>, Sense> {
        let disc = self.ready()?;
        if block as u64 + count as u64 > disc.blocks as u64 {
            return Err(BAD_ADDRESS);
        }
        if count > MOST {
            return Err(BAD_FIELD);
        }
        let trouble = match disc.read(block, count) {
            Ok(data) => return Ok(data),
            Err(e) => format!("{}: block {block:#x}: {e}", disc.path.display()),
        };
        self.trouble.push(trouble);
        Err(UNREADABLE)
    }

    fn mode_sense(&mut self, code: u8) -> Result<Vec<u8>, Sense> {
        let page = match (code, &self.answer) {
            (SPEED, _) => self.speed.clone(),
            (_, Some((sent, answer))) if *sent == code => answer.clone(),
            (0x3E, _) => {
                self.ready()?;
                return Err(NOT_A_GAME);
            }
            _ => return Err(BAD_FIELD),
        };
        let mut data = vec![0; HEADER];
        data[1] = (HEADER - 2 + 2 + page.len()) as u8;
        data.extend([code, page.len() as u8]);
        data.extend(page);
        Ok(data)
    }

    fn mode_select(&mut self, data: &[u8]) -> Result<(), Sense> {
        let Some(([code, len], page)) = data.get(HEADER..).and_then(|p| p.split_first_chunk()) else { return Ok(()) };
        let page = page.get(..*len as usize).ok_or(BAD_FIELD)?;
        match code & 0x3F {
            SPEED => self.speed = page.to_vec(),
            code @ (dvd_auth::PLAIN | dvd_auth::SPREAD) => {
                let key = self.key.ok_or(BAD_FIELD)?;
                let (session, answer) = dvd_auth::answer(&key, code, page).ok_or(BAD_FIELD)?;
                self.session = Some(session);
                self.answer = Some((code, answer.into_iter().chain([0; 16]).collect()));
            }
            dvd_auth::QUESTION => {
                let [key, iv] = self.session.ok_or(BAD_FIELD)?;
                let mut asked = page.to_vec();
                dvd_auth::decrypt(&key, iv, &mut asked);
                let known = self.answers.iter().find(|[q, _]| asked.starts_with(q)).ok_or(BAD_FIELD)?;
                let mut answer = known.concat();
                dvd_auth::encrypt(&key, iv, &mut answer);
                self.answer = Some((dvd_auth::QUESTION, answer));
            }
            _ => return Err(BAD_FIELD),
        }
        Ok(())
    }

    fn end(&mut self, result: Result<(), Sense>) -> Option<Reply> {
        self.sense = result.err().unwrap_or(NOTHING);
        result.err().map(|[key, ..]| Reply::Fail(key << 4))
    }

    fn note(&mut self, cdb: &[u8; 12]) {
        if self.log.len() == LOG {
            self.log.remove(0);
        }
        self.log.push((*cdb, self.sense[0]));
    }

    fn sense_data(&self) -> Vec<u8> {
        let [key, code, qualifier] = self.sense;
        let mut s = vec![0; 18];
        s[0] = 0x70;
        s[2] = key;
        s[7] = 10;
        s[12] = code;
        s[13] = qualifier;
        s
    }

    fn run(&mut self, cdb: &[u8; 12]) -> Result<Vec<u8>, Sense> {
        let long = |at: usize| u16::from_be_bytes([cdb[at], cdb[at + 1]]) as usize;
        let word = |at: usize| u32::from_be_bytes(cdb[at..at + 4].try_into().unwrap());
        let cut = |mut v: Vec<u8>, n: usize| {
            v.truncate(n);
            v
        };
        match cdb[0] {
            0x00 => self.ready().map(|_| Vec::new()),
            0x03 => Ok(cut(self.sense_data(), cdb[4] as usize)),
            0x12 => Ok(cut(self.inquiry.to_vec(), long(3))),
            0x25 => {
                let last = self.ready()?.blocks - 1;
                Ok([last.to_be_bytes(), (BLOCK as u32).to_be_bytes()].concat())
            }
            0x28 => self.read(word(2), long(7) as u32),
            0xA8 => self.read(word(2), word(6)),
            0x5A => Ok(cut(self.mode_sense(cdb[2] & 0x3F)?, long(7))),
            // The security sector of a game.
            0xAD if cdb[1..7] == [0, 0xFF, 2, 0xFD, 0xFF, 0xFE] => {
                self.ready()?;
                Err(NOT_A_GAME)
            }
            0xAD => {
                self.ready()?;
                Err(BAD_FIELD)
            }
            _ => Err(BAD_COMMAND),
        }
    }
}

impl Unit for Dvd {
    const SIGNATURE: [u8; 4] = [1, 1, 0x14, 0xEB];
    const PACKET: bool = true;

    fn present(&self) -> bool {
        true
    }

    fn command(&mut self, code: u8, _task: &mut Task) -> (Reply, u64) {
        match code {
            0xA0 => (Reply::Packet, 0),
            0xEF | 0xE0..=0xE3 | 0xE6 => (Reply::Done, LATENCY),
            _ => (Reply::Fail(crate::ata::ABORT), LATENCY),
        }
    }

    fn packet(&mut self, cdb: &[u8; 12], task: &mut Task) -> (Reply, u64) {
        let dma = task.feature[0] & 1 != 0;
        if cdb[0] == 0x55 {
            self.note(cdb);
            return (Reply::Out { len: u16::from_be_bytes([cdb[7], cdb[8]]) as usize, dma }, LATENCY);
        }
        let result = self.run(cdb);
        if cdb[0] != 0x03 {
            self.sense = result.as_ref().err().copied().unwrap_or(NOTHING);
        }
        self.note(cdb);
        match result {
            Ok(data) => {
                let ticks = LATENCY + data.len() as u64 / BYTES_PER_TICK;
                (Reply::In { data, dma }, ticks)
            }
            Err([key, ..]) => (Reply::Fail(key << 4), LATENCY),
        }
    }

    fn written(&mut self, data: &[u8]) -> Reply {
        let result = self.mode_select(data);
        let failed = self.end(result);
        if let Some(last) = self.log.last_mut() {
            last.1 = self.sense[0];
        }
        failed.unwrap_or(Reply::Done)
    }
}

impl State for Dvd {
    fn save(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
        self.tray_open.save(w)?;
        self.disc.as_ref().map(|d| d.id).save(w)?;
        self.sense.save(w)?;
        self.speed.save(w)?;
        self.answer.save(w)?;
        self.session.save(w)?;
        self.log.save(w)
    }
    fn load(&mut self, r: &mut dyn std::io::Read) -> std::io::Result<()> {
        self.tray_open.load(r)?;
        let mut disc: Option<[u8; 20]> = None;
        disc.load(r)?;
        match (disc, &self.disc) {
            (Some(id), Some(d)) if d.id == id => {}
            (Some(_), Some(_)) => return Err(xe_state::bad("made with another disc")),
            (Some(_), None) => return Err(xe_state::bad("made with a disc in the drive (--disc), and there is none now")),
            (None, Some(_)) => self.next = Some(self.disc.take()),
            (None, None) => {}
        }
        self.sense.load(r)?;
        self.speed.load(r)?;
        self.answer.load(r)?;
        self.session.load(r)?;
        self.log.load(r)
    }
}
