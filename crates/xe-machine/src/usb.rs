//! USB: two OHCI + EHCI pairs on the southbridge, one controller plugged into
//! the first port of the first pair, and drives in the ports of the second.
//! Registers and the lists in memory are little-endian and follow OHCI 1.0a
//! and EHCI 1.0, except that the EHCI operational registers start at the base
//! address: the kernel uses no capability registers.
//!
//! A port belongs to EHCI once the kernel sets CONFIGFLAG. The controller is a
//! full-speed device, which EHCI cannot run, so its driver hands the port to
//! OHCI. The drives are high-speed ones and stay. All that they need is EHCI's
//! asynchronous schedule; its periodic one never runs.

use std::path::Path;

use crate::disk_image::DiskImage;
use crate::dma::Dma;
use crate::pad::{Answer, Pad};
use crate::usb_disk::{PACKET, UsbDisk};

/// BAR0 of each controller as the kernel programs them.
pub const OHCI: [u64; 2] = [0x200_EA00_2000, 0x200_EA00_4000];
pub const EHCI: [u64; 2] = [0x200_EA00_3000, 0x200_EA00_5000];
pub const SPAN: u64 = 0x1000;
/// PCI bridge interrupts of the first pair; the second's follow.
pub const OHCI_IRQ: u64 = 4;
pub const EHCI_IRQ: u64 = 5;

/// Time base ticks per USB frame (1 ms).
const FRAME: u64 = 50_000;
const PORTS: usize = 4;
/// Packets one endpoint may move per frame.
const BURST: usize = 16;

/// Drives there can be: the console uses no more than two at a time.
pub const DISKS: usize = 2;
const DISK_HOST: usize = 1;
/// High-speed buses go by eighths of a frame.
const MICROFRAME: u64 = FRAME / 8;
/// Bytes a high-speed bus moves in one: 37 MB/s, about what drives reach on
/// USB 2.0. The other number is for the speed a user can choose instead, as in
/// [`crate::ata::fast`].
const SPEED: [usize; 2] = [9 * PACKET, 200 * PACKET];
/// Microframes without work after which the host looks at its lists only once a
/// frame. Looking more often keeps the CPU threads from running side by side.
const PATIENCE: u32 = 16;

/// OHCI register indices.
mod o {
    pub const CONTROL: usize = 1;
    pub const COMMAND: usize = 2;
    pub const STATUS: usize = 3;
    pub const ENABLE: usize = 4;
    pub const DISABLE: usize = 5;
    pub const HCCA: usize = 6;
    pub const CONTROL_HEAD: usize = 8;
    pub const BULK_HEAD: usize = 10;
    pub const DONE_HEAD: usize = 12;
    pub const INTERVAL: usize = 13;
    pub const NUMBER: usize = 15;
    pub const LS_THRESHOLD: usize = 17;
    pub const DESCRIPTOR_A: usize = 18;
    pub const PORT: usize = 21;
}

/// OHCI interrupt bits.
mod int {
    pub const DONE: u32 = 1 << 1;
    pub const FRAME: u32 = 1 << 2;
    pub const NUMBER: u32 = 1 << 5;
    pub const HUB: u32 = 1 << 6;
    pub const MASTER: u32 = 1 << 31;
}

/// Root hub port status bits: state, then the matching change bits.
mod port {
    pub const CONNECTED: u32 = 1;
    pub const ENABLED: u32 = 1 << 1;
    pub const SUSPENDED: u32 = 1 << 2;
    pub const POWERED: u32 = 1 << 8;
    pub const CONNECTED_CHANGE: u32 = 1 << 16;
    pub const RESET_CHANGE: u32 = 1 << 20;
    pub const CHANGES: u32 = 0x1F_0000;
}

/// EHCI register indices and bits.
mod e {
    pub const COMMAND: usize = 0;
    pub const STATUS: usize = 1;
    pub const ENABLE: usize = 2;
    pub const FRAME: usize = 3;
    pub const LIST: usize = 6;
    pub const CONFIGURED: usize = 16;
    pub const PORT: usize = 17;

    /// Command: running, and with the asynchronous schedule.
    pub const RUN: u32 = 1 | 1 << 5;

    pub const DONE: u32 = 1;
    pub const ERROR: u32 = 1 << 1;
    pub const PORT_CHANGE: u32 = 1 << 2;
    pub const ADVANCED: u32 = 1 << 5;

    pub const CONNECTED: u32 = 1;
    pub const CONNECTED_CHANGE: u32 = 1 << 1;
    pub const ENABLED: u32 = 1 << 2;
    pub const RESET: u32 = 1 << 8;
    /// Line state J: a full-speed device idles like this.
    pub const LINE_J: u32 = 1 << 11;
    pub const POWERED: u32 = 1 << 12;
    /// The port belongs to OHCI.
    pub const COMPANION: u32 = 1 << 13;
}

mod token {
    pub const NO_ANSWER: u32 = 1 << 3;
    pub const HALTED: u32 = 1 << 6;
    pub const ACTIVE: u32 = 1 << 7;
    pub const INTERRUPT: u32 = 1 << 15;
    pub const TOGGLE: u32 = 1 << 31;

    pub fn left(t: u32) -> usize {
        (t >> 16 & 0x7FFF) as usize
    }
}

fn rd(ram: &mut dyn Dma, addr: u32) -> u32 {
    let a = addr as usize;
    ram.get(a..a + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()))
}

fn wr(ram: &mut dyn Dma, addr: u32, v: u32) {
    let a = addr as usize;
    if let Some(b) = ram.get_mut(a..a + 4) {
        b.copy_from_slice(&v.to_le_bytes());
    }
}

#[derive(Debug, Clone, Default)]
pub struct Ohci {
    regs: [u32; 0x80 / 4],
    /// Frames until finished transfers are reported.
    delay: u32,
    /// An enabled interrupt condition appeared.
    irq: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Ehci {
    regs: [u32; 0x80 / 4],
    irq: bool,
}

pub struct Usb {
    ohci: [Ohci; 2],
    ehci: [Ehci; 2],
    acc: u64,
    /// The controller in port 0 of the first pair.
    pub pad: Pad,
    plugged: bool,
    pub disks: [UsbDisk; DISKS],
    /// Whether there has been a drive. Until then nobody waits for the host's lists, and
    /// looking at them would cost speed for nothing.
    had_disk: bool,
    /// Ticks since the host with the drives last looked at its lists, and how
    /// often in a row it found nothing.
    since: u64,
    idle: u32,
    /// Move the drives' data as quickly as [`SPEED`] says. Not part of a saved
    /// state.
    pub fast: bool,
}

impl Default for Usb {
    fn default() -> Self {
        let mut u = Usb {
            ohci: Default::default(),
            ehci: Default::default(),
            acc: 0,
            pad: Pad::default(),
            plugged: false,
            disks: Default::default(),
            had_disk: false,
            since: 0,
            idle: 0,
            fast: false,
        };
        u.ohci.iter_mut().for_each(Ohci::reset);
        u.ehci.iter_mut().for_each(Ehci::reset);
        u
    }
}

/// What a transfer descriptor did in one packet slot.
enum Step {
    /// Moved a packet; more to do.
    Again,
    /// The device was not ready.
    Wait,
    /// Finished, with this condition code.
    Done(u32),
}

impl Ohci {
    fn reset(&mut self) {
        self.regs = [0; 0x80 / 4];
        self.delay = 7;
        self.regs[o::INTERVAL] = 0x2EDF;
        self.regs[o::LS_THRESHOLD] = 0x0628;
        // Ports without power switching.
        self.regs[o::DESCRIPTOR_A] = 0x0200 | PORTS as u32;
        self.regs[o::PORT..o::PORT + PORTS].fill(port::POWERED);
    }

    fn operational(&self) -> bool {
        self.regs[o::CONTROL] >> 6 & 3 == 2
    }

    fn raise(&mut self, bits: u32) {
        self.regs[o::STATUS] |= bits;
        self.irq |= self.regs[o::ENABLE] & int::MASTER != 0 && bits & self.regs[o::ENABLE] != 0;
    }

    fn connect(&mut self, n: usize, on: bool) {
        let p = &mut self.regs[o::PORT + n];
        if (*p & port::CONNECTED != 0) != on {
            *p = *p & !(port::CONNECTED | port::ENABLED) | port::CONNECTED_CHANGE | on as u32;
            self.raise(int::HUB);
        }
    }

    fn read(&self, off: u64) -> u32 {
        match (off / 4) as usize {
            0 => 0x10, // revision 1.0
            o::DISABLE => self.regs[o::ENABLE],
            r => self.regs.get(r).copied().unwrap_or(0),
        }
    }

    /// True when the write reset the device on a port.
    fn write(&mut self, off: u64, v: u32) -> bool {
        let r = (off / 4) as usize;
        match r {
            0 | o::NUMBER | o::DONE_HEAD => {}
            o::COMMAND => {
                if v & 1 != 0 {
                    // The root hub keeps its state through a host reset.
                    let (interval, ports) = (self.regs[o::INTERVAL], self.regs);
                    self.reset();
                    self.regs[o::INTERVAL] = interval;
                    self.regs[o::PORT..o::PORT + PORTS].copy_from_slice(&ports[o::PORT..o::PORT + PORTS]);
                }
                self.regs[r] |= v & !1;
            }
            o::STATUS => {
                self.regs[r] &= !v;
                self.raise(self.regs[o::STATUS]);
            }
            o::ENABLE => {
                self.regs[r] |= v;
                self.raise(self.regs[o::STATUS]);
            }
            o::DISABLE => self.regs[o::ENABLE] &= !v,
            _ if (o::PORT..o::PORT + PORTS).contains(&r) => {
                let p = &mut self.regs[r];
                *p &= !(v & port::CHANGES);
                if v & 1 != 0 {
                    *p &= !port::ENABLED;
                }
                if *p & port::CONNECTED != 0 {
                    if v & port::ENABLED != 0 {
                        *p |= port::ENABLED;
                    }
                    if v & port::SUSPENDED != 0 {
                        *p |= port::SUSPENDED;
                    }
                    if v & 1 << 3 != 0 {
                        *p &= !port::SUSPENDED;
                    }
                    if v & 1 << 4 != 0 {
                        // Port reset, done at once.
                        *p = *p & !port::SUSPENDED | port::ENABLED | port::RESET_CHANGE;
                        self.raise(int::HUB);
                        return true;
                    }
                }
            }
            _ => {
                if let Some(r) = self.regs.get_mut(r) {
                    *r = v;
                }
            }
        }
        false
    }

    /// One millisecond of bus traffic.
    fn frame(&mut self, ram: &mut dyn Dma, mut pad: Option<&mut Pad>) {
        if !self.operational() {
            return;
        }
        let n = (self.regs[o::NUMBER] + 1) & 0xFFFF;
        self.regs[o::NUMBER] = n;
        let hcca = self.regs[o::HCCA] & !0xFF;
        if hcca != 0 {
            wr(ram, hcca + 0x80, n);
        }
        self.raise(int::FRAME | if n & 0x7FFF == 0 { int::NUMBER } else { 0 });
        let control = self.regs[o::CONTROL];
        if control & 1 << 2 != 0 && hcca != 0 {
            let head = rd(ram, hcca + 4 * (n & 31));
            self.list(head, 1, ram, &mut pad);
        }
        for (enable, filled, head) in [(1 << 4, 1 << 1, o::CONTROL_HEAD), (1 << 5, 1 << 2, o::BULK_HEAD)] {
            if control & enable != 0 && self.regs[o::COMMAND] & filled != 0 {
                self.regs[o::COMMAND] &= !filled;
                if self.list(self.regs[head], BURST, ram, &mut pad) {
                    self.regs[o::COMMAND] |= filled;
                }
            }
        }
        if self.regs[o::DONE_HEAD] != 0 {
            if self.delay == 0 && self.regs[o::STATUS] & int::DONE == 0 {
                let others = self.regs[o::STATUS] & self.regs[o::ENABLE] & !int::MASTER != 0;
                wr(ram, hcca + 0x84, self.regs[o::DONE_HEAD] | others as u32);
                self.regs[o::DONE_HEAD] = 0;
                self.delay = 7;
                self.raise(int::DONE);
            } else if self.delay != 7 {
                self.delay = self.delay.saturating_sub(1);
            }
        }
    }

    /// Serve a list of endpoints. True if one of them had something queued.
    fn list(&mut self, mut ed: u32, packets: usize, ram: &mut dyn Dma, pad: &mut Option<&mut Pad>) -> bool {
        let mut busy = false;
        for _ in 0..256 {
            ed &= !15;
            if ed == 0 {
                break;
            }
            let info = rd(ram, ed);
            // Not skipped, and not isochronous.
            if info & 0xC000 == 0 {
                for _ in 0..packets {
                    let (tail, head) = (rd(ram, ed + 4) & !15, rd(ram, ed + 8));
                    if head & 1 != 0 || head & !15 == tail {
                        break;
                    }
                    busy = true;
                    let td = head & !15;
                    match Self::packet(info, ed, td, ram, pad) {
                        Step::Again => {}
                        Step::Wait => break,
                        Step::Done(code) => self.retire(ed, td, code, ram),
                    }
                }
            }
            ed = rd(ram, ed + 12);
        }
        busy
    }

    fn packet(info: u32, ed: u32, td: u32, ram: &mut dyn Dma, pad: &mut Option<&mut Pad>) -> Step {
        let control = rd(ram, td);
        let (at, end) = (rd(ram, td + 4), rd(ram, td + 12));
        // Direction from the endpoint, or from the descriptor: 0 setup,
        // 1 out, 2 in.
        let dir = match info >> 11 & 3 {
            d @ 1..=2 => d,
            _ => control >> 19 & 3,
        };
        let left = match at {
            0 => 0,
            _ if at & !0xFFF == end & !0xFFF => end.wrapping_sub(at).wrapping_add(1),
            _ => 0x1001 + (end & 0xFFF) - (at & 0xFFF),
        } as usize;
        let size = left.min((info >> 16 & 0x7FF) as usize);
        // A buffer may cross into a second page, the one it ends in.
        let byte = |n: usize| {
            let a = (at & 0xFFF) as usize + n;
            if a < 0x1000 { (at & !0xFFF) as usize + a } else { (end & !0xFFF) as usize + a - 0x1000 }
        };
        let Some(pad) = pad.as_deref_mut().filter(|p| p.address as u32 == info & 0x7F) else {
            return Step::Done(5); // device not responding
        };
        let endpoint = (info >> 7 & 15) as u8;
        let answer = if dir == 2 {
            pad.input(endpoint, size)
        } else {
            let data: Vec<u8> = (0..size).map(|n| ram.get(byte(n)..byte(n) + 1).map_or(0, |b| b[0])).collect();
            if dir == 0 { pad.setup(&data, ram) } else { pad.output(endpoint, &data) }
        };
        let moved = match answer {
            Answer::Data(d) => {
                for (n, v) in d.iter().enumerate().take(size) {
                    if let Some(b) = ram.get_mut(byte(n)..byte(n) + 1) {
                        b[0] = *v;
                    }
                }
                d.len().min(size)
            }
            Answer::Taken => size,
            Answer::NotReady => return Step::Wait,
            Answer::Stall => return Step::Done(4),
        };
        // The data toggle alternates; it starts from the endpoint's unless
        // the descriptor sets it.
        let head = rd(ram, ed + 8);
        let toggle = if control >> 25 & 1 != 0 { control >> 24 & 1 } else { head >> 1 & 1 } ^ 1;
        wr(ram, td, control & !(3 << 24) | (2 | toggle) << 24);
        wr(ram, ed + 8, head & !2 | toggle << 1);
        let next = if moved == left { 0 } else { byte(moved) as u32 };
        wr(ram, td + 4, next);
        if moved == left {
            Step::Done(0)
        } else if moved < size {
            // Short: fine if the descriptor allows it.
            Step::Done(if control >> 18 & 1 != 0 { 0 } else { 9 })
        } else {
            Step::Again
        }
    }

    /// Take a finished descriptor off its endpoint and put it on the done
    /// queue. Errors halt the endpoint.
    fn retire(&mut self, ed: u32, td: u32, code: u32, ram: &mut dyn Dma) {
        let control = rd(ram, td);
        wr(ram, td, control & !(0xF << 28) | code << 28);
        let next = rd(ram, td + 8) & !15;
        let head = rd(ram, ed + 8);
        wr(ram, ed + 8, next | head & 2 | (code != 0) as u32);
        wr(ram, td + 8, self.regs[o::DONE_HEAD]);
        self.regs[o::DONE_HEAD] = td;
        let delay = if code != 0 { 0 } else { control >> 21 & 7 };
        self.delay = self.delay.min(delay);
    }
}

impl Ehci {
    fn reset(&mut self) {
        self.regs = [0; 0x80 / 4];
        self.regs[e::COMMAND] = 0x8_0000;
        self.regs[e::PORT..e::PORT + PORTS].fill(e::POWERED | e::COMPANION);
    }

    fn raise(&mut self, bits: u32) {
        self.regs[e::STATUS] |= bits;
        self.irq |= bits & self.regs[e::ENABLE] != 0;
    }

    fn owns(&self, n: usize) -> bool {
        self.regs[e::PORT + n] & e::COMPANION == 0
    }

    fn connect(&mut self, n: usize, on: bool) {
        let p = &mut self.regs[e::PORT + n];
        if (*p & e::CONNECTED != 0) != on {
            *p = *p & !(e::CONNECTED | e::ENABLED | e::LINE_J) | e::CONNECTED_CHANGE | if on { e::CONNECTED | e::LINE_J } else { 0 };
            self.raise(e::PORT_CHANGE);
        }
    }

    fn scheduled(&self) -> bool {
        self.regs[e::COMMAND] & e::RUN == e::RUN
    }

    /// Serve the asynchronous list, moving up to `bytes`. True if there was
    /// something to do.
    fn list(&mut self, mut bytes: usize, ram: &mut dyn Dma, disks: &mut [UsbDisk]) -> bool {
        let first = self.regs[e::LIST] & !31;
        let (mut at, mut busy) = (first, false);
        for _ in 0..64 {
            busy |= self.endpoint(at, &mut bytes, ram, disks);
            let next = rd(ram, at);
            at = next & !31;
            if next & 1 != 0 || at == first {
                break;
            }
        }
        busy
    }

    /// Serve one endpoint. Its transfer in progress lies in its queue head: the
    /// descriptor's address at 12, then a copy of the descriptor itself (next,
    /// next after a short packet, token, five pages).
    fn endpoint(&mut self, head: u32, bytes: &mut usize, ram: &mut dyn Dma, disks: &mut [UsbDisk]) -> bool {
        let info = rd(ram, head + 4);
        let mut busy = false;
        while *bytes > 0 {
            let t = rd(ram, head + 24);
            if t & token::HALTED != 0 {
                break;
            }
            if t & token::ACTIVE == 0 {
                let short = rd(ram, head + 20);
                let next = if token::left(t) != 0 && short & 1 == 0 { short } else { rd(ram, head + 16) };
                let new = rd(ram, (next & !31) + 8);
                if next & 1 != 0 || new & token::ACTIVE == 0 {
                    break;
                }
                let next = next & !31;
                wr(ram, head + 12, next);
                for i in (0..32).step_by(4) {
                    let v = rd(ram, next + i);
                    wr(ram, head + 16 + i, v);
                }
                // Unless told otherwise the endpoint keeps its data toggle.
                if info & 1 << 14 == 0 {
                    wr(ram, head + 24, new & !token::TOGGLE | t & token::TOGGLE);
                }
                continue;
            }
            busy = true;
            if !self.transfer(head, info, t, bytes, ram, disks) {
                break;
            }
        }
        busy
    }

    fn transfer(&mut self, head: u32, info: u32, t: u32, bytes: &mut usize, ram: &mut dyn Dma, disks: &mut [UsbDisk]) -> bool {
        let packet = (info >> 16 & 0x7FF).max(1) as usize;
        let endpoint = (info >> 8 & 15) as u8;
        let left = token::left(t);
        let size = left.min((*bytes).next_multiple_of(packet));
        let mut pages = [0; 5];
        for (i, p) in pages.iter_mut().enumerate() {
            *p = rd(ram, head + 28 + 4 * i as u32);
        }
        let start = (t >> 12 & 7) as usize * 0x1000 + (pages[0] & 0xFFF) as usize;
        let pieces = |len: usize| {
            let mut done = 0;
            std::iter::from_fn(move || {
                let at = start + done;
                let n = (0x1000 - at % 0x1000).min(len - done);
                let page = pages.get(at / 0x1000).filter(|_| n > 0)? & !0xFFF;
                let piece = (page as usize + at % 0x1000, done, n);
                done += n;
                Some(piece)
            })
        };
        let enabled = |n: usize| self.regs[e::PORT + n] & e::ENABLED != 0;
        let mut there = disks.iter_mut().enumerate().filter(|(n, d)| enabled(*n) && d.address() as u32 == info & 0x7F);
        let answer = there.next().map(|(_, disk)| match t >> 8 & 3 {
            1 => disk.input(endpoint, size),
            pid => {
                let mut data = vec![0; size];
                for (at, done, n) in pieces(size) {
                    if let Some(b) = ram.get(at..at + n) {
                        data[done..done + n].copy_from_slice(b);
                    }
                }
                if pid == 2 { disk.setup(&data) } else { disk.output(endpoint, &data) }
            }
        });
        let (moved, short) = match answer {
            Some(Answer::Data(d)) => {
                for (at, done, n) in pieces(d.len().min(size)) {
                    if let Some(b) = ram.get_mut(at..at + n) {
                        b.copy_from_slice(&d[done..done + n]);
                    }
                }
                (d.len(), d.len() < size)
            }
            Some(Answer::Taken) => (size, false),
            Some(Answer::NotReady) => return false,
            Some(Answer::Stall) => {
                self.finish(head, t & !token::ACTIVE | token::HALTED, ram);
                self.raise(e::DONE);
                return true;
            }
            None => {
                self.finish(head, t & !token::ACTIVE | token::HALTED | token::NO_ANSWER, ram);
                self.raise(e::ERROR);
                return true;
            }
        };
        *bytes = bytes.saturating_sub(moved.max(1));
        let end = start + moved;
        let odd = moved.div_ceil(packet).max(1) as u32 & 1;
        let mut t = (t ^ odd << 31) & !(0x7FFF << 16 | 7 << 12) | ((left - moved) as u32) << 16 | ((end / 0x1000).min(4) as u32) << 12;
        wr(ram, head + 28, pages[0] & !0xFFF | (end % 0x1000) as u32);
        if moved == left || short {
            t &= !token::ACTIVE;
            self.finish(head, t, ram);
            if t & token::INTERRUPT != 0 || short {
                self.raise(e::DONE);
            }
        } else {
            wr(ram, head + 24, t);
        }
        true
    }

    /// Tell the driver what became of a transfer, in its own descriptor.
    fn finish(&mut self, head: u32, t: u32, ram: &mut dyn Dma) {
        wr(ram, head + 24, t);
        let descriptor = rd(ram, head + 12) & !31;
        wr(ram, descriptor + 8, t);
    }

    fn read(&self, off: u64) -> u32 {
        let r = (off / 4) as usize;
        let v = self.regs.get(r).copied().unwrap_or(0);
        if r == e::STATUS {
            // Halted mirrors Run/Stop, schedule status follows the enables.
            let command = self.regs[e::COMMAND];
            return v | if command & 1 == 0 { 0x1000 } else { 0 } | (command & 0x30) << 10;
        }
        v
    }

    /// Returns the port whose reset this ends, if the port is this host's.
    fn write(&mut self, off: u64, v: u32) -> Option<usize> {
        let r = (off / 4) as usize;
        match r {
            e::COMMAND if v & 2 != 0 => self.reset(),
            e::COMMAND => {
                self.regs[r] = v & !0x40;
                if v & 0x40 != 0 {
                    self.raise(e::ADVANCED);
                }
            }
            e::STATUS => {
                self.regs[r] &= !(v & 0x3F);
                self.raise(self.regs[e::STATUS]);
            }
            e::ENABLE => {
                self.regs[r] = v;
                self.raise(self.regs[e::STATUS]);
            }
            e::CONFIGURED => {
                self.regs[r] = v & 1;
                for p in &mut self.regs[e::PORT..e::PORT + PORTS] {
                    *p = *p & !e::COMPANION | if v & 1 == 0 { e::COMPANION } else { 0 };
                }
            }
            _ if (e::PORT..e::PORT + PORTS).contains(&r) => {
                let keep = e::POWERED | e::COMPANION | e::RESET;
                let p = &mut self.regs[r];
                let ends = *p & !v & e::RESET != 0 && *p & e::CONNECTED != 0;
                *p = *p & !keep & !(v & e::CONNECTED_CHANGE) | v & keep;
                if v & e::ENABLED == 0 || v & e::RESET != 0 {
                    *p &= !e::ENABLED;
                }
                return ends.then_some(r - e::PORT);
            }
            _ => {
                if let Some(r) = self.regs.get_mut(r) {
                    *r = v;
                }
            }
        }
        None
    }
}

impl Usb {
    pub fn handles(addr: u64) -> bool {
        OHCI.iter().chain(EHCI.iter()).any(|&b| (b..b + SPAN).contains(&addr))
    }

    pub fn read(&mut self, addr: u64) -> u32 {
        for i in 0..2 {
            if (OHCI[i]..OHCI[i] + SPAN).contains(&addr) {
                return self.ohci[i].read(addr - OHCI[i]);
            }
            if (EHCI[i]..EHCI[i] + SPAN).contains(&addr) {
                return self.ehci[i].read(addr - EHCI[i]);
            }
        }
        0
    }

    pub fn write(&mut self, addr: u64, v: u32) {
        for i in 0..2 {
            if (OHCI[i]..OHCI[i] + SPAN).contains(&addr) && self.ohci[i].write(addr - OHCI[i], v) && i == 0 {
                self.pad.reset();
            }
            if (EHCI[i]..EHCI[i] + SPAN).contains(&addr)
                && let Some(n) = self.ehci[i].write(addr - EHCI[i], v)
                && let Some(disk) = self.disks.get_mut(n).filter(|_| i == DISK_HOST)
            {
                // Only a high-speed device gets the port enabled.
                disk.reset();
                self.ehci[i].regs[e::PORT + n] |= e::ENABLED;
            }
        }
        self.attach();
    }

    /// Plug the controller in or pull it out.
    pub fn plug(&mut self, on: bool) {
        self.plugged = on;
        self.attach();
    }

    pub fn plugged(&self) -> bool {
        self.plugged
    }

    /// Plug a drive in, or give it back if there is one in every port.
    pub fn plug_drive(&mut self, image: DiskImage) -> Result<(), DiskImage> {
        let Some(free) = self.disks.iter_mut().find(|d| d.image.is_none()) else { return Err(image) };
        free.reset();
        free.image = Some(image);
        self.attach();
        Ok(())
    }

    /// Pull a drive out. Nothing is held back that its file does not have yet.
    pub fn pull_drive(&mut self, path: &Path) -> Option<DiskImage> {
        let disk = self.disks.iter_mut().find(|d| d.image.as_ref().is_some_and(|i| i.path == path))?;
        disk.reset();
        let image = disk.image.take();
        self.idle = 0;
        self.attach();
        image
    }

    /// Show the controller to whichever host owns its port, and the drives to
    /// the one that is quick enough.
    fn attach(&mut self) {
        let high = self.ehci[0].owns(0);
        self.ehci[0].connect(0, self.plugged && high);
        self.ohci[0].connect(0, self.plugged && !high);
        self.had_disk |= self.disks.iter().any(|d| d.image.is_some());
        let host = &mut self.ehci[DISK_HOST];
        for (n, d) in self.disks.iter().enumerate() {
            host.connect(n, d.image.is_some() && host.owns(n));
        }
    }

    fn step(&self) -> Option<u64> {
        // What is asked of a drive that was pulled out has to fail, whenever that is.
        let on = self.ehci[DISK_HOST].scheduled() && self.had_disk;
        on.then_some(if self.idle < PATIENCE { MICROFRAME } else { FRAME })
    }

    /// Ticks until the next frame. None while no host is running.
    pub fn next_event(&self) -> Option<u64> {
        let frame = self.ohci.iter().any(Ohci::operational).then(|| FRAME - self.acc);
        let step = self.step().map(|s| s.saturating_sub(self.since).max(1));
        frame.into_iter().chain(step).min()
    }

    pub fn tick(&mut self, ticks: u64, ram: &mut dyn Dma) {
        self.since += ticks;
        while let Some(step) = self.step().filter(|&s| s <= self.since) {
            self.since -= step;
            let busy = self.ehci[DISK_HOST].list(SPEED[self.fast as usize], ram, &mut self.disks);
            self.idle = if busy { 0 } else { self.idle.saturating_add(1) };
        }
        if self.step().is_none() {
            self.since = 0;
        }
        if !self.ehci[DISK_HOST].scheduled() {
            self.idle = 0;
        }
        self.acc += ticks;
        while self.acc >= FRAME {
            self.acc -= FRAME;
            for (i, h) in self.ohci.iter_mut().enumerate() {
                let on = i == 0 && h.regs[o::PORT] & port::ENABLED != 0;
                h.frame(ram, on.then_some(&mut self.pad));
            }
            for h in &mut self.ehci {
                h.regs[e::FRAME] = (h.regs[e::FRAME] + 8 * (h.regs[e::COMMAND] & 1)) & 0x3FFF;
            }
        }
    }

    /// Bridge interrupts to raise.
    pub fn take_irqs(&mut self) -> [Option<u64>; 4] {
        let mut take = |i: usize| {
            let (line, base) = if i < 2 { (&mut self.ohci[i].irq, OHCI_IRQ) } else { (&mut self.ehci[i - 2].irq, EHCI_IRQ) };
            std::mem::take(line).then_some(base + 2 * (i as u64 & 1))
        };
        [take(0), take(1), take(2), take(3)]
    }
}

xe_state::state!(Ohci { regs, delay, irq });
xe_state::state!(Ehci { regs, irq });
xe_state::state!(Usb { ohci, ehci, acc, pad, plugged, disks, had_disk, since, idle } skip { fast });

#[cfg(test)]
mod tests {
    use super::*;
    use xe_state::State;

    const HCCA: u32 = 0x1000;
    const ED: u32 = 0x2000;
    const TD: u32 = 0x3000;
    const BUF: u32 = 0x4000;

    fn put(ram: &mut Vec<u8>, at: u32, words: &[u32]) {
        for (n, &w) in words.iter().enumerate() {
            wr(ram, at + 4 * n as u32, w);
        }
    }

    /// Bring the hosts up as the kernel does and hand the port to OHCI.
    fn started() -> (Usb, Vec<u8>) {
        let mut u = Usb::default();
        u.write(EHCI[0] + 0x40, 1);
        u.write(EHCI[0] + 8, 0x3F);
        for (r, v) in [(8, 1), (0x18, HCCA), (4, 0xBD), (0x10, 0x8000_0062), (0x20, ED)] {
            u.write(OHCI[0] + r, v);
        }
        (u, vec![0; 0x1_0000])
    }

    #[test]
    fn a_new_device_goes_from_ehci_to_ohci() {
        let (mut u, _) = started();
        assert_eq!(u.take_irqs(), [None; 4]);
        u.plug(true);
        assert_eq!(u.take_irqs(), [None, None, Some(5), None]);
        let p = u.read(EHCI[0] + 0x44);
        assert_eq!(p & 0xC03, 0x803, "connected, changed, full speed");
        u.write(EHCI[0] + 0x44, p | 1 << 13);
        assert_eq!(u.read(EHCI[0] + 0x44) & 1, 0);
        assert_eq!(u.take_irqs()[0], Some(4));
        assert_eq!(u.read(OHCI[0] + 0x54), 0x1_0101);
        u.write(OHCI[0] + 0x54, 1 << 4);
        assert_eq!(u.read(OHCI[0] + 0x54), 0x11_0103);
    }

    #[test]
    fn a_control_transfer_reads_the_device_descriptor() {
        let (mut u, mut ram) = started();
        u.write(EHCI[0] + 0x44, 1 << 13);
        u.plug(true);
        u.write(OHCI[0] + 0x54, 1 << 4);
        u.write(OHCI[0] + 0xC, 1 << 6);
        u.take_irqs();
        // Setup, a data stage split over two pages, status.
        ram[BUF as usize..][..8].copy_from_slice(&[0x80, 6, 0, 1, 0, 0, 18, 0]);
        put(&mut ram, ED, &[8 << 16, TD + 0x30, TD, 0]);
        put(&mut ram, TD, &[2 << 24 | 7 << 21, BUF, TD + 0x10, BUF + 7]);
        put(&mut ram, TD + 0x10, &[3 << 24 | 7 << 21 | 2 << 19, 0x4FFA, TD + 0x20, 0x600B]);
        put(&mut ram, TD + 0x20, &[3 << 24 | 1 << 19, 0, TD + 0x30, 0]);
        u.write(OHCI[0] + 8, 2);
        u.tick(FRAME, &mut ram);
        assert_eq!(ram[0x4FFA..0x5000], [18, 1, 0, 2, 0xFF, 0xFF]);
        assert_eq!(ram[0x6000..0x600C], [0xFF, 8, 0x5E, 4, 0x8E, 2, 0x14, 1, 1, 2, 3, 1]);
        assert_eq!(rd(&mut ram, ED + 8) & !2, TD + 0x30, "the endpoint is empty and not halted");
        // The done queue is newest first.
        assert_eq!((rd(&mut ram, HCCA + 0x84), rd(&mut ram, TD + 0x28), rd(&mut ram, TD + 0x18)), (TD + 0x20, TD + 0x10, TD));
        assert_eq!(u.read(OHCI[0] + 0xC) & 2, 2);
        assert_eq!(u.take_irqs()[0], Some(4));
    }

    #[test]
    fn input_reports_arrive_only_when_something_changed() {
        let (mut u, mut ram) = started();
        u.write(EHCI[0] + 0x44, 1 << 13);
        u.plug(true);
        u.write(OHCI[0] + 0x54, 1 << 4);
        // SET_CONFIGURATION 1.
        u.pad.setup(&[0, 9, 1, 0, 0, 0, 0, 0], &mut ram);
        u.pad.input(0, 0);
        for n in 0..32 {
            put(&mut ram, HCCA + 4 * n, &[ED]);
        }
        let queue = |ram: &mut Vec<u8>| {
            put(ram, ED, &[32 << 16 | 2 << 11 | 1 << 7, TD + 0x10, TD, 0]);
            put(ram, TD, &[1 << 18, BUF, TD + 0x10, BUF + 31]);
        };
        queue(&mut ram);
        u.pad.press(crate::pad::A, true);
        u.tick(FRAME, &mut ram);
        assert_eq!(ram[BUF as usize..][..4], [0, 20, 0, 0x10]);
        assert_eq!((rd(&mut ram, TD) >> 28, rd(&mut ram, TD + 4)), (0, BUF + 20));
        queue(&mut ram);
        u.tick(3 * FRAME, &mut ram);
        assert_eq!(rd(&mut ram, ED + 8) & !2, TD, "still waiting");
        u.pad.press(crate::pad::A, false);
        u.tick(FRAME, &mut ram);
        assert_eq!(ram[BUF as usize + 3], 0);
    }

    #[test]
    fn a_missing_device_halts_the_endpoint() {
        let (mut u, mut ram) = started();
        put(&mut ram, ED, &[8 << 16 | 5, TD + 0x10, TD, 0]);
        put(&mut ram, TD, &[2 << 24, BUF, TD + 0x10, BUF + 7]);
        u.write(OHCI[0] + 8, 2);
        u.tick(FRAME, &mut ram);
        assert_eq!(rd(&mut ram, ED + 8), TD + 0x10 | 1);
        assert_eq!(rd(&mut ram, TD) >> 28, 5);
    }

    const OUT: u32 = 0;
    const IN: u32 = 1;
    const SETUP: u32 = 2;
    /// Not at the start of a page.
    const DATA: u32 = BUF + 0x200;

    struct Driver {
        u: Usb,
        ram: Vec<u8>,
        address: u32,
        image: std::path::PathBuf,
    }

    impl Drop for Driver {
        fn drop(&mut self) {
            self.u.disks = Default::default();
            let _ = std::fs::remove_file(&self.image);
        }
    }

    impl Driver {
        fn new(name: &str) -> Driver {
            let image = std::env::temp_dir().join(format!("xeos-usb-{}-{name}.img", std::process::id()));
            let _ = std::fs::remove_file(&image);
            crate::disk_image::DiskImage::create_usb(&image, 8_000_000_000 / 512).unwrap();
            let mut u = Usb::default();
            u.disks[0].image = Some(crate::disk_image::DiskImage::open(&image, false).unwrap());
            for (r, v) in [(0x40, 1), (8, 0x3F), (0x18, ED), (0, 0x21)] {
                u.write(EHCI[1] + r, v);
            }
            assert_eq!(u.read(EHCI[1] + 0x44) & 7, 3, "connected, changed, not enabled");
            assert_eq!(u.read(EHCI[1] + 0x48) & 1, 0, "no second drive");
            let mut d = Driver { u, ram: vec![0; 0x1_0000], address: 0, image };
            d.connect();
            d
        }

        /// What the kernel does with a drive that it finds.
        fn connect(&mut self) {
            self.u.write(EHCI[1] + 0x44, 1 << 12 | 1 << 8);
            self.u.write(EHCI[1] + 0x44, 1 << 12);
            assert_eq!(self.u.read(EHCI[1] + 0x44) & 5, 5, "a high-speed device");
            self.address = 0;
            self.control([0, 5, 5, 0, 0, 0, 0, 0]);
            self.address = 5;
            self.control([0, 9, 1, 0, 0, 0, 0, 0]);
        }

        fn receive_nothing(&mut self) -> u32 {
            self.transfer(IN, 1, 512) & 0xFF
        }

        fn transfer(&mut self, pid: u32, endpoint: u32, size: usize) -> u32 {
            let packet = if endpoint == 0 { 64 } else { 512 };
            put(&mut self.ram, ED, &[ED | 2, self.address | endpoint << 8 | 2 << 12 | 3 << 14 | packet << 16, 0, 0, 1, 1, 0]);
            put(&mut self.ram, TD, &[1, 1, 1 << 7 | 1 << 15 | pid << 8 | (size as u32) << 16, DATA]);
            put(&mut self.ram, TD + 16, &[BUF + 0x1000, BUF + 0x2000, BUF + 0x3000, BUF + 0x4000]);
            put(&mut self.ram, ED + 16, &[TD]);
            self.u.tick(20 * MICROFRAME, &mut self.ram);
            rd(&mut self.ram, TD + 8)
        }

        fn send(&mut self, pid: u32, endpoint: u32, data: &[u8]) -> u32 {
            self.ram[DATA as usize..][..data.len()].copy_from_slice(data);
            self.transfer(pid, endpoint, data.len())
        }

        fn receive(&mut self, endpoint: u32, size: usize) -> Vec<u8> {
            let t = self.transfer(IN, endpoint, size);
            assert_eq!(t & 0xFF, 0, "done without trouble");
            self.ram[DATA as usize..][..size - token::left(t)].to_vec()
        }

        fn control(&mut self, request: [u8; 8]) -> Vec<u8> {
            assert_eq!(self.send(SETUP, 0, &request) & 0xFF, 0);
            let data = if request[0] & 0x80 != 0 { self.receive(0, request[6] as usize) } else { Vec::new() };
            let status = self.transfer(if request[0] & 0x80 != 0 { OUT } else { IN }, 0, 0);
            assert_eq!(status & 0xFF, 0);
            data
        }

        fn command(&mut self, cdb: &[u8], bytes: u32, to_host: bool) {
            let mut wrapper = [0; 31];
            wrapper[..8].copy_from_slice(b"USBCtag!");
            wrapper[8..12].copy_from_slice(&bytes.to_le_bytes());
            (wrapper[12], wrapper[14]) = ((to_host as u8) << 7, cdb.len() as u8);
            wrapper[15..][..cdb.len()].copy_from_slice(cdb);
            assert_eq!(self.send(OUT, 2, &wrapper) & 0xFF, 0);
        }

        /// What was not moved, and whether the command failed.
        fn status(&mut self) -> (u32, bool) {
            let s = self.receive(1, 13);
            assert_eq!(s[..8], *b"USBStag!");
            (u32::from_le_bytes(s[8..12].try_into().unwrap()), s[12] != 0)
        }
    }

    #[test]
    fn a_usb_drive_keeps_what_is_written_to_it() {
        let mut d = Driver::new("data");
        assert_eq!(d.control([0x80, 6, 0, 1, 0, 0, 18, 0])[..4], [18, 1, 0, 2]);
        let data: Vec<u8> = (0..20 * 512).map(|n| (n / 512 + n) as u8).collect();
        d.command(&[0x2A, 0, 0, 0, 0, 3, 0, 0, 20, 0], data.len() as u32, false);
        assert_eq!(d.send(OUT, 2, &data) & 0xFF, 0);
        assert_eq!(d.status(), (0, false));
        d.ram[DATA as usize..][..data.len()].fill(0);
        d.command(&[0x28, 0, 0, 0, 0, 3, 0, 0, 20, 0], data.len() as u32, true);
        assert!(d.receive(1, data.len()) == data);
        assert_eq!(d.status(), (0, false));
        let mut sector = [0; 512];
        d.u.disks[0].image.as_mut().unwrap().read(4, &mut sector).unwrap();
        assert_eq!(sector, data[512..1024]);
        d.command(&[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8, true);
        assert_eq!(d.receive(1, 8), [(15_625_000u32 - 1).to_be_bytes(), 512u32.to_be_bytes()].concat());
        assert_eq!(d.status(), (0, false));
    }

    #[test]
    fn a_read_past_the_end_of_a_usb_drive_fails_and_the_next_command_does_not() {
        let mut d = Driver::new("end");
        d.command(&[0x28, 0, 0xFF, 0, 0, 0, 0, 0, 1, 0], 512, true);
        assert_eq!(d.transfer(IN, 1, 512) & 0xFF, token::HALTED);
        assert_eq!(d.transfer(IN, 1, 13) & 0xFF, token::HALTED, "until the driver says it knows");
        d.control([2, 1, 0, 0, 0x81, 0, 0, 0]);
        assert_eq!(d.status(), (512, true));
        d.command(&[3, 0, 0, 0, 18, 0], 18, true);
        let sense = d.receive(1, 18);
        assert_eq!((sense[2], sense[12]), (5, 0x21), "the address is out of range");
        assert_eq!(d.status(), (0, false));
        d.command(&[0; 6], 0, false);
        assert_eq!(d.status(), (0, false));
    }

    #[test]
    fn a_status_never_overruns_the_room_for_it() {
        let mut d = Driver::new("short");
        d.command(&[0; 6], 0, false);
        d.ram[DATA as usize..][..13].fill(0xEE);
        assert_eq!(d.receive(1, 4), *b"USBS");
        assert_eq!(d.ram[DATA as usize + 4..][..9], [0xEE; 9]);
        d.command(&[0; 6], 0, false);
        assert_eq!(d.status(), (0, false));
    }

    #[test]
    fn a_drive_that_is_pulled_ends_its_transfer_and_has_what_was_written() {
        let mut d = Driver::new("pulled");
        d.command(&[0x2A, 0, 0, 0, 0, 3, 0, 0, 1, 0], 512, false);
        assert_eq!(d.send(OUT, 2, &[7; 512]) & 0xFF, 0);
        assert_eq!(d.status(), (0, false));
        // This one is cut short.
        d.command(&[0x2A, 0, 0, 0, 0, 3, 0, 0, 2, 0], 1024, false);
        assert_eq!(d.send(OUT, 2, &[9; 512]) & 0xFF, 0);
        d.u.take_irqs();
        let path = d.image.clone();
        let mut image = d.u.pull_drive(&path).unwrap();
        assert!(d.u.pull_drive(&path).is_none(), "it is out");
        assert_eq!(d.u.take_irqs()[3], Some(EHCI_IRQ + 2));
        assert_eq!(d.u.read(EHCI[1] + 0x44) & 7, 2, "not connected, changed, not enabled");
        assert_eq!(d.receive_nothing(), token::HALTED | token::NO_ANSWER);
        d.u.tick(100 * FRAME, &mut d.ram);
        assert_eq!(d.receive_nothing(), token::HALTED | token::NO_ANSWER, "also one that is asked for much later");
        let mut sector = [0; 512];
        image.read(3, &mut sector).unwrap();
        assert_eq!(sector, [7; 512]);

        assert!(d.u.plug_drive(image).is_ok());
        assert_eq!(d.u.read(EHCI[1] + 0x44) & 7, 3, "connected, changed, not enabled");
        assert_eq!(d.receive_nothing(), token::HALTED | token::NO_ANSWER, "it has no address yet");
        d.connect();
        d.command(&[0x28, 0, 0, 0, 0, 3, 0, 0, 1, 0], 512, true);
        assert_eq!(d.receive(1, 512), [7; 512]);
        assert_eq!(d.status(), (0, false));
    }

    #[test]
    fn a_console_that_never_had_a_usb_drive_spends_no_time_on_them() {
        let mut u = Usb::default();
        for (r, v) in [(0x40, 1), (8, 0x3F), (0x18, ED), (0, 0x21)] {
            u.write(EHCI[1] + r, v);
        }
        assert_eq!(u.next_event(), None);
    }

    #[test]
    fn a_state_finds_its_drives_in_other_ports() {
        let images = [0, 1].map(|n| std::env::temp_dir().join(format!("xeos-usb-ports-{}-{n}.img", std::process::id())));
        let open = |n: usize| DiskImage::open(&images[n], true).unwrap();
        for image in &images {
            let _ = std::fs::remove_file(image);
            DiskImage::create_usb(image, 8_000_000_000 / 512).unwrap();
        }
        for (then, now, fits) in [([0, 1], [1, 0], true), ([0, 9], [9, 0], true), ([0, 1], [1, 9], false), ([1, 9], [0, 9], false)] {
            let console = |drives: [usize; DISKS]| {
                let mut u = Usb::default();
                for (d, n) in u.disks.iter_mut().zip(drives).filter(|(_, n)| *n < 9) {
                    d.image = Some(open(n));
                }
                u
            };
            let mut state = Vec::new();
            console(then).save(&mut state).unwrap();
            let mut u = console(now);
            assert_eq!(u.load(&mut &state[..]).is_ok(), fits, "{then:?} {now:?}");
            if fits {
                let paths = u.disks.each_ref().map(|d| d.image.as_ref().map(|i| i.path.clone()));
                assert_eq!(paths, then.map(|n| images.get(n).cloned()));
            }
        }
        // A copy of a drive that went its own way has the same name for itself.
        std::fs::copy(&images[0], &images[1]).unwrap();
        DiskImage::open(&images[1], false).unwrap().write(0, &[1; 512]).unwrap();
        let console = |drives: [usize; DISKS]| {
            let mut u = Usb::default();
            for (d, n) in u.disks.iter_mut().zip(drives) {
                d.image = Some(open(n));
            }
            u
        };
        let mut state = Vec::new();
        console([0, 1]).save(&mut state).unwrap();
        let mut u = console([1, 0]);
        u.load(&mut &state[..]).unwrap();
        assert_eq!(u.disks.each_ref().map(|d| &d.image.as_ref().unwrap().path), images.each_ref());
        drop(u);
        images.iter().for_each(|i| std::fs::remove_file(i).unwrap());
    }

    #[test]
    fn a_missing_high_speed_device_ends_the_transfer() {
        let mut d = Driver::new("missing");
        d.address = 9;
        assert_eq!(d.transfer(IN, 1, 13) & 0xFF, token::HALTED | token::NO_ANSWER);
        assert_eq!(d.u.read(EHCI[1] + 4) & e::ERROR, e::ERROR);
    }
}
