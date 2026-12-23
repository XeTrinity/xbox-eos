//! The DVD drive: a packet (ATAPI) device.

use crate::ata::{MICROSECOND, Reply, Task, Unit};
use xe_state::State;

/// Block size of every disc.
pub const BLOCK: usize = 2048;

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
const BAD_FIELD: Sense = [5, 0x24, 0];

const LOG: usize = 512;

pub struct Dvd {
    /// What the drive says it is. The keyvault holds the same bytes, and
    /// the kernel compares them.
    pub inquiry: [u8; 36],
    pub tray_open: bool,
    sense: Sense,
    /// Packets received and the sense key they ended with, for reports.
    pub log: Vec<([u8; 12], u8)>,
}

impl Default for Dvd {
    fn default() -> Self {
        let mut inquiry = [b' '; 36];
        inquiry[..8].copy_from_slice(&[0x05, 0x80, 0x00, 0x32, 0x5B, 0, 0, 0]);
        inquiry[8..23].copy_from_slice(b"XBOX-EOSDVD-ROM");
        Dvd { inquiry, tray_open: false, sense: NOTHING, log: Vec::new() }
    }
}

impl Dvd {
    fn ready(&self) -> Result<(), Sense> {
        if self.tray_open { Err(NO_DISC_TRAY_OPEN) } else { Err(NO_DISC) }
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
            0x25 | 0x28 | 0xA8 | 0xAD => self.ready().map(|_| Vec::new()),
            0x55 | 0x5A => Err(BAD_FIELD),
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
        let result = self.run(cdb);
        if cdb[0] != 0x03 {
            self.sense = result.as_ref().err().copied().unwrap_or(NOTHING);
        }
        if self.log.len() < LOG {
            self.log.push((*cdb, self.sense[0]));
        }
        match result {
            Ok(data) => {
                let ticks = LATENCY + data.len() as u64 / BYTES_PER_TICK;
                (Reply::In { data, dma }, ticks)
            }
            Err([key, ..]) => (Reply::Fail(key << 4), LATENCY),
        }
    }

    fn written(&mut self, _data: &[u8]) -> Reply {
        Reply::Done
    }
}

impl State for Dvd {
    fn save(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
        self.tray_open.save(w)?;
        self.sense.save(w)?;
        self.log.save(w)
    }
    fn load(&mut self, r: &mut dyn std::io::Read) -> std::io::Result<()> {
        self.tray_open.load(r)?;
        self.sense.load(r)?;
        self.log.load(r)
    }
}
