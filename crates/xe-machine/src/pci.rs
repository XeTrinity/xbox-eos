//! PCI configuration space (ECAM at 0xD000_0000: bus << 20 | device << 15
//! | function << 12 | register).
//!
//! The device list follows the open-source Xbox 360 Linux port's device
//! tree and drivers: bus 0 holds the host side (device 2 is the Xenos GPU);
//! bus 1 is the southbridge. Vendor 0x1414 is Microsoft. Device IDs the
//! Linux drivers name are used as-is; the rest (marked "assumed") follow
//! the same numbering and get corrected when boot code disagrees.
//!
//! Registers are stored little-endian as PCI defines them. Writes land in
//! the store except the read-only identification block; a BAR written
//! with all ones reads back its size mask, as PCI BAR sizing expects.

pub const BASE: u64 = 0x200_D000_0000;
pub const SIZE: u64 = 0x0100_0000;

pub const VENDOR_MICROSOFT: u16 = 0x1414;

/// GPU device ids by board family (from the Linux port's GPU driver).
pub mod gpu_id {
    pub const XENON: u16 = 0x5811;
    pub const ZEPHYR_FALCON: u16 = 0x5821;
    pub const JASPER: u16 = 0x5831;
    pub const SLIM: u16 = 0x5841;
}

#[derive(Debug, Clone, Copy)]
pub struct DeviceDesc {
    pub bus: u8,
    pub dev: u8,
    pub func: u8,
    pub device_id: u16,
    /// Class code (base, sub, prog-if) and revision as the 32-bit
    /// register at 0x08.
    pub class_rev: u32,
    /// Header type byte (1 = PCI-to-PCI bridge).
    pub header: u8,
    /// Sizes of BAR0.. (0 = not implemented).
    pub bars: [u32; 2],
    pub name: &'static str,
}

const fn d(bus: u8, dev: u8, func: u8, device_id: u16, class_rev: u32, bars: [u32; 2], name: &'static str) -> DeviceDesc {
    DeviceDesc { bus, dev, func, device_id, class_rev, header: 0, bars, name }
}

/// Devices for a slim console (the user's Corona). Other board families
/// differ in the GPU id.
pub fn devices(gpu: u16) -> Vec<DeviceDesc> {
    let mut v = vec![
        // Bus 0: host bridge (assumed id) and the bridge that runs bus 1.
        d(0, 0, 0, 0x5800, 0x0600_0000, [0, 0], "host bridge (assumed id)"),
        DeviceDesc { header: 1, ..d(0, 1, 0, 0x5801, 0x0604_0000, [0, 0], "PCI bridge to the southbridge (assumed id)") },
        d(0, 2, 0, gpu, 0x0380_0000, [0x2_0000, 0], "Xenos GPU"),
        // Bus 1: the southbridge, in the Linux port's interrupt-map order.
        d(1, 0, 0, 0x5804, 0x0401_0000, [0x1000, 0], "XMA audio decoder (assumed id)"),
        d(1, 1, 0, 0x5802, 0x0101_8F00, [0x100, 0x100], "SATA DVD drive"),
        d(1, 2, 0, 0x5803, 0x0101_8F00, [0x100, 0x100], "SATA hard disk"),
        d(1, 4, 0, 0x5805, 0x0C03_1000, [0x1000, 0], "USB OHCI #1 (assumed id)"),
        d(1, 4, 1, 0x5806, 0x0C03_2000, [0x1000, 0], "USB EHCI #1 (assumed id)"),
        d(1, 5, 0, 0x5807, 0x0C03_1000, [0x1000, 0], "USB OHCI #2 (assumed id)"),
        d(1, 5, 1, 0x5808, 0x0C03_2000, [0x1000, 0], "USB EHCI #2 (assumed id)"),
        d(1, 7, 0, 0x580A, 0x0200_0000, [0x100, 0], "Ethernet"),
        d(1, 8, 0, 0x580B, 0x0580_0000, [0x400, 0x0100_0000], "flash controller"),
        d(1, 9, 0, 0x580C, 0x0401_0000, [0x100, 0], "audio"),
        d(1, 10, 0, 0x580D, 0x0C05_0000, [0x100, 0], "SMC"),
    ];
    v.sort_by_key(|x| (x.bus, x.dev, x.func));
    v
}

pub struct Function {
    pub desc: DeviceDesc,
    pub cfg: [u8; 256],
}

pub struct Pci {
    pub funcs: Vec<Function>,
}

impl Function {
    /// BAR n as programmed (memory BARs: address bits only).
    pub fn bar(&self, n: usize) -> u32 {
        let o = 0x10 + 4 * n;
        u32::from_le_bytes(self.cfg[o..o + 4].try_into().unwrap()) & !0xF
    }
}

impl Pci {
    pub fn new(gpu: u16) -> Self {
        let list = devices(gpu);
        let multifunction = |x: &DeviceDesc| list.iter().any(|y| (y.bus, y.dev) == (x.bus, x.dev) && y.func != 0);
        let funcs = list
            .iter()
            .copied()
            .map(|desc| {
                let mut cfg = [0u8; 256];
                cfg[0..2].copy_from_slice(&VENDOR_MICROSOFT.to_le_bytes());
                cfg[2..4].copy_from_slice(&desc.device_id.to_le_bytes());
                cfg[8..12].copy_from_slice(&desc.class_rev.to_le_bytes());
                cfg[0x0E] = desc.header | if multifunction(&desc) { 0x80 } else { 0 };
                Function { desc, cfg }
            })
            .collect();
        Pci { funcs }
    }

    pub fn set_revision(&mut self, bus: u8, dev: u8, revision: u8) {
        for f in self.funcs.iter_mut().filter(|f| (f.desc.bus, f.desc.dev) == (bus, dev)) {
            f.cfg[8] = revision;
        }
    }

    pub fn handles(addr: u64) -> bool {
        (BASE..BASE + SIZE).contains(&addr)
    }

    fn locate(&mut self, addr: u64) -> (Option<&mut Function>, usize) {
        let off = addr - BASE;
        let bus = (off >> 20) as u8;
        let dev = ((off >> 15) & 0x1F) as u8;
        let func = ((off >> 12) & 7) as u8;
        let reg = (off & 0xFFF) as usize;
        let f = self.funcs.iter_mut().find(|f| f.desc.bus == bus && f.desc.dev == dev && f.desc.func == func);
        (f, reg)
    }

    /// Read `buf.len()` bytes; absent devices read as all ones.
    pub fn read(&mut self, addr: u64, buf: &mut [u8]) {
        let (f, reg) = self.locate(addr);
        match f {
            Some(f) => {
                for (i, b) in buf.iter_mut().enumerate() {
                    *b = f.cfg.get(reg + i).copied().unwrap_or(0);
                }
            }
            None => buf.fill(0xFF),
        }
    }

    pub fn write(&mut self, addr: u64, data: &[u8]) {
        let (f, reg) = self.locate(addr);
        let Some(f) = f else { return };
        for (i, &b) in data.iter().enumerate() {
            let r = reg + i;
            // Identification (vendor, device, revision, class, header
            // type) is read-only.
            if !(4..256).contains(&r) || (8..12).contains(&r) || r == 0x0E {
                continue;
            }
            f.cfg[r] = b;
        }
        // BAR sizing: all ones reads back the size mask.
        for (n, &size) in f.desc.bars.iter().enumerate() {
            let o = 0x10 + 4 * n;
            if size == 0 {
                f.cfg[o..o + 4].fill(0);
                continue;
            }
            let v = u32::from_le_bytes(f.cfg[o..o + 4].try_into().unwrap());
            let v = if v == 0xFFFF_FFFF { !(size - 1) } else { v & !(size - 1) };
            f.cfg[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
}

xe_state::state!(Function { cfg } skip { desc });

impl xe_state::State for Pci {
    fn save(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
        Function::save_slice(&self.funcs, w)
    }
    fn load(&mut self, r: &mut dyn std::io::Read) -> std::io::Result<()> {
        Function::load_slice(&mut self.funcs, r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_and_bar_sizing() {
        let mut p = Pci::new(gpu_id::SLIM);
        let gpu = BASE + (2 << 15);
        let mut b = [0u8; 4];
        p.read(gpu, &mut b);
        assert_eq!(u32::from_le_bytes(b), 0x5841_1414);
        p.write(gpu + 0x10, &0xFFFF_FFFFu32.to_le_bytes());
        p.read(gpu + 0x10, &mut b);
        assert_eq!(u32::from_le_bytes(b), !(0x2_0000 - 1));
        p.write(gpu + 0x10, &0xEC80_0000u32.to_le_bytes());
        p.read(gpu + 0x10, &mut b);
        assert_eq!(u32::from_le_bytes(b), 0xEC80_0000);
        p.write(gpu, &[0, 0, 0, 0]);
        p.read(gpu, &mut b);
        assert_eq!(u32::from_le_bytes(b), 0x5841_1414, "ids are read-only");
        // USB OHCI and EHCI share a device; the GPU stands alone.
        p.read(BASE + (1 << 20) + (4 << 15) + 0x0C, &mut b);
        assert_eq!(b[2], 0x80);
        p.read(gpu + 0x0C, &mut b);
        assert_eq!(b[2], 0);
        // Nothing at bus 0 device 3.
        p.read(BASE + (3 << 15), &mut b);
        assert_eq!(b, [0xFF; 4]);
        // The SMC on bus 1.
        p.read(BASE + (1 << 20) + (10 << 15), &mut b);
        assert_eq!(u32::from_le_bytes(b), 0x580D_1414);
    }
}
