use xe_cpu::Bus;
use xe_machine::{Soc, phys};

fn soc() -> Soc {
    let mut fuses = [0u64; 12];
    for (i, f) in fuses.iter_mut().enumerate() {
        *f = 0x0101_0101_0101_0101 * i as u64;
    }
    Soc::new(vec![0xAB; 0x1000], fuses)
}

#[test]
fn fuse_rows_are_0x200_apart() {
    let mut s = soc();
    assert_eq!(s.read_u64(phys::FUSES + 3 * 0x200).unwrap(), 0x0303_0303_0303_0303);
    assert!(s.read_u64(phys::FUSES + 12 * 0x200).is_ok(), "past the rows is latch space, not a fuse");
}

/// As CD does for the 18th update: the second digit of row 8.
#[test]
fn a_fuse_is_burned_by_its_own_address_once_there_is_power() {
    let mut s = soc();
    let (row, power) = (phys::FUSES + 8 * 0x200, phys::FUSE_POWER);
    let was = s.fuses;
    s.write_u64(row + 7 * 8, 1).unwrap();
    assert_eq!(s.fuses, was, "no power");
    s.write_u64(power, 1 << 63).unwrap();
    for bit in 4..8 {
        s.write_u64(row + bit * 8, 1).unwrap();
    }
    s.write_u64(row, 0).unwrap();
    s.write_u64(power, 0).unwrap();
    assert_eq!(s.read_u64(row).unwrap(), was[8] | 0x0F00_0000_0000_0000, "what was burned stays");
    assert_eq!((s.fuses[7], s.fuses[9]), (was[7], was[9]));
}

#[test]
fn post_codes_are_recorded() {
    let mut s = soc();
    s.write_u64(phys::POST, 0xD5u64 << 56).unwrap();
    s.write_u64(phys::POST, 0xDBu64 << 56).unwrap();
    assert_eq!(s.post, vec![0xD5, 0xDB]);
}

#[test]
fn latches_remember_and_log() {
    let mut s = soc();
    let a = 0x200_0006_0430;
    assert_eq!(s.read_u64(a).unwrap(), 0);
    s.write_u64(a, 0x3FE0_0000_0000_0000).unwrap();
    assert_eq!(s.read_u64(a).unwrap(), 0x3FE0_0000_0000_0000);
    assert_eq!(s.mmio_log.len(), 3);
    assert_eq!(s.mmio_counts[&0x200_0006_0000], (2, 1));
}

#[test]
fn strict_mode_stops_on_unknown_devices() {
    let mut s = soc();
    let unknown = 0x400_0000_0000;
    assert!(s.read_u32(unknown).is_err());
    s.strict = false;
    assert_eq!(s.read_u32(unknown).unwrap(), 0);
}

#[test]
fn nand_window_is_read_only_and_reads_erased_past_end() {
    let mut s = soc();
    assert_eq!(s.read_u8(phys::NAND).unwrap(), 0xAB);
    assert_eq!(s.read_u8(phys::NAND + 0x2000).unwrap(), 0xFF);
    assert!(s.write_u8(phys::NAND, 0).is_err());
}

#[test]
fn rng_varies() {
    let mut s = soc();
    let a = s.read_u64(phys::RNG).unwrap();
    let b = s.read_u64(phys::RNG).unwrap();
    assert_ne!(a, b);
}
