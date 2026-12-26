//! The hard drive.
//!
//! The kernel only uses a drive whose sector 16 names it (serial, firmware,
//! model, size), carries the hash of the 0xC00 bytes after it and is signed.
//! Microsoft signed that sector for the drives it sold. The images made here
//! have the same sector with a plain note where the signature belongs, and
//! [`crate::hle::HookKind::TrustOwnDisk`] tells the kernel it is valid. A
//! sector without the note goes through the kernel's own check.

use crate::ata::{ABORT, MICROSECOND, Reply, Task, Unit, fast};
use crate::disk_image::{DiskImage, SECTOR};
use xe_state::State;

const MODEL: &str = "XBOX-EOS VIRTUAL DISK";
const FIRMWARE: &str = "1.0";

pub const SECURITY_SECTOR: u64 = 16;
const SIGNATURE_AT: usize = 0x5C;
/// What stands where a signature would.
pub const NOTE: &[u8] = b"xbox-eos made this drive. It is not signed by Microsoft; the emulator accepts it in place of a signature.";

/// The error register's "no such address" and "bad data".
const NOT_FOUND: u8 = 0x10;
const UNCORRECTABLE: u8 = 0x40;

/// Ticks before the drive starts to answer, and bytes moved in each after
/// that (100 MB/s). A tradeoff: seeks are left out, so the drive is quicker
/// than the real ones.
const LATENCY: u64 = 100 * MICROSECOND;
const BYTES_PER_TICK: u64 = 2;

fn padded<const N: usize>(s: &str) -> [u8; N] {
    std::array::from_fn(|i| *s.as_bytes().get(i).unwrap_or(&b' '))
}

/// The sector the kernel identifies the drive by, unsigned.
pub fn security_sector(serial: &[u8; 20], sectors: u64) -> [u8; SECTOR] {
    let mut s = [0; SECTOR];
    s[..20].copy_from_slice(serial);
    s[0x14..0x1C].copy_from_slice(&padded::<8>(FIRMWARE));
    s[0x1C..0x44].copy_from_slice(&padded::<40>(MODEL));
    s[0x44..0x58].copy_from_slice(&xe_crypto::sha1(&[&[0; 0xC00]]));
    s[0x58..0x5C].copy_from_slice(&(sectors as u32).to_le_bytes());
    s[SIGNATURE_AT..SIGNATURE_AT + NOTE.len()].copy_from_slice(NOTE);
    s
}

#[derive(Default)]
pub struct Disk {
    pub image: Option<DiskImage>,
    /// Move data as quickly as [`fast`] says. Not part of a saved state.
    pub fast: bool,
    /// Where the data of the write in progress goes.
    target: u64,
    /// Host file errors, for the user.
    pub trouble: Vec<String>,
}

impl Disk {
    fn identify(d: &DiskImage) -> Vec<u8> {
        let mut w = [0u16; 256];
        let mut text = |at: usize, s: &[u8]| {
            for (i, c) in s.chunks(2).enumerate() {
                w[at + i] = u16::from_be_bytes([c[0], c[1]]);
            }
        };
        text(10, &d.serial);
        text(23, &padded::<8>(FIRMWARE));
        text(27, &padded::<40>(MODEL));
        let small = d.sectors.min(0x0FFF_FFFF);
        w[0] = 0x0040;
        w[1] = 16383;
        w[3] = 16;
        w[6] = 63;
        w[49] = 0x0F00;
        w[50] = 0x4000;
        w[53] = 0x0006;
        w[60] = small as u16;
        w[61] = (small >> 16) as u16;
        w[63] = 0x0007;
        w[64] = 0x0003;
        w[65..69].fill(120);
        w[76] = 0x0002;
        w[80] = 0x00F0;
        w[82] = 0x4020;
        w[83] = 0x7400;
        w[84] = 0x4000;
        w[85] = 0x4020;
        w[86] = 0x3400;
        w[87] = 0x4000;
        w[88] = 0x203F;
        for i in 0..4 {
            w[100 + i] = (d.sectors >> (16 * i)) as u16;
        }
        w.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn failed(&mut self, what: &str, lba: u64, e: std::io::Error) -> Reply {
        self.trouble.push(format!("hard drive: {what} sector {lba:#x}: {e}"));
        Reply::Fail(UNCORRECTABLE)
    }
}

impl Unit for Disk {
    const SIGNATURE: [u8; 4] = [1, 1, 0, 0];
    const PACKET: bool = false;

    fn present(&self) -> bool {
        self.image.is_some()
    }

    fn command(&mut self, code: u8, task: &mut Task) -> (Reply, u64) {
        let Some(image) = &mut self.image else { return (Reply::Fail(ABORT), 0) };
        let long = matches!(code, 0x24 | 0x25 | 0x34 | 0x35 | 0x42 | 0xEA);
        let [low, mid, high] = task.lba;
        let mut lba = u32::from_le_bytes([low[0], mid[0], high[0], 0]) as u64;
        let sectors = if long {
            lba |= (u32::from_le_bytes([low[1], mid[1], high[1], 0]) as u64) << 24;
            match u16::from_le_bytes(task.count) as usize {
                0 => 0x1_0000,
                n => n,
            }
        } else {
            lba |= (task.device as u64 & 0xF) << 24;
            match task.count[0] as usize {
                0 => 0x100,
                n => n,
            }
        };
        let bytes = sectors * SECTOR;
        let ticks = if self.fast { fast(bytes) } else { LATENCY + bytes as u64 / BYTES_PER_TICK };
        let dma = matches!(code, 0x25 | 0x35 | 0xC8 | 0xCA);
        match code {
            // READ, READ EXT, READ DMA EXT, READ DMA; the same for WRITE;
            // READ VERIFY and its EXT.
            0x20 | 0x24 | 0x25 | 0xC8 | 0x30 | 0x34 | 0x35 | 0xCA | 0x40 | 0x42 => {
                if lba + sectors as u64 > image.sectors {
                    return (Reply::Fail(NOT_FOUND), LATENCY);
                }
                match code {
                    0x40 | 0x42 => (Reply::Done, LATENCY),
                    0x30 | 0x34 | 0x35 | 0xCA => {
                        self.target = lba;
                        (Reply::Out { len: sectors * SECTOR, dma }, ticks)
                    }
                    _ => {
                        let mut data = vec![0; sectors * SECTOR];
                        match image.read(lba, &mut data) {
                            Ok(()) => (Reply::In { data, dma }, ticks),
                            Err(e) => (self.failed("reading", lba, e), ticks),
                        }
                    }
                }
            }
            0xEC => (Reply::In { data: Self::identify(image), dma: false }, LATENCY),
            0xE7 | 0xEA => match image.flush() {
                Ok(()) => (Reply::Done, LATENCY),
                Err(e) => (self.failed("flushing", 0, e), LATENCY),
            },
            // SET FEATURES: accept transfer modes and the write cache.
            0xEF if matches!(task.feature[0], 0x02 | 0x03 | 0x82) => (Reply::Done, LATENCY),
            // SEEK, INITIALIZE PARAMETERS, RECALIBRATE, SET MULTIPLE off.
            0x70 | 0x91 | 0x10 => (Reply::Done, LATENCY),
            // STANDBY and IDLE, at once or on a timer, and SLEEP.
            0xE0..=0xE3 | 0xE6 => (Reply::Done, LATENCY),
            // CHECK POWER MODE: always awake.
            0xE5 => {
                task.count[0] = 0xFF;
                (Reply::Done, LATENCY)
            }
            _ => (Reply::Fail(ABORT), LATENCY),
        }
    }

    fn written(&mut self, data: &[u8]) -> (Reply, u64) {
        let Some(image) = &mut self.image else { return (Reply::Fail(ABORT), 1) };
        let reply = match image.write(self.target, data) {
            Ok(()) => Reply::Done,
            Err(e) => self.failed("writing", self.target, e),
        };
        (reply, 1)
    }
}

impl State for Disk {
    fn save(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
        self.image.is_some().save(w)?;
        self.target.save(w)?;
        self.image.as_ref().map_or(Ok(()), |d| d.save(w))
    }
    fn load(&mut self, r: &mut dyn std::io::Read) -> std::io::Result<()> {
        let mut had = false;
        had.load(r)?;
        self.target.load(r)?;
        match (&mut self.image, had) {
            (Some(d), true) => d.load(r),
            (None, false) => Ok(()),
            (None, true) => Err(xe_state::bad("made with a hard drive (--hdd), and there is none now")),
            (Some(_), false) => Err(xe_state::bad("made without a hard drive, so it cannot resume with one")),
        }
    }
}
