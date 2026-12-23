use std::path::{Path, PathBuf};

use xe_cpu::Bus;
use xe_machine::disk_image::DiskImage;
use xe_machine::{Soc, State, sata};

const RAM: u64 = 0;
const TABLE: u32 = 0x1000;
const BUFFER: u32 = 0x2000;

struct Temp(PathBuf);

impl Temp {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("xeos-{}-{name}.img", std::process::id()));
        let _ = std::fs::remove_file(&p);
        Temp(p)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn drive(path: &Path) -> Soc {
    let mut s = Soc::new(vec![0; 0x1000], [0; 12]);
    s.hdd.unit.image = Some(DiskImage::open(path, false).unwrap());
    s
}

fn settle(s: &mut Soc) {
    while let Some(n) = s.sata_next_event() {
        s.sata_tick(n);
    }
}

fn command(s: &mut Soc, port: u64, code: u8, lba: u32, count: u8) {
    let [low, mid, high, top] = lba.to_le_bytes();
    for (off, v) in [(2, count), (3, low), (4, mid), (5, high), (6, 0x40 | top), (7, code)] {
        s.write_u8(port + off, v).unwrap();
    }
}

fn status(s: &mut Soc, port: u64) -> u8 {
    s.read_u8(port + 7).unwrap()
}

/// Point the bus master at `parts` of memory and start it.
fn start_dma(s: &mut Soc, port: u64, parts: &[(u32, u16)], to_memory: bool) {
    for (i, &(at, size)) in parts.iter().enumerate() {
        let last = if i + 1 == parts.len() { 0x8000_0000 } else { 0u32 };
        let e = RAM + TABLE as u64 + 8 * i as u64;
        s.write_u32(e, at.swap_bytes()).unwrap();
        s.write_u32(e + 4, (last | size as u32).swap_bytes()).unwrap();
    }
    s.write_u32(port + 0x24, TABLE.swap_bytes()).unwrap();
    s.write_u8(port + 0x20, if to_memory { 9 } else { 1 }).unwrap();
}

#[test]
fn a_file_that_is_not_our_drive_is_refused_and_left_alone() {
    let t = Temp::new("foreign");
    let before = vec![0x5A; 0x4000];
    std::fs::write(&t.0, &before).unwrap();
    assert!(DiskImage::open(&t.0, false).is_err());
    assert!(DiskImage::create(&t.0, 1 << 11).is_err(), "never replaces a file");
    assert_eq!(std::fs::read(&t.0).unwrap(), before);
}

#[test]
fn a_dma_write_survives_and_reads_back_in_pieces() {
    let t = Temp::new("dma");
    DiskImage::create(&t.0, 1 << 11).unwrap();
    let data: Vec<u8> = (0..1024u32).map(|i| (i * 7) as u8).collect();
    let mut s = drive(&t.0);
    s.ram[BUFFER as usize..][..1024].copy_from_slice(&data);
    command(&mut s, sata::HDD, 0xCA, 100, 2);
    start_dma(&mut s, sata::HDD, &[(BUFFER, 1024)], false);
    settle(&mut s);
    assert_eq!((status(&mut s, sata::HDD), s.read_u8(sata::HDD + 0x22).unwrap()), (0x50, 4));

    drop(s);
    let mut s = drive(&t.0);
    command(&mut s, sata::HDD, 0xC8, 100, 2);
    start_dma(&mut s, sata::HDD, &[(BUFFER, 512), (0x8000, 512)], true);
    settle(&mut s);
    assert_eq!(s.ram[BUFFER as usize..][..512], data[..512]);
    assert_eq!(s.ram[0x8000..][..512], data[512..]);
    assert_eq!(s.read_u8(sata::HDD + 0x22).unwrap(), 4);
}

#[test]
fn a_read_shorter_than_its_table_leaves_the_bus_master_active() {
    let t = Temp::new("short");
    DiskImage::create(&t.0, 1 << 11).unwrap();
    let mut s = drive(&t.0);
    command(&mut s, sata::HDD, 0xC8, 0, 1);
    start_dma(&mut s, sata::HDD, &[(BUFFER, 1024)], true);
    settle(&mut s);
    assert_eq!(s.read_u8(sata::HDD + 0x22).unwrap(), 5);
}

#[test]
fn a_sector_past_the_end_is_an_error() {
    let t = Temp::new("end");
    DiskImage::create(&t.0, 1 << 11).unwrap();
    let mut s = drive(&t.0);
    command(&mut s, sata::HDD, 0xC8, (1 << 11) - 1, 2);
    settle(&mut s);
    assert_eq!(status(&mut s, sata::HDD) & 1, 1);
    assert_eq!(s.read_u8(sata::HDD + 1).unwrap(), 0x10);
}

#[test]
fn scratch_writes_stay_out_of_the_file_and_in_the_state() {
    let t = Temp::new("scratch");
    DiskImage::create(&t.0, 1 << 11).unwrap();
    let before = std::fs::read(&t.0).unwrap();
    let mut d = DiskImage::open(&t.0, true).unwrap();
    d.write(7, &[9; 1024]).unwrap();
    let mut state = Vec::new();
    d.save(&mut state).unwrap();
    drop(d);
    assert_eq!(std::fs::read(&t.0).unwrap(), before);
    let mut d = DiskImage::open(&t.0, true).unwrap();
    d.load(&mut &state[..]).unwrap();
    let mut out = [0; 2048];
    d.read(6, &mut out).unwrap();
    assert_eq!((out[511], out[512], out[1535], out[1536]), (0, 9, 9, 0));
    drop(d);
    assert!(DiskImage::open(&t.0, false).unwrap().load(&mut &state[..]).is_err(), "the file lacks those writes");
}

#[test]
fn a_state_is_refused_once_the_drive_has_moved_on() {
    let t = Temp::new("moved");
    DiskImage::create(&t.0, 1 << 11).unwrap();
    let mut d = DiskImage::open(&t.0, false).unwrap();
    d.write(50, &[1; 512]).unwrap();
    let mut state = Vec::new();
    d.save(&mut state).unwrap();
    d.load(&mut &state[..]).unwrap();
    d.write(50, &[2; 512]).unwrap();
    assert!(d.load(&mut &state[..]).is_err());
}

#[test]
fn an_empty_port_reads_as_no_drive() {
    let mut s = Soc::new(vec![0; 0x1000], [0; 12]);
    assert_eq!(status(&mut s, sata::HDD), 0x7F);
    assert_eq!(s.read_u32(sata::HDD + 0x10).unwrap(), 0);
}

fn packet(s: &mut Soc, cdb: [u8; 12]) {
    s.write_u8(sata::DVD + 1, 1).unwrap();
    s.write_u8(sata::DVD + 7, 0xA0).unwrap();
    for w in cdb.chunks(4) {
        s.write_u32(sata::DVD, u32::from_be_bytes(w.try_into().unwrap())).unwrap();
    }
}

fn sense(s: &mut Soc) -> [u8; 3] {
    packet(s, [3, 0, 0, 0, 18, 0, 0, 0, 0, 0, 0, 0]);
    start_dma(s, sata::DVD, &[(BUFFER, 18)], true);
    settle(s);
    let d = &s.ram[BUFFER as usize..];
    [d[2], d[12], d[13]]
}

#[test]
fn an_empty_drive_says_so_and_knows_its_tray() {
    let mut s = Soc::new(vec![0; 0x1000], [0; 12]);
    for (open, qualifier) in [(false, 1), (true, 2), (false, 1)] {
        if open != s.dvd.unit.tray_open {
            s.press_eject();
            settle(&mut s);
        }
        packet(&mut s, [0; 12]);
        settle(&mut s);
        assert_eq!(status(&mut s, sata::DVD) & 1, 1);
        assert_eq!(sense(&mut s), [2, 0x3A, qualifier]);
    }
}
