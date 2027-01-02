//! The audio output controller: two DMA channels that play rings of
//! buffers, the first to the analog output and the second to the digital
//! one.
//!
//! Each channel is an AC'97 bus master with its registers packed into
//! 32-bit little-endian words (offsets, bit meanings and the ring's rules
//! match Intel's ICH description, which the kernel's driver and the Linux
//! port both fit):
//! - +0 physical address of 32 descriptors: buffer address, then length in
//!   bytes with bit 31 asking for an interrupt when it is done.
//! - +4 the descriptor being played, the last valid one in bits 8..13, and
//!   the bytes left in bits 16..32.
//! - +8 status in the low half (writing ones clears), control in the top
//!   byte.
//! - +C output format: not modelled, stored only. The kernel programs the
//!   same 48 kHz 16-bit little-endian stereo as the open-source drivers.
//!
//! The digital channel carries an encoded bitstream when the console is set
//! up for one, so only the analog channel is heard.

use crate::dma::Dma;

pub const BASE: u64 = 0x200_EA00_1600;
pub const SPAN: u64 = 0x20;
/// PCI bridge interrupt.
pub const IRQ: u64 = 12;

pub const SAMPLE_RATE: u32 = 48_000;
/// 48 kHz against the 50 MHz time base: 3 frames in 3125 ticks.
const FRAMES: u64 = 3;
const TICKS: u64 = 3125;
const FRAME_BYTES: u32 = 4;

mod status {
    pub const HALTED: u32 = 1;
    pub const LAST_DONE: u32 = 1 << 2;
    pub const DONE: u32 = 1 << 3;
    pub const FIFO: u32 = 1 << 4;
}

mod control {
    pub const RUN: u32 = 1 << 24;
    pub const RESET: u32 = 1 << 25;
    pub const LAST_IRQ: u32 = 1 << 26;
    pub const FIFO_IRQ: u32 = 1 << 27;
    pub const DONE_IRQ: u32 = 1 << 28;
    pub const IRQS: u32 = LAST_IRQ | FIFO_IRQ | DONE_IRQ;
}

const NOTIFY: u32 = 1 << 31;

#[derive(Debug, Clone, Default)]
struct Channel {
    ring: u32,
    index: u32,
    last: u32,
    control: u32,
    /// Interrupt conditions; the halted bit is worked out when read.
    status: u32,
    format: u32,
    /// Played the last valid buffer and waits for a new last index.
    starved: bool,
    /// The descriptor at `index` has been read into the fields below.
    loaded: bool,
    at: u32,
    left: u32,
    notify: bool,
}

impl Channel {
    fn playing(&self) -> bool {
        self.control & control::RUN != 0 && !self.starved
    }

    fn asserted(&self) -> bool {
        [(status::LAST_DONE, control::LAST_IRQ), (status::FIFO, control::FIFO_IRQ), (status::DONE, control::DONE_IRQ)]
            .iter()
            .any(|&(s, c)| self.status & s != 0 && self.control & c != 0)
    }

    fn read(&self, reg: u64) -> u32 {
        match reg {
            0x0 => self.ring,
            0x4 => self.index | self.last << 8 | self.left << 16,
            0x8 => self.control | self.status | if self.playing() { 0 } else { status::HALTED },
            _ => self.format,
        }
    }

    fn write(&mut self, reg: u64, v: u32) {
        match reg {
            0x0 => self.ring = v & !7,
            0x4 => {
                self.last = v >> 8 & 31;
                if self.starved && self.last != self.index {
                    self.starved = false;
                    self.index = (self.index + 1) & 31;
                }
            }
            0x8 => {
                self.status &= !v;
                self.control = v & (control::IRQS | control::RUN);
                if v & control::RESET != 0 {
                    *self = Channel { control: v & control::IRQS, format: self.format, ..Default::default() };
                }
            }
            _ => self.format = v,
        }
    }

    fn load(&mut self, ram: &mut dyn Dma) {
        let d = (self.ring + 8 * self.index) as usize & (ram.raw().len() - 1) & !7;
        let ram = ram.get(d..d + 8).unwrap();
        let word = |o: usize| u32::from_le_bytes(ram[o..o + 4].try_into().unwrap());
        self.at = word(0) & !3;
        self.left = word(4) & 0xFFFF & !(FRAME_BYTES - 1);
        self.notify = word(4) & NOTIFY != 0;
        self.loaded = true;
    }

    fn finish(&mut self) {
        self.loaded = false;
        if self.notify {
            self.status |= status::DONE;
        }
        if self.index == self.last {
            self.status |= status::LAST_DONE;
            self.starved = true;
        } else {
            self.index = (self.index + 1) & 31;
        }
    }

    /// Play `frames` sample frames, silence where there is nothing to play.
    fn play(&mut self, mut frames: u64, ram: &mut dyn Dma, mut out: Option<&mut Vec<[i16; 2]>>) -> u64 {
        while frames > 0 && self.playing() {
            if !self.loaded {
                self.load(ram);
            }
            let n = frames.min((self.left / FRAME_BYTES) as u64) as u32;
            if let Some(out) = &mut out {
                let at = self.at as usize & (ram.raw().len() - 1);
                let end = (at + (n * FRAME_BYTES) as usize).min(ram.raw().len());
                ram.get(at..end);
                let ram = &*ram.raw();
                out.extend((0..n).map(|i| {
                    let a = (self.at + i * FRAME_BYTES) as usize & (ram.len() - 1);
                    [0, 2].map(|o| i16::from_le_bytes([ram[a + o], ram[a + o + 1]]))
                }));
            }
            self.at = self.at.wrapping_add(n * FRAME_BYTES);
            self.left -= n * FRAME_BYTES;
            // An empty buffer still takes a frame, so a ring of them ends.
            frames -= n.max(1) as u64;
            if n == 0
                && let Some(out) = &mut out
            {
                out.push([0; 2]);
            }
            if self.left == 0 {
                self.finish();
            }
        }
        if let Some(out) = out {
            out.extend(std::iter::repeat_n([0; 2], frames as usize));
        }
        if self.control & control::RUN != 0 { frames } else { 0 }
    }
}

#[derive(Debug, Default)]
pub struct Audio {
    channels: [Channel; 2],
    /// Time toward the next sample frame, in units of 1/FRAMES tick.
    acc: u64,
    line: bool,
    pub irq_request: bool,
    /// Collects the analog output, one entry per sample frame of machine
    /// time, when someone wants it.
    pub out: Option<Vec<[i16; 2]>>,
    /// Sample frames that were silent with the sound on: the console was late, or
    /// had played all it wanted to.
    pub missed: u64,
}

impl Audio {
    pub fn handles(addr: u64) -> bool {
        (BASE..BASE + SPAN).contains(&addr)
    }

    pub fn read(&self, addr: u64) -> u32 {
        self.channels[(addr - BASE) as usize >> 4].read(addr & 0xC)
    }

    pub fn write(&mut self, addr: u64, v: u32) {
        self.channels[(addr - BASE) as usize >> 4].write(addr & 0xC, v);
        // The line is level triggered: whatever this write left pending
        // interrupts again.
        self.line = false;
        self.update();
    }

    fn update(&mut self) {
        let level = self.channels.iter().any(Channel::asserted);
        self.irq_request |= level && !self.line;
        self.line = level;
    }

    /// Ticks until a buffer ends.
    pub fn next_event(&self) -> Option<u64> {
        self.channels
            .iter()
            .filter(|c| c.playing())
            .map(|c| {
                let frames = if c.loaded { (c.left / FRAME_BYTES).max(1) } else { 1 };
                (frames as u64 * TICKS - self.acc).div_ceil(FRAMES)
            })
            .min()
    }

    pub fn tick(&mut self, ticks: u64, ram: &mut dyn Dma) {
        self.acc += ticks * FRAMES;
        let frames = self.acc / TICKS;
        self.acc %= TICKS;
        if frames == 0 {
            return;
        }
        let [analog, digital] = &mut self.channels;
        self.missed += analog.play(frames, ram, self.out.as_mut());
        digital.play(frames, ram, None);
        self.update();
    }
}

xe_state::state!(Channel { ring, index, last, control, status, format, starved, loaded, at, left, notify });
xe_state::state!(Audio { channels, acc, line, irq_request } skip { out, missed });

#[cfg(test)]
mod tests {
    use super::*;

    const RING: usize = 0x100;
    const BUFFERS: usize = 0x1000;
    const LAST: u64 = BASE + 4;
    const CONTROL: u64 = BASE + 8;
    const START: u32 = control::RUN | control::IRQS;

    /// 32 buffers of 4 frames; every sample says which buffer it is from.
    fn ring() -> (Audio, Vec<u8>) {
        let mut ram = vec![0u8; 0x10000];
        for i in 0..32usize {
            let at = BUFFERS + 16 * i;
            ram[RING + 8 * i..][..4].copy_from_slice(&(at as u32).to_le_bytes());
            ram[RING + 8 * i + 4..][..4].copy_from_slice(&(NOTIFY | 16).to_le_bytes());
            for f in 0..4 {
                ram[at + 4 * f..][..2].copy_from_slice(&(100 * i as i16 + f as i16).to_le_bytes());
                ram[at + 4 * f + 2..][..2].copy_from_slice(&(-1 - i as i16).to_le_bytes());
            }
        }
        let mut a = Audio { out: Some(Vec::new()), ..Default::default() };
        a.write(CONTROL, control::RESET);
        a.write(BASE, RING as u32);
        (a, ram)
    }

    fn frames(a: &mut Audio, ram: &mut Vec<u8>, n: u64) -> Vec<i16> {
        for _ in 0..n {
            let t = (TICKS - a.acc).div_ceil(FRAMES);
            a.tick(t, ram);
        }
        a.out.as_mut().unwrap().drain(..).map(|f| f[0]).collect()
    }

    #[test]
    fn plays_the_ring_in_order_and_interrupts_after_each_buffer() {
        let (mut a, mut ram) = ring();
        a.write(LAST, 31 << 8);
        a.write(CONTROL, START);
        assert_eq!(frames(&mut a, &mut ram, 3), [0, 1, 2]);
        assert!(!a.irq_request);
        assert_eq!(a.read(LAST), 4 << 16 | 31 << 8, "one frame left in buffer 0");
        assert_eq!(frames(&mut a, &mut ram, 3), [3, 100, 101]);
        assert!(std::mem::take(&mut a.irq_request));
        assert_eq!(a.read(CONTROL) & 0xFFFF, status::DONE);
        assert_eq!(a.read(LAST) & 31, 1);
        a.write(CONTROL, a.read(CONTROL));
        assert_eq!(a.read(CONTROL), START, "acknowledged and still running");
        assert!(!a.irq_request);
    }

    #[test]
    fn stops_after_the_last_valid_buffer_until_it_moves() {
        let (mut a, mut ram) = ring();
        a.write(LAST, 1 << 8);
        a.write(CONTROL, START);
        assert_eq!(frames(&mut a, &mut ram, 10), [0, 1, 2, 3, 100, 101, 102, 103, 0, 0]);
        assert_eq!(a.read(CONTROL) & 0xFFFF, status::HALTED | status::LAST_DONE | status::DONE);
        assert_eq!(a.read(LAST), 1 << 8 | 1);
        assert_eq!(a.next_event(), None);
        a.write(LAST, 0);
        assert_eq!(frames(&mut a, &mut ram, 2), [200, 201], "goes on with the next one");
        assert_eq!(a.missed, 2);
        a.write(CONTROL, control::IRQS);
        frames(&mut a, &mut ram, 2);
        assert_eq!(a.missed, 2, "it was told to stop");
    }

    #[test]
    fn stopping_holds_the_place_and_reset_loses_it() {
        let (mut a, mut ram) = ring();
        a.write(LAST, 31 << 8);
        a.write(CONTROL, START);
        frames(&mut a, &mut ram, 6);
        a.write(CONTROL, control::IRQS);
        assert_ne!(a.read(CONTROL) & status::HALTED, 0);
        assert_eq!(frames(&mut a, &mut ram, 2), [0, 0]);
        a.write(CONTROL, START);
        assert_eq!(frames(&mut a, &mut ram, 1), [102]);
        a.write(CONTROL, control::IRQS);
        a.write(CONTROL, control::IRQS | control::RESET);
        assert_eq!((a.read(CONTROL), a.read(LAST), a.read(BASE)), (control::IRQS | status::HALTED, 0, 0));
    }

    #[test]
    fn a_buffer_that_ends_while_the_other_channel_is_served_interrupts_again() {
        let (mut a, mut ram) = ring();
        let other = 0x10;
        a.write(BASE + other, RING as u32);
        for c in [0, other] {
            a.write(LAST + c, 31 << 8);
            a.write(CONTROL + c, START);
        }
        frames(&mut a, &mut ram, 4);
        assert!(std::mem::take(&mut a.irq_request));
        let digital = a.read(CONTROL + other);
        a.write(CONTROL, a.read(CONTROL));
        frames(&mut a, &mut ram, 4);
        a.irq_request = false;
        a.write(CONTROL + other, digital);
        assert!(a.irq_request, "the analog buffer is still waiting");
    }

    #[test]
    fn how_time_is_cut_up_does_not_matter() {
        let run = |step: u64| {
            let (mut a, mut ram) = ring();
            a.write(LAST, 31 << 8);
            a.write(CONTROL, START);
            let mut irqs = Vec::new();
            let mut t = 0;
            while t < 48_000 {
                let n = step.min(a.next_event().unwrap()).min(48_000 - t);
                a.tick(n, &mut ram);
                t += n;
                if std::mem::take(&mut a.irq_request) {
                    irqs.push(t);
                    a.write(CONTROL, a.read(CONTROL));
                }
            }
            (irqs, a.out.unwrap()[..46].to_vec())
        };
        let whole = run(u64::MAX);
        assert_eq!(whole.0[..3], [4167, 8334, 12500], "four frames at 48 kHz");
        assert_eq!(run(7), whole);
    }
}
