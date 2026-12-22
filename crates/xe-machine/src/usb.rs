//! USB host controllers: two OHCI + EHCI pairs on the southbridge, with
//! nothing plugged in. The kernel's USB stack resets each controller,
//! waits for it to halt or come out of reset, and reads its root-hub
//! ports; that is what is modelled. Registers are little-endian.
//!
//! Register layouts are the standard OHCI 1.0a and EHCI 1.0 ones.

/// BAR0 of each controller as the kernel programs them.
pub const OHCI: [u64; 2] = [0x200_EA00_2000, 0x200_EA00_4000];
pub const EHCI: [u64; 2] = [0x200_EA00_3000, 0x200_EA00_5000];
pub const SPAN: u64 = 0x1000;

const PORTS: usize = 4;
/// EHCI capability length: operational registers start here.
const CAPLENGTH: u64 = 0x20;

#[derive(Debug, Clone, Default)]
pub struct Ohci {
    regs: [u32; 0x80 / 4],
    frame: u32,
}

#[derive(Debug, Clone, Default)]
pub struct Ehci {
    regs: [u32; 0x80 / 4],
    frame: u32,
}

#[derive(Debug, Clone)]
pub struct Usb {
    pub ohci: [Ohci; 2],
    pub ehci: [Ehci; 2],
}

impl Default for Usb {
    fn default() -> Self {
        let mut u = Usb { ohci: Default::default(), ehci: Default::default() };
        for o in &mut u.ohci {
            o.reset();
        }
        for e in &mut u.ehci {
            e.reset();
        }
        u
    }
}

impl Ohci {
    fn reset(&mut self) {
        self.regs = [0; 0x80 / 4];
        self.regs[0x34 / 4] = 0x2EDF; // HcFmInterval
        self.regs[0x44 / 4] = 0x0628; // HcLSThreshold
        // HcRhDescriptorA: ports, no power switching (NPS).
        self.regs[0x48 / 4] = 0x0200 | PORTS as u32;
        for p in 0..PORTS {
            self.regs[0x54 / 4 + p] = 0x100; // powered, nothing connected
        }
    }

    fn read(&mut self, off: u64) -> u32 {
        match off {
            0x00 => 0x10, // revision 1.0
            0x0C => {
                // HcInterruptStatus: start-of-frame keeps happening while
                // the controller is operational.
                let mut v = self.regs[3];
                if (self.regs[1] >> 6) & 3 == 2 {
                    v |= 0x4;
                }
                v
            }
            0x3C => {
                self.frame = self.frame.wrapping_add(1);
                self.frame & 0xFFFF
            }
            _ => self.regs.get((off / 4) as usize).copied().unwrap_or(0),
        }
    }

    fn write(&mut self, off: u64, v: u32) {
        match off {
            0x08 => {
                // HcCommandStatus: HostControllerReset completes at once.
                if v & 1 != 0 {
                    let fm = self.regs[0x34 / 4];
                    self.reset();
                    self.regs[0x34 / 4] = fm;
                }
                self.regs[2] = v & !1;
            }
            0x0C => self.regs[3] &= !v,
            0x10 => self.regs[4] |= v,
            0x14 => self.regs[4] &= !v,
            // Port status: nothing to do with nothing attached.
            _ if (0x54..0x54 + 4 * PORTS as u64).contains(&off) => {}
            _ => {
                if let Some(r) = self.regs.get_mut((off / 4) as usize) {
                    *r = v;
                }
            }
        }
    }
}

impl Ehci {
    fn reset(&mut self) {
        self.regs = [0; 0x80 / 4];
        self.regs[1] = 0x1000; // USBSTS: halted
        for p in 0..PORTS {
            self.regs[0x44 / 4 + p] = 0x1000; // powered, nothing connected
        }
    }

    fn read(&mut self, off: u64) -> u32 {
        if off < CAPLENGTH {
            return match off {
                0x00 => 0x0100_0000 | CAPLENGTH as u32, // HCIVERSION 1.0, CAPLENGTH
                // HCSPARAMS: ports, port power control, one companion
                // controller for all of them.
                0x04 => PORTS as u32 | 0x10 | (PORTS as u32) << 8 | 1 << 12,
                _ => 0,
            };
        }
        let o = off - CAPLENGTH;
        match o {
            0x04 => {
                // USBSTS: halted mirrors Run/Stop; schedule status bits
                // follow their enables.
                let cmd = self.regs[0];
                let mut v = self.regs[1] & 0x3F;
                if cmd & 1 == 0 {
                    v |= 0x1000;
                }
                if cmd & 0x10 != 0 {
                    v |= 0x4000;
                }
                if cmd & 0x20 != 0 {
                    v |= 0x8000;
                }
                v
            }
            0x0C => {
                if self.regs[0] & 1 != 0 {
                    self.frame = self.frame.wrapping_add(8);
                }
                self.frame & 0x3FFF
            }
            _ => self.regs.get((o / 4) as usize).copied().unwrap_or(0),
        }
    }

    fn write(&mut self, off: u64, v: u32) {
        if off < CAPLENGTH {
            return;
        }
        let o = off - CAPLENGTH;
        match o {
            0x00 => {
                if v & 2 != 0 {
                    // HCRESET completes at once.
                    self.reset();
                    self.regs[0] = v & !3;
                } else {
                    self.regs[0] = v;
                }
            }
            0x04 => self.regs[1] &= !(v & 0x3F),
            0x44..=0x53 => {
                // PORTSC: keep power and ownership, ignore the rest.
                let r = &mut self.regs[(o / 4) as usize];
                *r = (*r & !0x3000) | (v & 0x3000);
            }
            _ => {
                if let Some(r) = self.regs.get_mut((o / 4) as usize) {
                    *r = v;
                }
            }
        }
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
            if (OHCI[i]..OHCI[i] + SPAN).contains(&addr) {
                return self.ohci[i].write(addr - OHCI[i], v);
            }
            if (EHCI[i]..EHCI[i] + SPAN).contains(&addr) {
                return self.ehci[i].write(addr - EHCI[i], v);
            }
        }
    }
}

xe_state::state!(Ohci { regs, frame });
xe_state::state!(Ehci { regs, frame });
xe_state::state!(Usb { ohci, ehci });
