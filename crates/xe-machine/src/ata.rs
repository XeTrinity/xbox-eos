//! One SATA port of the southbridge as the CPU sees it: an ATA task file, a
//! bus-master DMA engine and the SATA status registers in one 256-byte
//! block. The kernel drives it like a PC's IDE controller.
//!
//! Offsets: 0x00-0x07 task file, 0x0A control, 0x10 SStatus, 0x14 SError,
//! 0x18 SControl, 0x1C link interrupts, 0x20-0x27 bus master.
//!
//! The kernel's drivers show two things a PC does differently: the packet
//! goes to the data register in 32-bit stores, and 0x1C holds hot-plug
//! interrupts (0x4 and 0x8, written back to clear) with their enables (0x10
//! while nothing is connected, 0x20 while a drive is).

use std::time::Instant;

use crate::dma::Dma;
use crate::host_file::{Coming, Reader, Work};
use xe_probe::Track;
use xe_state::State;

pub const SIZE: u64 = 0x100;

pub mod status {
    pub const ERR: u8 = 0x01;
    pub const DRQ: u8 = 0x08;
    pub const SEEK: u8 = 0x10;
    pub const READY: u8 = 0x40;
    pub const BUSY: u8 = 0x80;
}
use status::{BUSY, DRQ, ERR, READY, SEEK};

/// The error register's "command aborted".
pub const ABORT: u8 = 0x04;

const CONTROL_NO_IRQ: u8 = 0x02;
const CONTROL_RESET: u8 = 0x04;
const CONTROL_PREVIOUS: u8 = 0x80;

const BM_START: u8 = 0x01;
const BM_TO_MEMORY: u8 = 0x08;
const BM_ACTIVE: u8 = 0x01;
const BM_IRQ: u8 = 0x04;

/// SStatus with a drive: detected, link up at 1.5 Gb/s, active.
const LINK_UP: u32 = 0x113;

/// Time base ticks in a microsecond.
pub const MICROSECOND: u64 = 50;

const AGAIN: u64 = 200 * MICROSECOND;
/// A drive that is late by this many, 8 s, holds the console up after all. A
/// disk of the host may have to start turning first. Dashboard 17559 was seen
/// to reset a disc drive after 11 s without an answer, and to wait for a hard
/// drive for 13 s at least.
const LATEST: u64 = 8_000_000 * MICROSECOND;

/// Ticks to move this many bytes at the speed a user can choose over that of
/// the drives: 20 µs, then 800 MB/s. A tradeoff: no real drive is that quick,
/// but the console gets to its own work sooner. Quicker still gained nothing.
pub fn fast(bytes: usize) -> u64 {
    20 * MICROSECOND + bytes as u64 / 16
}

/// The task file. Registers with a pair of values keep the one written
/// before in `[1]`, which 48-bit commands use.
#[derive(Debug, Clone, Default)]
pub struct Task {
    pub feature: [u8; 2],
    pub count: [u8; 2],
    pub lba: [[u8; 2]; 3],
    pub device: u8,
    pub error: u8,
}

/// What a drive does with a command.
pub enum Reply {
    Done,
    /// Failed, with this error register.
    Fail(u8),
    /// Wants a 12-byte packet.
    Packet,
    In {
        data: Vec<u8>,
        dma: bool,
    },
    /// The same once `work` has got the data from the host. Without any it is
    /// only done then.
    Later {
        work: Work,
        dma: bool,
    },
    Out {
        len: usize,
        dma: bool,
    },
}

pub trait Unit: State {
    fn present(&self) -> bool;
    /// Count, LBA low, mid and high after a reset, which tell a disk from a
    /// packet device.
    const SIGNATURE: [u8; 4];
    const PACKET: bool;
    /// Run a command. Also returns how many ticks the drive takes.
    fn command(&mut self, code: u8, task: &mut Task) -> (Reply, u64);
    fn packet(&mut self, _cdb: &[u8; 12], _task: &mut Task) -> (Reply, u64) {
        (Reply::Fail(ABORT), 0)
    }
    /// What was to come [later](Reply::Later) did not. Returns the error
    /// register.
    fn failed(&mut self, trouble: String) -> u8;
    /// The data of an `Out` has arrived. Also returns how many ticks the drive
    /// takes.
    fn written(&mut self, data: &[u8]) -> (Reply, u64);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Phase {
    #[default]
    Idle,
    Packet,
    In,
    Out,
    DmaIn,
    DmaOut,
}

impl State for Phase {
    fn save(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
        (*self as u8).save(w)
    }
    fn load(&mut self, r: &mut dyn std::io::Read) -> std::io::Result<()> {
        use Phase::*;
        let mut n = 0u8;
        n.load(r)?;
        *self = *[Idle, Packet, In, Out, DmaIn, DmaOut].get(n as usize).ok_or(xe_state::bad("not written by this build"))?;
        Ok(())
    }
}

pub struct Port<U> {
    pub unit: U,
    task: Task,
    status: u8,
    control: u8,
    link_control: u32,
    link_irq: u32,
    bm_command: u8,
    bm_status: u8,
    bm_table: u32,
    phase: Phase,
    /// Ticks until the drive answers.
    wait: u64,
    data: Vec<u8>,
    pos: usize,
    /// Where the block now being moved through the data register ends.
    block: usize,
    reader: Reader,
    coming: Option<Coming>,
    late: u64,
    /// Be busy for longer if the host is slow. Otherwise the console stands
    /// still until the host is done, so that runs repeat.
    pub patient: bool,
    /// Set when the port wants to interrupt the CPU.
    pub irq_request: bool,
    /// Commands run, and bytes moved each way, for reports.
    pub commands: u64,
    pub read_bytes: u64,
    pub written_bytes: u64,
    /// Host time the console stood still for the file behind the drive. Whoever
    /// wants to know takes it from here.
    pub host_nanos: u64,
    /// The longest that the host was at one command, also beside the console.
    pub host_longest: u64,
}

impl<U: Unit> Port<U> {
    pub fn new(unit: U) -> Self {
        let mut p = Port {
            unit,
            task: Task::default(),
            status: 0,
            control: 0,
            link_control: 0,
            link_irq: 0,
            bm_command: 0,
            bm_status: 0,
            bm_table: 0,
            phase: Phase::Idle,
            wait: 0,
            data: Vec::new(),
            pos: 0,
            block: 0,
            reader: Reader::new(if U::PACKET { Track::Disc } else { Track::HardDrive }),
            coming: None,
            late: 0,
            patient: false,
            irq_request: false,
            commands: 0,
            read_bytes: 0,
            written_bytes: 0,
            host_nanos: 0,
            host_longest: 0,
        };
        p.reset();
        p
    }

    fn timed<T>(&mut self, work: impl FnOnce(&mut U, &mut Task) -> T) -> T {
        let began = Instant::now();
        let done = work(&mut self.unit, &mut self.task);
        let ended = Instant::now();
        xe_probe::record(Track::Drives, "Reads or writes", began, ended);
        let took = (ended - began).as_nanos() as u64;
        self.host_nanos += took;
        self.host_longest = self.host_longest.max(took);
        done
    }

    fn reset(&mut self) {
        let [count, low, mid, high] = U::SIGNATURE;
        self.task = Task { count: [count, 0], lba: [[low, 0], [mid, 0], [high, 0]], error: 1, ..Default::default() };
        self.status = if U::PACKET { 0 } else { READY | SEEK };
        self.phase = Phase::Idle;
        self.wait = 0;
        self.coming = None;
        self.data.clear();
    }

    /// Have everything the host was asked for, as before a state is saved.
    pub fn settle(&mut self) {
        self.arrive(true);
    }

    pub fn waits_for_host(&self) -> bool {
        self.coming.is_some()
    }

    fn arrive(&mut self, wait: bool) -> bool {
        let Some(coming) = &self.coming else { return true };
        let began = Instant::now();
        let Some(done) = coming.take(wait) else { return false };
        self.host_nanos += began.elapsed().as_nanos() as u64;
        self.host_longest = self.host_longest.max(done.took.as_nanos() as u64);
        self.coming = None;
        match done.data {
            Ok(data) => self.data = data,
            Err(trouble) => {
                self.task.error = self.unit.failed(trouble);
                self.status |= ERR;
            }
        }
        if self.data.is_empty() {
            self.phase = Phase::Idle;
        }
        true
    }

    pub fn read(&mut self, off: u64, buf: &mut [u8]) {
        buf.fill(0);
        match (off, buf.len()) {
            (0, 2 | 4) => {
                if self.phase == Phase::In && self.wait == 0 {
                    let n = buf.len().min(self.block - self.pos);
                    buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
                    self.moved(n);
                }
            }
            (0x10 | 0x14 | 0x18 | 0x1C | 0x24, 4) => {
                let v = match off {
                    0x10 if self.unit.present() => LINK_UP,
                    0x18 => self.link_control,
                    0x1C => self.link_irq,
                    0x24 => self.bm_table,
                    _ => 0,
                };
                buf.copy_from_slice(&v.to_le_bytes());
            }
            (_, 1) => buf[0] = self.read8(off),
            _ => {}
        }
    }

    fn read8(&self, off: u64) -> u8 {
        if !self.unit.present() && off < 0x10 {
            return 0x7F;
        }
        let old = (self.control & CONTROL_PREVIOUS != 0) as usize;
        match off {
            1 => self.task.error,
            2 => self.task.count[old],
            3..=5 => self.task.lba[off as usize - 3][old],
            6 => self.task.device,
            7 | 0x0A => self.status,
            0x20 => self.bm_command,
            0x22 => self.bm_status,
            _ => 0,
        }
    }

    pub fn write(&mut self, off: u64, data: &[u8], ram: &mut impl Dma) {
        match (off, data.len()) {
            (0, 2 | 4) => {
                if matches!(self.phase, Phase::Packet | Phase::Out) && self.wait == 0 {
                    let n = data.len().min(self.block - self.pos);
                    self.data[self.pos..self.pos + n].copy_from_slice(&data[..n]);
                    self.moved(n);
                }
            }
            (0x18 | 0x1C | 0x24, 4) => {
                let v = u32::from_le_bytes(data.try_into().unwrap());
                match off {
                    0x18 => {
                        if v & 0xF == 1 {
                            self.reset();
                        }
                        self.link_control = v;
                    }
                    0x1C => self.link_irq = v & 0x30,
                    _ => self.bm_table = v & !3,
                }
            }
            (_, 1) => self.write8(off, data[0]),
            _ => {}
        }
        self.service(ram);
    }

    fn write8(&mut self, off: u64, v: u8) {
        let push = |r: &mut [u8; 2]| *r = [v, r[0]];
        match off {
            1 => push(&mut self.task.feature),
            2 => push(&mut self.task.count),
            3..=5 => push(&mut self.task.lba[off as usize - 3]),
            6 => self.task.device = v,
            7 => {
                if self.unit.present() {
                    self.command(v)
                }
            }
            0x0A => {
                if v & CONTROL_RESET != 0 {
                    self.reset();
                }
                self.control = v;
            }
            0x20 => {
                self.bm_command = v;
                if v & BM_START != 0 {
                    self.bm_status |= BM_ACTIVE;
                } else {
                    self.bm_status &= !BM_ACTIVE;
                }
            }
            0x22 => self.bm_status &= !(v & (BM_IRQ | 2)),
            _ => {}
        }
    }

    fn command(&mut self, code: u8) {
        self.commands += 1;
        self.control &= !CONTROL_PREVIOUS;
        // DEVICE RESET works while the drive is busy.
        if U::PACKET && code == 0x08 {
            return self.reset();
        }
        self.task.error = 0;
        let (reply, ticks) = self.timed(|unit, task| unit.command(code, task));
        self.answer(reply, ticks);
    }

    fn answer(&mut self, reply: Reply, ticks: u64) {
        self.pos = 0;
        self.data.clear();
        self.status = READY | SEEK;
        self.coming = None;
        self.late = 0;
        self.phase = match reply {
            Reply::Later { work, dma } => {
                self.coming = Some(self.reader.start(work));
                if dma { Phase::DmaIn } else { Phase::In }
            }
            Reply::Done => Phase::Idle,
            Reply::Fail(error) => {
                self.task.error = error;
                self.status |= ERR;
                Phase::Idle
            }
            Reply::Packet => {
                self.data = vec![0; 12];
                self.block = 12;
                self.status |= DRQ;
                self.phase = Phase::Packet;
                self.wait = 0;
                return;
            }
            Reply::In { data, dma } => {
                self.data = data;
                if self.data.is_empty() {
                    Phase::Idle
                } else if dma {
                    Phase::DmaIn
                } else {
                    Phase::In
                }
            }
            Reply::Out { len, dma } => {
                self.data = vec![0; len];
                if len == 0 {
                    Phase::Idle
                } else if dma {
                    Phase::DmaOut
                } else {
                    Phase::Out
                }
            }
        };
        self.status |= BUSY;
        self.wait = ticks.max(1);
        if self.phase == Phase::Out && !U::PACKET {
            // A disk takes the first block of a write without interrupting.
            self.wait = 0;
            self.status &= !BUSY;
            self.next_block();
        }
    }

    /// Offer the next block at the data register.
    fn next_block(&mut self) {
        let left = self.data.len() - self.pos;
        let most = if U::PACKET {
            match u16::from_le_bytes([self.task.lba[1][0], self.task.lba[2][0]]) as usize & !1 {
                0 => 0xFFFE,
                n => n,
            }
        } else {
            512
        };
        let n = left.min(most);
        self.block = self.pos + n;
        if U::PACKET {
            [self.task.lba[1][0], self.task.lba[2][0]] = (n as u16).to_le_bytes();
            self.task.count[0] = if self.phase == Phase::In { 2 } else { 0 };
        }
        self.status |= DRQ;
    }

    /// The CPU moved `n` bytes through the data register.
    fn moved(&mut self, n: usize) {
        self.pos += n;
        if self.pos < self.block {
            return;
        }
        self.status &= !DRQ;
        if self.phase == Phase::Packet {
            let cdb = self.data[..].try_into().unwrap();
            let (reply, ticks) = self.timed(|unit, task| unit.packet(&cdb, task));
            return self.answer(reply, ticks);
        }
        if self.pos < self.data.len() {
            self.status |= BUSY;
            self.wait = 1;
            return;
        }
        if self.phase == Phase::Out {
            return self.arrived();
        }
        self.read_bytes += self.data.len() as u64;
        self.phase = Phase::Idle;
        if U::PACKET {
            self.status |= BUSY;
            self.wait = 1;
        }
    }

    fn arrived(&mut self) {
        self.written_bytes += self.data.len() as u64;
        let data = std::mem::take(&mut self.data);
        let (reply, ticks) = self.timed(|unit, _| unit.written(&data));
        self.answer(reply, ticks);
    }

    fn interrupt(&mut self) {
        self.bm_status |= BM_IRQ;
        if self.control & CONTROL_NO_IRQ == 0 {
            self.irq_request = true;
        }
    }

    pub fn next_event(&self) -> Option<u64> {
        (self.wait > 0).then_some(self.wait)
    }

    pub fn tick(&mut self, ticks: u64, ram: &mut impl Dma) {
        if self.wait == 0 {
            return;
        }
        self.wait = self.wait.saturating_sub(ticks);
        if self.wait > 0 {
            return;
        }
        if !self.arrive(!self.patient || self.late >= LATEST) {
            self.wait = AGAIN;
            self.late += AGAIN;
            return;
        }
        self.status &= !BUSY;
        match self.phase {
            Phase::In | Phase::Out => {
                self.next_block();
                self.interrupt();
            }
            Phase::DmaIn | Phase::DmaOut => self.status |= DRQ,
            _ => {
                if U::PACKET {
                    self.task.count[0] = 3;
                }
                self.interrupt()
            }
        }
        self.service(ram);
    }

    /// Run a DMA transfer once both the drive and the bus master are ready.
    fn service(&mut self, ram: &mut impl Dma) {
        let to_memory = match self.phase {
            Phase::DmaIn => true,
            Phase::DmaOut => false,
            _ => return,
        };
        if self.wait > 0 || self.bm_command & BM_START == 0 || (self.bm_command & BM_TO_MEMORY != 0) != to_memory {
            return;
        }
        let mut table = self.bm_table as usize;
        loop {
            let Some(e) = ram.get(table..table + 8) else { break };
            let at = u32::from_le_bytes(e[..4].try_into().unwrap()) as usize & !1;
            let size = match u16::from_le_bytes([e[4], e[5]]) as usize & !1 {
                0 => 0x1_0000,
                n => n,
            };
            let last = e[7] & 0x80 != 0;
            let n = size.min(self.data.len() - self.pos);
            let part = &mut self.data[self.pos..self.pos + n];
            if to_memory {
                let Some(memory) = ram.get_mut(at..at + n) else { break };
                memory.copy_from_slice(part);
            } else {
                let Some(memory) = ram.get(at..at + n) else { break };
                part.copy_from_slice(memory);
            }
            self.pos += n;
            // A table that is used up ends the bus master's work. If the
            // drive ends first, the active bit stays, which is how the
            // kernel notices a short transfer.
            if last && n == size {
                self.bm_status &= !BM_ACTIVE;
            }
            if last || self.pos == self.data.len() {
                break;
            }
            table += 8;
        }
        self.status &= !DRQ;
        if !to_memory {
            return self.arrived();
        }
        self.read_bytes += self.pos as u64;
        self.phase = Phase::Idle;
        self.status |= BUSY;
        self.wait = 1;
    }
}

xe_state::state!(Task { feature, count, lba, device, error });

impl<U: Unit> State for Port<U> {
    fn save(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
        let Port {
            unit,
            task,
            status,
            control,
            link_control,
            link_irq,
            bm_command,
            bm_status,
            bm_table,
            phase,
            wait,
            data,
            pos,
            block,
            irq_request,
            commands,
            read_bytes,
            written_bytes,
            reader: _,
            coming,
            late: _,
            patient: _,
            host_nanos: _,
            host_longest: _,
        } = self;
        if coming.is_some() {
            return Err(std::io::Error::other("a drive is still being read"));
        }
        unit.save(w)?;
        task.save(w)?;
        phase.save(w)?;
        data.save(w)?;
        for x in [status, control, bm_command, bm_status] {
            x.save(w)?;
        }
        for x in [link_control, link_irq, bm_table] {
            x.save(w)?;
        }
        for x in [wait, commands, read_bytes, written_bytes] {
            x.save(w)?;
        }
        pos.save(w)?;
        block.save(w)?;
        irq_request.save(w)
    }
    fn load(&mut self, r: &mut dyn std::io::Read) -> std::io::Result<()> {
        self.coming = None;
        self.unit.load(r)?;
        self.task.load(r)?;
        self.phase.load(r)?;
        self.data.load(r)?;
        for x in [&mut self.status, &mut self.control, &mut self.bm_command, &mut self.bm_status] {
            x.load(r)?;
        }
        for x in [&mut self.link_control, &mut self.link_irq, &mut self.bm_table] {
            x.load(r)?;
        }
        for x in [&mut self.wait, &mut self.commands, &mut self.read_bytes, &mut self.written_bytes] {
            x.load(r)?;
        }
        self.pos.load(r)?;
        self.block.load(r)?;
        self.irq_request.load(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, Sender, channel};

    const TABLE: usize = 0x100;
    const BUFFER: usize = 0x200;
    const TOOK: u64 = 1000;

    type Got = Result<Vec<u8>, String>;

    struct Slow(Option<Receiver<Got>>);

    impl State for Slow {
        fn save(&self, _: &mut dyn std::io::Write) -> std::io::Result<()> {
            Ok(())
        }
        fn load(&mut self, _: &mut dyn std::io::Read) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Unit for Slow {
        const SIGNATURE: [u8; 4] = [1, 1, 0, 0];
        const PACKET: bool = false;
        fn present(&self) -> bool {
            true
        }
        fn command(&mut self, _: u8, _: &mut Task) -> (Reply, u64) {
            let host = self.0.take().unwrap();
            (Reply::Later { work: Box::new(move || host.recv().unwrap()), dma: true }, TOOK)
        }
        fn failed(&mut self, _: String) -> u8 {
            0x40
        }
        fn written(&mut self, _: &[u8]) -> (Reply, u64) {
            (Reply::Done, 1)
        }
    }

    fn reading(patient: bool) -> (Port<Slow>, Vec<u8>, Sender<Got>) {
        let (host, its) = channel();
        let mut p = Port::new(Slow(Some(its)));
        p.patient = patient;
        let mut ram = vec![0; 0x1000];
        ram[TABLE..][..4].copy_from_slice(&(BUFFER as u32).to_le_bytes());
        ram[TABLE + 4..][..4].copy_from_slice(&(0x8000_0000 | 4u32).to_le_bytes());
        p.write(0x24, &(TABLE as u32).to_le_bytes(), &mut ram);
        p.write(7, &[0xC8], &mut ram);
        p.write(0x20, &[BM_START | BM_TO_MEMORY], &mut ram);
        (p, ram, host)
    }

    fn finish(p: &mut Port<Slow>, ram: &mut Vec<u8>) {
        while let Some(n) = p.next_event() {
            p.tick(n, ram);
        }
    }

    #[test]
    fn a_drive_is_busy_while_the_host_is_slow_and_the_console_goes_on() {
        let (mut p, mut ram, host) = reading(true);
        for _ in 0..100 {
            p.tick(TOOK, &mut ram);
        }
        assert_eq!((p.read8(7) & (BUSY | DRQ), p.irq_request), (BUSY, false));
        host.send(Ok(vec![1, 2, 3, 4])).unwrap();
        finish(&mut p, &mut ram);
        assert_eq!((&ram[BUFFER..][..4], p.read8(7) & (BUSY | ERR), p.irq_request), (&[1, 2, 3, 4][..], 0, true));
    }

    #[test]
    fn a_console_that_sleeps_until_a_slow_drive_answers_has_not_stopped() {
        let mut m = crate::Machine::new(crate::Soc::new(vec![], [0; 12]));
        m.cpus.iter_mut().for_each(|c| c.running = false);
        let (host, its) = channel::<Got>();
        let hdd = &mut m.soc.hdd;
        hdd.patient = true;
        hdd.answer(Reply::Later { work: Box::new(move || its.recv().unwrap()), dma: false }, TOOK);
        assert!(m.idle());
        host.send(Ok(vec![0; 512])).unwrap();
        m.soc.hdd.settle();
        assert!(!m.idle());
    }

    #[test]
    fn a_file_is_no_longer_in_use_once_its_drive_is_gone() {
        let (mut p, _, host) = reading(true);
        let file = std::sync::Arc::new(());
        let used = file.clone();
        let work = move || {
            let _used = used;
            Ok(Vec::new())
        };
        p.answer(Reply::Later { work: Box::new(work), dma: false }, TOOK);
        host.send(Ok(Vec::new())).unwrap();
        drop(p);
        assert_eq!(std::sync::Arc::strong_count(&file), 1);
    }

    #[test]
    fn a_drive_that_is_not_patient_takes_as_long_each_time() {
        let (mut p, mut ram, host) = reading(false);
        host.send(Ok(vec![1, 2, 3, 4])).unwrap();
        p.tick(TOOK, &mut ram);
        assert_eq!(ram[BUFFER..][..4], [1, 2, 3, 4]);
    }

    #[test]
    fn a_file_that_cannot_be_read_is_an_error_of_the_drive() {
        let (mut p, mut ram, host) = reading(true);
        host.send(Err("gone".into())).unwrap();
        finish(&mut p, &mut ram);
        assert_eq!((p.read8(1), p.read8(7) & (BUSY | ERR), p.irq_request), (0x40, ERR, true));
    }

    #[test]
    fn what_was_read_before_a_reset_does_not_turn_up_after_it() {
        let (mut p, mut ram, host) = reading(true);
        p.write(0x0A, &[CONTROL_RESET], &mut ram);
        host.send(Ok(vec![1, 2, 3, 4])).unwrap();
        finish(&mut p, &mut ram);
        assert_eq!((ram[BUFFER], p.irq_request), (0, false));
    }

    #[test]
    fn a_state_has_what_the_host_was_still_reading() {
        let (mut p, mut ram, host) = reading(true);
        let mut state = Vec::new();
        assert!(p.save(&mut state).is_err());
        host.send(Ok(vec![1, 2, 3, 4])).unwrap();
        p.settle();
        state.clear();
        p.save(&mut state).unwrap();
        let mut later = Port::new(Slow(None));
        later.load(&mut &state[..]).unwrap();
        finish(&mut later, &mut ram);
        assert_eq!(ram[BUFFER..][..4], [1, 2, 3, 4]);
    }
}
