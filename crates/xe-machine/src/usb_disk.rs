//! A USB drive: a high-speed mass storage device that takes SCSI commands in
//! the wrapping of the USB Mass Storage Class, Bulk-Only Transport 1.0.

use std::io::{Read, Result, Write};
use std::time::Instant;

use xe_probe::Track;
use xe_state::State;

use crate::disk_image::{self, DiskImage, SECTOR, Saved};
use crate::pad::Answer;

pub const PACKET: usize = 512;
const IN: u8 = 1;
const OUT: u8 = 2;

/// No vendor's numbers: 0x1209 0x0001 is what pid.codes keeps for tests.
const DEVICE: [u8; 18] = [18, 1, 0, 2, 0, 0, 0, 64, 0x09, 0x12, 1, 0, 0, 1, 1, 2, 3, 1];
#[rustfmt::skip]
const CONFIGURATION: [u8; 32] = [
    9, 2, 32, 0, 1, 1, 0, 0x80, 250,
    9, 4, 0, 0, 2, 8, 6, 0x50, 0,
    7, 5, 0x80 | IN, 2, 0, 2, 0,
    7, 5, OUT, 2, 0, 2, 0,
];
/// The same for a bus of the other speed, which it never runs at.
const QUALIFIER: [u8; 10] = [10, 6, 0, 2, 0, 0, 0, 64, 1, 0];

/// Sense key, additional code and its qualifier.
type Sense = [u8; 3];
const FINE: Sense = [0; 3];
const UNKNOWN_COMMAND: Sense = [5, 0x20, 0];
const PAST_THE_END: Sense = [5, 0x21, 0];
const BAD_FIELD: Sense = [5, 0x24, 0];
const READ_FAILED: Sense = [3, 0x11, 0];
const WRITE_FAILED: Sense = [3, 0x0C, 0];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Stage {
    #[default]
    Command,
    In,
    Out,
    Status,
}

impl State for Stage {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        (*self as u8).save(w)
    }
    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        use Stage::*;
        let mut n = 0u8;
        n.load(r)?;
        *self = *[Command, In, Out, Status].get(n as usize).ok_or(xe_state::bad("not written by this build"))?;
        Ok(())
    }
}

#[derive(Default)]
struct Device {
    address: u8,
    /// The address takes effect after the status stage.
    next_address: u8,
    configuration: u8,
    /// The control request being answered, and what is left of the answer.
    request: [u8; 8],
    answer: Vec<u8>,
    refused: bool,
    halted_in: bool,
    halted_out: bool,
    stage: Stage,
    tag: u32,
    /// Bytes the host still expects to be moved.
    left: u32,
    data: Vec<u8>,
    pos: usize,
    /// The sector that data from the host goes to, if it goes anywhere.
    target: Option<u64>,
    failed: bool,
    sense: Sense,
}

#[derive(Default)]
pub struct UsbDisk {
    pub image: Option<DiskImage>,
    device: Device,
    pub trouble: Vec<String>,
    pub commands: u64,
    pub read_bytes: u64,
    pub written_bytes: u64,
    /// As in [`crate::ata::Port`].
    pub host_nanos: u64,
    pub host_longest: u64,
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes(b[..4].try_into().unwrap())
}

impl UsbDisk {
    pub fn address(&self) -> u8 {
        self.device.address
    }

    pub fn reset(&mut self) {
        self.device = Device::default();
    }

    fn string(&self, n: u8) -> Option<Vec<u8>> {
        let serial = self.image.as_ref().map_or(&[][..], |i| &i.serial);
        let text = match n {
            0 => return Some(vec![4, 3, 9, 4]),
            1 => "xbox-eos".into(),
            2 => "USB drive".into(),
            3 => String::from_utf8_lossy(serial).to_uppercase(),
            _ => return None,
        };
        let mut out = vec![0, 3];
        out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        out[0] = out.len() as u8;
        Some(out)
    }

    /// What it says about itself: the descriptor of the device, and those of the
    /// maker, the product and the serial number.
    pub fn description(&self) -> Vec<u8> {
        (1..=3).fold(DEVICE.to_vec(), |all, n| [all, self.string(n).unwrap_or_default()].concat())
    }

    pub fn setup(&mut self, data: &[u8]) -> Answer {
        let Ok(r): std::result::Result<[u8; 8], _> = data.try_into() else { return Answer::Stall };
        self.device.request = r;
        let answer = match (r[0], r[1]) {
            (0x80, 6) => match r[3] {
                1 => Some(DEVICE.to_vec()),
                2 => Some(CONFIGURATION.to_vec()),
                3 => self.string(r[2]),
                6 => Some(QUALIFIER.to_vec()),
                7 => {
                    let mut other = CONFIGURATION.to_vec();
                    other[1] = 7;
                    Some(other)
                }
                _ => None,
            },
            (0x80, 0) | (0x81, 0) => Some(vec![0, 0]),
            (0x82, 0) => Some(vec![if r[4] & 0x80 != 0 { self.device.halted_in } else { self.device.halted_out } as u8, 0]),
            (0x80, 8) => Some(vec![self.device.configuration]),
            (0x81, 10) => Some(vec![0]),
            // GET MAX LUN: only the first.
            (0xA1, 0xFE) => Some(vec![0]),
            _ => (r[0] & 0x80 == 0 && self.act(r)).then(Vec::new),
        };
        self.device.refused = answer.is_none();
        self.device.answer = answer.unwrap_or_default();
        self.device.answer.truncate(u16::from_le_bytes([r[6], r[7]]) as usize);
        Answer::Taken
    }

    fn act(&mut self, r: [u8; 8]) -> bool {
        let d = &mut self.device;
        match (r[0], r[1]) {
            (0, 5) => d.next_address = r[2],
            (0, 9) => d.configuration = r[2],
            (2, 1) if r[4] & 0x80 != 0 => d.halted_in = false,
            (2, 1) => d.halted_out = false,
            (2, 3) if r[4] & 0x80 != 0 => d.halted_in = true,
            (2, 3) => d.halted_out = true,
            (0, 1 | 3) | (1, 11) => {}
            // The reset of the bulk-only transport.
            (0x21, 0xFF) => d.stage = Stage::Command,
            _ => return false,
        }
        true
    }

    /// The host asks for up to `size` bytes. Less than that ends its transfer.
    pub fn input(&mut self, endpoint: u8, size: usize) -> Answer {
        let d = &mut self.device;
        match (endpoint, d.stage) {
            (0, _) if d.refused => Answer::Stall,
            (0, _) if d.request[0] & 0x80 != 0 => {
                let rest = d.answer.split_off(size.min(d.answer.len()));
                Answer::Data(std::mem::replace(&mut d.answer, rest))
            }
            (0, _) => {
                d.address = d.next_address;
                Answer::Data(Vec::new())
            }
            (IN, _) if d.halted_in => Answer::Stall,
            (IN, Stage::In) => {
                let now = size.min(d.data.len() - d.pos);
                if now == 0 {
                    d.halted_in = true;
                    d.stage = Stage::Status;
                    return Answer::Stall;
                }
                let part = d.data[d.pos..][..now].to_vec();
                d.pos += now;
                d.left -= now as u32;
                if d.left == 0 || !now.is_multiple_of(PACKET) {
                    d.stage = Stage::Status;
                }
                Answer::Data(part)
            }
            (IN, Stage::Status) => {
                let mut status = b"USBS".to_vec();
                status.extend(d.tag.to_le_bytes());
                status.extend(d.left.to_le_bytes());
                status.push(d.failed as u8);
                status.truncate(size);
                d.stage = Stage::Command;
                Answer::Data(status)
            }
            _ => Answer::NotReady,
        }
    }

    pub fn output(&mut self, endpoint: u8, data: &[u8]) -> Answer {
        let d = &mut self.device;
        match (endpoint, d.stage) {
            (0, _) => Answer::Taken,
            (OUT, _) if d.halted_out => Answer::Stall,
            (OUT, Stage::Command) => {
                if data.len() != 31 || !data.starts_with(b"USBC") {
                    (d.halted_in, d.halted_out) = (true, true);
                    return Answer::Stall;
                }
                self.command(data);
                Answer::Taken
            }
            (OUT, Stage::Out) => {
                d.data.extend(data);
                d.left = d.left.saturating_sub(data.len() as u32);
                if d.left == 0 {
                    self.written();
                }
                Answer::Taken
            }
            _ => Answer::NotReady,
        }
    }

    fn command(&mut self, wrapper: &[u8]) {
        self.commands += 1;
        let word = |at: usize| u32::from_le_bytes(wrapper[at..at + 4].try_into().unwrap());
        let (tag, left, to_host) = (word(4), word(8), wrapper[12] & 0x80 != 0);
        let d = &mut self.device;
        (d.tag, d.left, d.pos, d.target) = (tag, left, 0, None);
        d.data.clear();
        let reply = self.scsi(wrapper[15..31].try_into().unwrap());
        let d = &mut self.device;
        d.failed = reply.is_err();
        match reply {
            Ok(data) => d.data = data,
            Err(sense) => d.sense = sense,
        }
        d.data.truncate(left as usize);
        d.stage = match (left, to_host) {
            (0, _) => Stage::Status,
            (_, true) => Stage::In,
            (_, false) => Stage::Out,
        };
    }

    /// Run a command: the data for the host, or what is wrong with it. Data
    /// from the host comes later.
    fn scsi(&mut self, cdb: [u8; 16]) -> std::result::Result<Vec<u8>, Sense> {
        let Some(image) = &mut self.image else { return Err(UNKNOWN_COMMAND) };
        let sectors = image.sectors;
        let last = u32::try_from(sectors - 1).unwrap_or(u32::MAX);
        let range = |count: u32| {
            let lba = be32(&cdb[2..]) as u64;
            if lba + count as u64 > sectors { Err(PAST_THE_END) } else { Ok((lba, count as usize * SECTOR)) }
        };
        let short = u16::from_be_bytes([cdb[7], cdb[8]]) as u32;
        let long = be32(&cdb[6..]);
        match cdb[0] {
            // TEST UNIT READY, START STOP UNIT, PREVENT REMOVAL.
            0x00 | 0x1B | 0x1E => Ok(Vec::new()),
            0x03 => {
                let [key, code, qualifier] = std::mem::replace(&mut self.device.sense, FINE);
                let mut s = vec![0; 18];
                (s[0], s[2], s[7], s[12], s[13]) = (0x70, key, 10, code, qualifier);
                Ok(s)
            }
            // INQUIRY, without pages of vital product data.
            0x12 if cdb[1] & 1 != 0 => Err(BAD_FIELD),
            0x12 => {
                let mut s = vec![0, 0, 4, 2, 31, 0, 0, 0];
                s.extend(b"XBOX-EOSUSB DRIVE       1.00");
                s.truncate(cdb[4] as usize);
                Ok(s)
            }
            // MODE SENSE: no pages, and no write protection.
            0x1A => Ok(vec![3, 0, 0, 0]),
            0x5A => Ok(vec![0, 6, 0, 0, 0, 0, 0, 0]),
            // READ FORMAT CAPACITIES: formatted.
            0x23 => {
                let mut s = vec![0, 0, 0, 8];
                s.extend(last.saturating_add(1).to_be_bytes());
                s.extend([2, 0, 2, 0]);
                Ok(s)
            }
            0x25 => Ok([last.to_be_bytes(), (SECTOR as u32).to_be_bytes()].concat()),
            0x28 | 0xA8 => {
                let (lba, len) = range(if cdb[0] == 0x28 { short } else { long })?;
                let mut data = vec![0; len.min(self.device.left as usize).next_multiple_of(SECTOR)];
                match self.timed(|i| i.read(lba, &mut data)) {
                    Ok(()) => {
                        self.read_bytes += data.len() as u64;
                        Ok(data)
                    }
                    Err(e) => Err(self.broken("reading", lba, e, READ_FAILED)),
                }
            }
            0x2A | 0xAA => {
                let (lba, _) = range(if cdb[0] == 0x2A { short } else { long })?;
                self.device.target = Some(lba);
                Ok(Vec::new())
            }
            0x2F => range(short).map(|_| Vec::new()),
            0x35 => match self.timed(DiskImage::flush) {
                Ok(()) => Ok(Vec::new()),
                Err(e) => Err(self.broken("flushing", 0, e, WRITE_FAILED)),
            },
            _ => Err(UNKNOWN_COMMAND),
        }
    }

    fn written(&mut self) {
        self.device.stage = Stage::Status;
        let Some(lba) = self.device.target.take() else { return };
        let data = std::mem::take(&mut self.device.data);
        self.written_bytes += data.len() as u64;
        if let Err(e) = self.timed(|i| i.write(lba, &data)) {
            self.device.failed = true;
            self.device.sense = self.broken("writing", lba, e, WRITE_FAILED);
        }
    }

    fn broken(&mut self, what: &str, lba: u64, e: std::io::Error, sense: Sense) -> Sense {
        self.trouble.push(format!("USB drive: {what} sector {lba:#x}: {e}"));
        sense
    }

    fn timed(&mut self, work: impl FnOnce(&mut DiskImage) -> Result<()>) -> Result<()> {
        let Some(image) = &mut self.image else { return Ok(()) };
        let began = Instant::now();
        let done = work(image);
        let ended = Instant::now();
        xe_probe::record(Track::Drives, "Reads or writes", began, ended);
        let took = (ended - began).as_nanos() as u64;
        self.host_nanos += took;
        self.host_longest = self.host_longest.max(took);
        done
    }
}

xe_state::state!(Device {
    address,
    next_address,
    configuration,
    request,
    answer,
    refused,
    halted_in,
    halted_out,
    stage,
    tag,
    left,
    data,
    pos,
    target,
    failed,
    sense,
});

impl State for UsbDisk {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        self.device.save(w)?;
        disk_image::save(&self.image, w)
    }
    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        Self::load_slice(std::slice::from_mut(self), r)
    }
    /// The drives can be in other ports now: one that was pulled out goes back into
    /// whichever is free. They move to where the state had them.
    fn load_slice(disks: &mut [Self], r: &mut dyn Read) -> Result<()> {
        for n in 0..disks.len() {
            disks[n].device.load(r)?;
            let d = &disks[n].device;
            let rest = d.data.len().checked_sub(d.pos).ok_or(xe_state::bad("damaged"))?;
            if d.stage == Stage::In && rest > d.left as usize {
                return Err(xe_state::bad("damaged"));
            }
            let saved: Option<Saved> = xe_state::read(r)?;
            // Of equals the last is taken, which is to be the one in this port.
            let best = (n..disks.len()).rev().max_by_key(|&i| Saved::fits(&saved, &disks[i].image));
            if let Some(other) = best.filter(|&i| i != n) {
                let image = disks[other].image.take();
                disks[other].image = std::mem::replace(&mut disks[n].image, image);
            }
            disk_image::resume(&mut disks[n].image, saved, "USB drive")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_damaged_state_is_refused() {
        for (len, pos, left, fine) in [(8, 3, 5, true), (8, 9, 5, false), (8, 3, 4, false)] {
            let device = Device { stage: Stage::In, data: vec![0; len], pos, left, ..Default::default() };
            let mut state = Vec::new();
            UsbDisk { device, ..Default::default() }.save(&mut state).unwrap();
            assert_eq!(UsbDisk::default().load(&mut &state[..]).is_ok(), fine);
        }
    }
}
