//! Ethernet: the MDIO port to the PHY, with no cable plugged in. The
//! rest of the controller is plain storage for now.
//!
//! MDIO control/data at +0x44 (little-endian), as the kernel's driver
//! uses it: bit 4 busy (written as 1 to start a transfer), bit 5 write,
//! bits 6..11 PHY address, bits 11..16 register, bits 16..32 data.

pub const BASE: u64 = 0x200_EA00_1400;
pub const MDIO: u64 = BASE + 0x44;

const BUSY: u32 = 0x10;
const WRITE: u32 = 0x20;

/// MII registers (IEEE 802.3 clause 22).
const BMCR: usize = 0;
const BMSR: usize = 1;
const PHYID1: usize = 2;
const PHYID2: usize = 3;

#[derive(Debug, Clone)]
pub struct Enet {
    mdio: u32,
    phy: [u16; 32],
}

impl Default for Enet {
    fn default() -> Self {
        let mut phy = [0; 32];
        phy[BMCR] = 0x3100;
        phy[BMSR] = 0x7849; // 10/100, autonegotiation able, link down
        // Micrel: one of the vendors the kernel accepts (id 1 of 0x15,
        // 0x22, 0x4D, 0x141 or 0x143). Consoles vary.
        phy[PHYID1] = 0x0022;
        phy[PHYID2] = 0x1550;
        phy[4] = 0x01E1;
        Enet { mdio: 0, phy }
    }
}

impl Enet {
    pub fn read_mdio(&self) -> u32 {
        self.mdio
    }

    /// Transfers complete at once, so BUSY never reads back set.
    pub fn write_mdio(&mut self, v: u32) {
        self.mdio = v & !BUSY;
        if v & BUSY == 0 {
            return;
        }
        let reg = (v >> 11) as usize & 31;
        if v & WRITE == 0 {
            self.mdio = (self.mdio & 0xFFFF) | (self.phy[reg] as u32) << 16;
        } else if !matches!(reg, BMSR | PHYID1 | PHYID2) {
            // Reset (bit 15) and restart-autonegotiation (bit 9) self-clear.
            let data = (v >> 16) as u16;
            self.phy[reg] = if reg == BMCR { data & !0x8200 } else { data };
        }
    }
}

xe_state::state!(Enet { mdio, phy });

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phy_reset_completes_and_identifies() {
        let mut e = Enet::default();
        e.write_mdio(0x9000 << 16 | WRITE | BUSY);
        assert_eq!(e.read_mdio() & BUSY, 0);
        e.write_mdio(BUSY);
        assert_eq!(e.read_mdio() >> 16, 0x1000, "reset bit has cleared");
        e.write_mdio(2 << 11 | BUSY);
        assert_eq!(e.read_mdio() >> 16, 0x22);
    }
}
