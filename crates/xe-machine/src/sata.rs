//! The southbridge's two SATA ports on the bus: the DVD drive's and the hard
//! drive's. The tray moves on the same clock.

use crate::ata;
use crate::disc::Disc;
use crate::dma::Shared;
use crate::soc::{MmioAccess, Soc};
use crate::tray;

pub const DVD: u64 = 0x200_EA00_1200;
pub const HDD: u64 = 0x200_EA00_1300;
/// Bridge interrupts, from the routes the kernel sets (priorities 0x24 and
/// 0x20).
const DVD_IRQ: u64 = 1;
const HDD_IRQ: u64 = 2;

pub fn handles(addr: u64) -> bool {
    (DVD..HDD + ata::SIZE).contains(&addr)
}

impl Soc {
    pub(crate) fn sata_access(&mut self, addr: u64, buf: &mut [u8], write: bool, data: &[u8]) {
        let off = addr % ata::SIZE;
        self.dvd.unit.set_tray(self.smc.tray.state != tray::state::CLOSED);
        self.dvd.unit.find_questions(&self.ram);
        match (addr >= HDD, write) {
            (true, true) => self.hdd.write(off, data, &mut Shared { ram: &mut self.ram, graphics: &mut self.gpu.renderer }),
            (true, false) => self.hdd.read(off, buf),
            (false, true) => self.dvd.write(off, data, &mut Shared { ram: &mut self.ram, graphics: &mut self.gpu.renderer }),
            (false, false) => self.dvd.read(off, buf),
        }
        let bytes = if write { data } else { &*buf };
        if off != 0 {
            let value = bytes.iter().rev().fold(0, |v, &b| v << 8 | b as u64);
            self.log_access(MmioAccess { addr, size: bytes.len(), write, value });
        }
        self.sata_irq();
    }

    pub fn sata_tick(&mut self, ticks: u64) {
        self.hdd.tick(ticks, &mut Shared { ram: &mut self.ram, graphics: &mut self.gpu.renderer });
        self.dvd.tick(ticks, &mut Shared { ram: &mut self.ram, graphics: &mut self.gpu.renderer });
        self.sata_irq();
        self.smc.tick(ticks);
        self.dvd.unit.set_tray(self.smc.tray.state != tray::state::CLOSED);
        if self.dvd.unit.next.is_some() {
            if self.smc.tray.state == tray::state::OPEN {
                self.dvd.unit.disc = self.dvd.unit.next.take().flatten();
                self.smc.move_tray(false);
            } else {
                self.smc.move_tray(true);
            }
        }
        self.smc_irq();
    }

    pub fn sata_next_event(&self) -> Option<u64> {
        let swap = self.dvd.unit.next.as_ref().map(|_| 1).filter(|_| self.smc.tray.next_event().is_none());
        [swap, self.hdd.next_event(), self.dvd.next_event(), self.smc.tray.next_event()].into_iter().flatten().min()
    }

    /// Ticks until a device does something.
    pub fn next_event(&self) -> Option<u64> {
        [self.gpu.next_display_event(), self.usb.next_event(), self.audio.next_event(), self.sata_next_event()].into_iter().flatten().min()
    }

    /// The eject button on the console's front.
    pub fn press_eject(&mut self) {
        self.smc.move_tray(matches!(self.smc.tray.state, tray::state::CLOSED | tray::state::CLOSING));
        self.smc_irq();
    }

    /// Open the tray, change what is in it, and close it again.
    pub fn change_disc(&mut self, disc: Option<Disc>) {
        self.dvd.unit.next = Some(disc);
        self.smc.move_tray(true);
        self.smc_irq();
    }

    fn sata_irq(&mut self) {
        if std::mem::take(&mut self.hdd.irq_request) {
            self.bridge_irq(HDD_IRQ);
        }
        if std::mem::take(&mut self.dvd.irq_request) {
            self.bridge_irq(DVD_IRQ);
        }
    }
}
