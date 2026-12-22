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
}

#[test]
fn strict_mode_stops_on_unknown_devices() {
    let mut s = soc();
    assert!(s.read_u32(phys::SOUTHBRIDGE + 0x1080).is_err());
    assert!(s.read_u32(phys::ROM + 0xFC).is_err(), "no boot ROM image");
    s.strict = false;
    assert_eq!(s.read_u32(phys::SOUTHBRIDGE + 0x1080).unwrap(), 0);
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
