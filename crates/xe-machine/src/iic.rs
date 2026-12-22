//! The interrupt controller built into the Xenon CPU: one register block
//! per hardware thread at 0x200_0005_0000 + thread * 0x1000.
//!
//! Interrupts are identified by priority (a multiple of 4 below 0x7C;
//! higher numbers win). A thread takes an external interrupt while some
//! pending priority is above its current task priority.
//!
//! Register layout, as the open-source Xbox 360 Linux port and XeLL use it
//! (and as the hypervisor's own setup code matches):
//! - 0x00 WHOAMI: the thread's bit in IPI masks (written by software).
//! - 0x08 current task priority.
//! - 0x10 IPI dispatch: bits 16..22 a mask of target threads, low byte
//!   the priority to raise on each.
//! - 0x20 / 0x28 pending interrupts (read only; modeled as a bit mask).
//! - 0x50 ACK: returns the highest deliverable priority (or the spurious
//!   vector) and moves it from pending to in service.
//! - 0x58 ACK and raise the task priority to it.
//! - 0x60 EOI: end the most recent in-service interrupt.
//! - 0x68 EOI and set the task priority to the value written.
//! - 0x70 spurious vector (0x7C).

pub const BASE: u64 = 0x200_0005_0000;
pub const THREADS: usize = 6;
pub const SPAN: u64 = THREADS as u64 * 0x1000;

/// Named priorities (from the Linux port's table).
pub mod prio {
    pub const IPI4: u8 = 0x08;
    pub const IPI3: u8 = 0x10;
    pub const SMM: u8 = 0x14;
    pub const SFCX: u8 = 0x18;
    pub const SATA_HDD: u8 = 0x20;
    pub const SATA_ODD: u8 = 0x24;
    pub const OHCI0: u8 = 0x2C;
    pub const EHCI0: u8 = 0x30;
    pub const OHCI1: u8 = 0x34;
    pub const EHCI1: u8 = 0x38;
    pub const XMA: u8 = 0x40;
    pub const AUDIO: u8 = 0x44;
    pub const ENET: u8 = 0x4C;
    pub const GPU_CP: u8 = 0x54;
    pub const DISPLAY: u8 = 0x58;
    pub const PROFILER: u8 = 0x60;
    pub const BIU: u8 = 0x64;
    pub const IOC: u8 = 0x68;
    pub const FSB: u8 = 0x6C;
    pub const IPI2: u8 = 0x70;
    pub const CLOCK: u8 = 0x74;
    pub const IPI1: u8 = 0x78;
    pub const NONE: u8 = 0x7C;

    pub fn name(p: u8) -> &'static str {
        match p {
            IPI4 | IPI3 | IPI2 | IPI1 => "IPI",
            SMM => "SMM",
            SFCX => "flash controller",
            SATA_HDD => "SATA hard disk",
            SATA_ODD => "SATA DVD drive",
            OHCI0 | OHCI1 => "USB OHCI",
            EHCI0 | EHCI1 => "USB EHCI",
            XMA => "XMA audio decoder",
            AUDIO => "audio",
            ENET => "ethernet",
            GPU_CP => "GPU commands",
            DISPLAY => "display",
            PROFILER => "profiler",
            BIU => "BIU",
            IOC => "IOC",
            FSB => "FSB",
            CLOCK => "clock",
            _ => "?",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct IicThread {
    pub whoami: u64,
    pub task_pri: u8,
    pub spurious: u8,
    /// Pending interrupts: bit (priority >> 2).
    pub pending: u32,
    /// In-service priorities with the task priority each one replaced.
    pub in_service: Vec<(u8, u8)>,
}

impl IicThread {
    fn highest_pending(&self) -> Option<u8> {
        if self.pending == 0 {
            return None;
        }
        let p = (31 - self.pending.leading_zeros()) as u8 * 4;
        (p > self.task_pri).then_some(p)
    }
}

#[derive(Debug, Clone)]
pub struct Iic {
    pub threads: [IicThread; THREADS],
    /// Set when any thread's interrupt line may have changed.
    pub dirty: bool,
    /// Interrupts raised, for the viewer: (target thread, priority).
    pub raised: Vec<(usize, u8)>,
    pub raised_count: u64,
}

impl Default for Iic {
    fn default() -> Self {
        let mut threads: [IicThread; THREADS] = Default::default();
        for t in threads.iter_mut() {
            t.spurious = prio::NONE;
            // Everything masked until software lowers the task priority.
            t.task_pri = prio::NONE;
        }
        Iic { threads, dirty: false, raised: Vec::new(), raised_count: 0 }
    }
}

impl Iic {
    pub fn handles(addr: u64) -> bool {
        (BASE..BASE + SPAN).contains(&addr)
    }

    /// Whether thread `t` has a deliverable interrupt.
    pub fn line(&self, t: usize) -> bool {
        self.threads[t].highest_pending().is_some()
    }

    /// Raise interrupt priority `p` on thread `t`.
    pub fn raise(&mut self, t: usize, p: u8) {
        if t >= THREADS || p > prio::NONE {
            return;
        }
        self.threads[t].pending |= 1 << (p >> 2);
        self.dirty = true;
        self.raised_count += 1;
        if self.raised.len() < 256 {
            self.raised.push((t, p));
        }
    }

    pub fn read(&mut self, addr: u64) -> u64 {
        let t = ((addr - BASE) >> 12) as usize;
        let reg = addr & 0xFF8;
        let th = &mut self.threads[t];
        match reg {
            0x00 => th.whoami,
            0x08 => th.task_pri as u64,
            0x20 | 0x28 => th.pending as u64,
            0x50 | 0x58 => {
                let Some(p) = th.highest_pending() else {
                    return th.spurious as u64;
                };
                th.pending &= !(1 << (p >> 2));
                th.in_service.push((p, th.task_pri));
                if reg == 0x58 {
                    th.task_pri = p;
                }
                self.dirty = true;
                p as u64
            }
            0x70 => th.spurious as u64,
            _ => 0,
        }
    }

    pub fn write(&mut self, addr: u64, v: u64) {
        let t = ((addr - BASE) >> 12) as usize;
        let reg = addr & 0xFF8;
        self.dirty = true;
        match reg {
            0x00 => self.threads[t].whoami = v,
            0x08 => self.threads[t].task_pri = (v & 0x7C) as u8,
            0x10 => {
                let mask = (v >> 16) & 0x3F;
                let p = (v & 0x7C) as u8;
                for target in 0..THREADS {
                    if mask & (1 << target) != 0 {
                        self.raise(target, p);
                    }
                }
            }
            0x60 => {
                let th = &mut self.threads[t];
                if let Some((_, prev)) = th.in_service.pop() {
                    th.task_pri = prev;
                }
            }
            0x68 => {
                let th = &mut self.threads[t];
                th.in_service.pop();
                th.task_pri = (v & 0x7C) as u8;
            }
            0x70 => self.threads[t].spurious = (v & 0x7C) as u8,
            _ => {}
        }
    }
}

xe_state::state!(IicThread { whoami, task_pri, spurious, pending, in_service });
xe_state::state!(Iic { threads, dirty, raised, raised_count });

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipi_ack_eoi() {
        let mut i = Iic::default();
        let b2 = BASE + 0x2000;
        i.write(b2 + 0x70, 0x7C);
        assert!(!i.line(2));
        i.write(BASE + 0x10, 0x14_0078); // threads 2 and 4, IPI1
        assert!(!i.line(2), "masked until the task priority drops");
        i.write(b2 + 0x08, 0);
        assert!(i.line(2) && !i.line(4) && !i.line(0));
        assert_eq!(i.read(b2 + 0x50), 0x78);
        assert!(!i.line(2));
        assert_eq!(i.read(b2 + 0x50), 0x7C, "nothing left: spurious");
        i.write(b2 + 0x60, 0);
        assert_eq!(i.read(b2 + 0x08), 0);
        // Higher priority wins.
        i.raise(2, prio::CLOCK);
        i.raise(2, prio::SATA_HDD);
        assert_eq!(i.read(b2 + 0x58), prio::CLOCK as u64);
        assert!(!i.line(2), "task priority now at the clock level");
        i.write(b2 + 0x68, 0);
        assert_eq!(i.read(b2 + 0x50), prio::SATA_HDD as u64);
    }
}
