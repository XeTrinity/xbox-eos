//! The DVD drive: a packet (ATAPI) device.

use crate::ata::{MICROSECOND, Reply, Task, Unit, fast};
use crate::disc::{BLOCK, Disc, STRUCTURE_HEADER};
use crate::dvd_auth;
use crate::game_disc;
use crate::host_file::Work;
use xe_state::State;

/// Ticks before the drive starts to answer, and bytes moved in each after
/// that. A tradeoff: like the hard drive it does not take time to seek.
const LATENCY: u64 = 200 * MICROSECOND;
const BYTES_PER_TICK: u64 = 1;

/// Ticks to answer a question about a game disc: a turn of the disc or two.
/// The hypervisor does not count answers that come in under 50 ms.
const MEASURING: u64 = 80_000 * MICROSECOND;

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
    /// Read the disc as quickly as [`fast`] says. Everything else takes as long
    /// as before, since the console times some of it. Not part of a saved state.
    pub fast: bool,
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
    /// The disc has passed the console's test, and the drive shows the game on
    /// it instead of what is around it.
    playing: bool,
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
            fast: false,
            next: None,
            sense: NOTHING,
            speed: [&[SPINNING][..], &[0; 9]].concat(),
            answers: Vec::new(),
            answer: None,
            session: None,
            playing: false,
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

    /// Whether the game on the disc can be read.
    pub fn playing(&self) -> bool {
        self.playing
    }

    pub fn set_tray(&mut self, open: bool) {
        self.tray_open = open;
        self.playing &= !open;
    }

    /// Get what the drive has to know about a game disc out of the console's
    /// memory.
    pub fn find_questions(&mut self, ram: &[u8]) {
        let Some(session) = self.session else { return };
        if let Some((game_disc::ANGLE_PAGE, page)) = &mut self.answer
            && let Some(answer) = game_disc::angle(&session, page, ram)
        {
            *page = answer;
        }
        let Some(game) = self.disc.as_mut().and_then(|d| d.game.as_mut()).filter(|g| g.questions.is_none()) else { return };
        let found = game.find_questions(ram);
        if found.is_empty() {
            self.trouble.push("the console has no key for the questions about this disc".into());
        }
        game.questions = Some(found);
    }

    /// Number of blocks the console can read.
    fn blocks(&mut self) -> Result<u32, Sense> {
        let playing = self.playing;
        let disc = self.ready()?;
        Ok(match &disc.game {
            Some(g) => g.shown(playing, disc.blocks),
            None => disc.blocks,
        })
    }

    fn ready(&mut self) -> Result<&mut Disc, Sense> {
        if self.tray_open {
            return Err(NO_DISC_TRAY_OPEN);
        }
        self.disc.as_mut().ok_or(NO_DISC)
    }

    fn read(&mut self, block: u32, count: u32) -> Result<Work, Sense> {
        if block as u64 + count as u64 > self.blocks()? as u64 {
            return Err(BAD_ADDRESS);
        }
        if count > MOST {
            return Err(BAD_FIELD);
        }
        let playing = self.playing;
        let disc = self.ready()?;
        let path = disc.path.clone();
        let trouble = move |e: std::io::Error| format!("{}: block {block:#x}: {e}", path.display());
        Ok(match &disc.game {
            Some(g) if playing => {
                let (at, made) = (g.start + block, g.made(block, count).to_vec());
                let read = disc.read(at, count - (made.len() / BLOCK) as u32);
                Box::new(move || Ok([read().map_err(trouble)?, made].concat()))
            }
            Some(g) => {
                // With nothing around the game there are empty blocks.
                let one = |b| (b < disc.blocks).then(|| disc.read(b, 1));
                let all: Vec<_> = (block..block + count).map(|b| one(g.outside(b))).collect();
                let all = all.into_iter().map(|read| read.map_or_else(|| Ok(vec![0; BLOCK]), |read| read()));
                Box::new(move || Ok(all.collect::<std::io::Result<Vec<_>>>().map_err(trouble)?.concat()))
            }
            None => {
                let read = disc.read(block, count);
                Box::new(move || read().map_err(trouble))
            }
        })
    }

    fn mode_sense(&mut self, code: u8) -> Result<Vec<u8>, Sense> {
        let page = match (code, &self.answer) {
            (SPEED, _) => self.speed.clone(),
            (_, Some((sent, answer))) if *sent == code => answer.clone(),
            (game_disc::PAGE, _) => {
                self.ready()?.game.as_ref().ok_or(NOT_A_GAME)?;
                game_disc::greeting(&self.session.ok_or(BAD_FIELD)?)
            }
            _ => return Err(BAD_FIELD),
        };
        let mut data = vec![0; HEADER];
        data[1] = (HEADER - 2 + 2 + page.len()) as u8;
        data.extend([code, page.len() as u8]);
        data.extend(page);
        Ok(data)
    }

    /// Returns how many ticks it takes.
    fn mode_select(&mut self, data: &[u8]) -> Result<u64, Sense> {
        let Some(([code, len], page)) = data.get(HEADER..).and_then(|p| p.split_first_chunk()) else { return Ok(1) };
        let page = page.get(..*len as usize).ok_or(BAD_FIELD)?;
        match code & 0x3F {
            SPEED => self.speed = page.to_vec(),
            code @ (dvd_auth::PLAIN | dvd_auth::SPREAD) => {
                let key = self.key.ok_or(BAD_FIELD)?;
                let (session, answer) = dvd_auth::answer(&key, code, page).ok_or(BAD_FIELD)?;
                self.session = Some(session);
                self.answer = Some((code, answer.into_iter().chain([0; 16]).collect()));
            }
            code @ (dvd_auth::QUESTION | dvd_auth::LONG_QUESTION) => {
                let [key, iv] = self.session.ok_or(BAD_FIELD)?;
                let mut asked = page.to_vec();
                dvd_auth::decrypt(&key, iv, &mut asked);
                let known = self.answers.iter().find(|[q, _]| asked.starts_with(q)).ok_or(BAD_FIELD)?;
                let mut answer = known.concat();
                answer.resize(page.len(), 0);
                dvd_auth::encrypt(&key, iv, &mut answer);
                self.answer = Some((code, answer));
            }
            game_disc::PAGE => {
                let session = self.session;
                let game = self.ready()?.game.as_ref().ok_or(NOT_A_GAME)?;
                let (answer, passed) = game.answer(&session.ok_or(BAD_FIELD)?, page).ok_or(BAD_FIELD)?;
                self.answer = Some((game_disc::PAGE, answer));
                self.playing |= passed;
                return Ok(MEASURING);
            }
            // The answer is made from this before the console can ask for it.
            game_disc::ANGLE_PAGE if self.session.is_some() => {
                self.ready()?.game.as_ref().ok_or(NOT_A_GAME)?;
                self.answer = Some((game_disc::ANGLE_PAGE, page.to_vec()));
                return Ok(MEASURING);
            }
            _ => return Err(BAD_FIELD),
        }
        Ok(1)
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
        let cut = |mut v: Vec<u8>, n: usize| {
            v.truncate(n);
            v
        };
        match cdb[0] {
            0x00 => self.ready().map(|_| Vec::new()),
            0x03 => Ok(cut(self.sense_data(), cdb[4] as usize)),
            0x12 => Ok(cut(self.inquiry.to_vec(), long(3))),
            0x25 => {
                let last = self.blocks()? - 1;
                Ok([last.to_be_bytes(), (BLOCK as u32).to_be_bytes()].concat())
            }
            0x5A => Ok(cut(self.mode_sense(cdb[2] & 0x3F)?, long(7))),
            // The security sector of a game.
            0xAD if cdb[1..7] == [0, 0xFF, 2, 0xFD, 0xFF, 0xFE] => {
                let session = self.session;
                let game = self.ready()?.game.as_ref().ok_or(NOT_A_GAME)?;
                Ok(cut(game.sealed(&session.ok_or(BAD_FIELD)?), long(8)))
            }
            0xAD => {
                let known = self.ready()?.structures.iter().find(|(kind, _)| *kind == cdb[7]);
                let data = &known.ok_or(BAD_FIELD)?.1;
                Ok(cut([&STRUCTURE_HEADER, &data[..]].concat(), long(8)))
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
        let word = |at: usize| u32::from_be_bytes(cdb[at..at + 4].try_into().unwrap());
        let count = match cdb[0] {
            0x28 => Some(u16::from_be_bytes([cdb[7], cdb[8]]) as u32),
            0xA8 => Some(word(6)),
            _ => None,
        };
        let result = match count {
            Some(count) => self.read(word(2), count).map(|work| {
                let bytes = count as usize * BLOCK;
                (Reply::Later { work, dma }, if self.fast { fast(bytes) } else { LATENCY + bytes as u64 / BYTES_PER_TICK })
            }),
            None => self.run(cdb).map(|data| {
                let ticks = LATENCY + data.len() as u64 / BYTES_PER_TICK;
                (Reply::In { data, dma }, ticks)
            }),
        };
        if cdb[0] != 0x03 {
            self.sense = result.as_ref().err().copied().unwrap_or(NOTHING);
        }
        self.note(cdb);
        result.unwrap_or_else(|[key, ..]| (Reply::Fail(key << 4), LATENCY))
    }

    fn failed(&mut self, trouble: String) -> u8 {
        self.trouble.push(trouble);
        self.sense = UNREADABLE;
        if let Some(last) = self.log.last_mut() {
            last.1 = self.sense[0];
        }
        self.sense[0] << 4
    }

    fn written(&mut self, data: &[u8]) -> (Reply, u64) {
        let result = self.mode_select(data);
        self.sense = result.err().unwrap_or(NOTHING);
        if let Some(last) = self.log.last_mut() {
            last.1 = self.sense[0];
        }
        match result {
            Ok(ticks) => (Reply::Done, ticks),
            Err([key, ..]) => (Reply::Fail(key << 4), 1),
        }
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
        self.playing.save(w)?;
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
        self.playing.load(r)?;
        self.log.load(r)
    }
}
