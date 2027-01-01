use std::io::Write;
use std::path::{Path, PathBuf};

use xe_cpu::Bus;
use xe_crypto::sha1;
use xe_machine::disc::Disc;
use xe_machine::disk_image::{self, DiskImage};
use xe_machine::fatx::{self, STORAGE, Volume};
use xe_machine::package::Package;
use xe_machine::{Soc, State, dvd_auth, sata};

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
fn a_drive_in_use_says_so() {
    let t = Temp::new("in-use");
    DiskImage::create(&t.0, 1 << 11).unwrap();
    let d = DiskImage::open(&t.0, false).unwrap();
    for scratch in [false, true] {
        assert_eq!(DiskImage::open(&t.0, scratch).err().unwrap().kind(), std::io::ErrorKind::WouldBlock);
    }
    drop(d);
    let _reader = DiskImage::open(&t.0, true).unwrap();
    assert!(DiskImage::open(&t.0, true).is_ok(), "any number may only read it");
    assert_eq!(DiskImage::open(&t.0, false).err().unwrap().kind(), std::io::ErrorKind::WouldBlock);
}

#[test]
fn a_drive_takes_the_room_of_what_is_on_it() {
    let t = Temp::new("room");
    DiskImage::create(&t.0, 120_000_000_000 / 512).unwrap();
    let mut d = DiskImage::open(&t.0, false).unwrap();
    let blank = disk_image::on_disk(&t.0).unwrap();
    assert!((1..2 << 20).contains(&blank), "{blank}");
    d.write(1 << 20, &vec![1; 8 << 20]).unwrap();
    d.flush().unwrap();
    let written = disk_image::on_disk(&t.0).unwrap() - blank;
    assert!((8 << 20..10 << 20).contains(&written), "{written}");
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

/// Read 64 KB from both drives. Returns the ticks each took, and what arrived.
fn read_both(fast: bool, hdd: &Path, disc: &Path) -> [(u64, Vec<u8>); 2] {
    let mut s = drive(hdd);
    s.change_disc(Some(Disc::open(disc).unwrap()));
    settle(&mut s);
    (s.hdd.unit.fast, s.dvd.unit.fast) = (fast, fast);
    [sata::HDD, sata::DVD].map(|port| {
        if port == sata::HDD {
            command(&mut s, port, 0xC8, 0, 128);
        } else {
            packet(&mut s, [0x28, 0, 0, 0, 0, 0, 0, 0, 32, 0, 0, 0]);
        }
        s.ram[BUFFER as usize..][..1 << 16].fill(0);
        start_dma(&mut s, port, &[(BUFFER, 0x8000), (BUFFER + 0x8000, 0x8000)], true);
        let mut ticks = 0;
        while let Some(n) = s.sata_next_event() {
            s.sata_tick(n);
            ticks += n;
        }
        (ticks, s.ram[BUFFER as usize..][..1 << 16].to_vec())
    })
}

#[test]
fn fast_drives_bring_the_same_data_sooner() {
    let (hdd, disc) = (Temp::new("fast-hdd"), Temp::new("fast-disc"));
    let data: Vec<u8> = (0..1u32 << 16).map(|i| (i / 512 + i) as u8).collect();
    DiskImage::create(&hdd.0, 1 << 11).unwrap();
    DiskImage::open(&hdd.0, false).unwrap().write(0, &data).unwrap();
    std::fs::write(&disc.0, &data).unwrap();
    for ((slow, a), (fast, b)) in read_both(false, &hdd.0, &disc.0).into_iter().zip(read_both(true, &hdd.0, &disc.0)) {
        assert!(a == data && b == data);
        assert!(fast * 4 < slow, "{fast} and {slow} ticks");
    }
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

    d.write(7, &[5; 512]).unwrap();
    let mut kept = Default::default();
    d.swap_scratch(&mut kept);
    d.load(&mut &state[..]).unwrap();
    d.swap_scratch(&mut kept);
    d.read(6, &mut out).unwrap();
    assert_eq!((out[512], out[1024]), (5, 9), "as before the state was loaded");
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

fn mode(s: &mut Soc, page: &[u8]) -> Vec<u8> {
    let len = 8 + page.len() as u8;
    s.ram[BUFFER as usize..][..8].fill(0);
    s.ram[BUFFER as usize + 8..][..page.len()].copy_from_slice(page);
    packet(s, [0x55, 0, 0, 0, 0, 0, 0, 0, len, 0, 0, 0]);
    start_dma(s, sata::DVD, &[(BUFFER, len as u16)], false);
    settle(s);
    assert_eq!(status(s, sata::DVD) & 1, 0);
    packet(s, [0x5A, 0, page[0], 0, 0, 0, 0, 0, 0x3A, 0, 0, 0]);
    start_dma(s, sata::DVD, &[(BUFFER, 0x3A)], true);
    settle(s);
    s.ram[BUFFER as usize + 8..][..0x32].to_vec()
}

#[test]
fn the_drive_proves_it_has_the_consoles_key() {
    let (key, session, challenge, iv) = ([7; 16], [8; 16], [9; 16], [3; 16]);
    for code in [dvd_auth::PLAIN, dvd_auth::SPREAD] {
        let mut s = Soc::new(vec![0; 0x1000], [0; 12]);
        s.dvd.unit.key = Some(key);
        let wrap = if code == dvd_auth::SPREAD { dvd_auth::spread(&key, &iv) } else { key };
        let mut secrets = [session, challenge].concat();
        dvd_auth::encrypt(&wrap, iv, &mut secrets);
        let mut page = vec![code, 0x40];
        page.extend(secrets);
        page.extend(iv);
        page.resize(0x42, 0);
        let mut answer = mode(&mut s, &page);
        assert_eq!(answer[..2], [code, 0x30]);
        dvd_auth::decrypt(&session, iv, &mut answer[2..34]);
        assert_eq!(answer[2..34], [[0; 16], challenge].concat());
        assert!(s.dvd.unit.trusted());

        let (question, reply) = ([5; 16], [6; 16]);
        s.dvd.unit.answers = vec![[[4; 16]; 2], [question, reply]];
        for (page, len) in [(dvd_auth::QUESTION, 0x20), (dvd_auth::LONG_QUESTION, 0x30)] {
            let mut asked = question.to_vec();
            asked.resize(len, 0);
            dvd_auth::encrypt(&session, iv, &mut asked);
            let mut answer = mode(&mut s, &[&[page, len as u8], &asked[..]].concat());
            assert_eq!(answer[..2], [page, len as u8]);
            dvd_auth::decrypt(&session, iv, &mut answer[2..34]);
            assert_eq!(answer[2..34], [question, reply].concat());
        }
    }
}

#[test]
fn a_changed_disc_reads_and_a_read_past_its_end_does_not() {
    let t = Temp::new("disc");
    std::fs::write(&t.0, [[1u8; 2048], [2; 2048], [3; 2048]].concat()).unwrap();
    let mut s = Soc::new(vec![0; 0x1000], [0; 12]);
    s.change_disc(Some(Disc::open(&t.0).unwrap()));
    settle(&mut s);
    assert!(!s.dvd.unit.tray_open);
    packet(&mut s, [0x28, 0, 0, 0, 0, 1, 0, 0, 2, 0, 0, 0]);
    start_dma(&mut s, sata::DVD, &[(BUFFER, 4096)], true);
    settle(&mut s);
    assert_eq!((s.ram[BUFFER as usize], s.ram[BUFFER as usize + 4095]), (2, 3));
    packet(&mut s, [0x28, 0, 0, 0, 0, 2, 0, 0, 2, 0, 0, 0]);
    settle(&mut s);
    assert_eq!(sense(&mut s), [5, 0x21, 0]);

    let mut state = Vec::new();
    s.dvd.save(&mut state).unwrap();
    let mut empty = Soc::new(vec![0; 0x1000], [0; 12]);
    assert!(empty.dvd.load(&mut &state[..]).is_err(), "the state needs its disc");
    s.change_disc(None);
    settle(&mut s);
    packet(&mut s, [0; 12]);
    settle(&mut s);
    assert_eq!(sense(&mut s), [2, 0x3A, 1]);
}

/// Send `page` and return when the drive has taken it in, with the ticks that
/// took.
fn send(s: &mut Soc, page: &[u8]) -> u64 {
    let len = 8 + page.len() as u8;
    s.ram[BUFFER as usize..][..8].fill(0);
    s.ram[BUFFER as usize + 8..][..page.len()].copy_from_slice(page);
    packet(s, [0x55, 0, 0, 0, 0, 0, 0, 0, len, 0, 0, 0]);
    start_dma(s, sata::DVD, &[(BUFFER, len as u16)], false);
    let mut ticks = 0;
    while let Some(n) = s.sata_next_event() {
        s.sata_tick(n);
        ticks += n;
    }
    ticks
}

fn receive(s: &mut Soc, cdb: [u8; 12], len: usize) -> Vec<u8> {
    packet(s, cdb);
    start_dma(s, sata::DVD, &[(BUFFER, len as u16)], true);
    settle(s);
    assert_eq!(status(s, sata::DVD) & 1, 0, "{cdb:02x?}");
    s.ram[BUFFER as usize..][..len].to_vec()
}

#[test]
fn a_game_disc_answers_the_console_and_then_shows_the_game() {
    const READ_PAGE: [u8; 12] = [0x5A, 0, 0x3E, 0, 0, 0, 0, 0, 0x2A, 0, 0, 0];
    const CAPACITY: [u8; 12] = [0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    let read = |block| [0x28, 0, 0, 0, 0, block, 0, 0, 1, 0, 0, 0];
    // Two blocks around a game of four blocks, one on each side.
    let t = Temp::new("game-disc");
    std::fs::write(&t.0, (1..=6u8).flat_map(|n| [n; 2048]).collect::<Vec<_>>()).unwrap();
    let table_key = [0x5C; 16];
    let mut sector: Vec<u8> = (0..2048).map(|i| (i % 253) as u8).collect();
    sector[4..8].copy_from_slice(&0x3_0001u32.to_be_bytes());
    sector[12..16].copy_from_slice(&0x3_0002u32.to_be_bytes());
    sector[0x301] = 21;
    let table: Vec<u8> = (0..21u8)
        .flat_map(|i| {
            let kind = match i {
                0 => 0x14,
                1 => 0x24,
                2 => 0xE0,
                3..9 => 0xF0 + i,
                _ => 1,
            };
            [kind, 0x40 + i, 3, 0, i, 1, 2, 3, i, 7, 8, 9]
        })
        .collect();
    sector[0x304..0x400].copy_from_slice(&table);
    dvd_auth::encrypt(&table_key, [0; 16], &mut sector[0x304..0x304 + 240]);
    sector[0x200..0x2D4].fill(0);
    let hash = sha1(&[&0x4CBu32.to_le_bytes(), &sector[..0x4CB]]);
    sector[0x4CB..0x4DF].copy_from_slice(&hash);
    let side = Temp(t.0.with_extension("security"));
    let mut dumped = sector.clone();
    dumped[0x340] ^= 1;
    std::fs::write(&side.0, &dumped).unwrap();
    assert!(Disc::open(&t.0).is_err(), "damaged");
    dumped[0x340] ^= 1;
    // Dumpers put notes of their own in here.
    dumped[0x200..0x2D4].fill(0xEE);
    std::fs::write(&side.0, &dumped).unwrap();

    // One file with the header a drive sends, one without.
    let maker = Temp(t.0.with_extension("manufacturer"));
    std::fs::write(&maker.0, [&[8, 2, 0, 0], &[0xA1; 2048][..]].concat()).unwrap();
    let format = Temp(t.0.with_extension("pfi"));
    std::fs::write(&format.0, [0xB2; 2048]).unwrap();

    let mut s = Soc::new(vec![0; 0x1000], [0; 12]);
    s.dvd.unit.key = Some([7; 16]);
    s.ram[0x804..0x814].copy_from_slice(&table_key);
    s.dvd.unit.disc = Some(Disc::open(&t.0).unwrap());
    let (session, iv) = ([8; 16], [3; 16]);
    let mut secrets = [session, [9; 16]].concat();
    dvd_auth::encrypt(&[7; 16], iv, &mut secrets);
    mode(&mut s, &[&[dvd_auth::PLAIN, 0x40], &secrets[..], &iv, &[0; 16]].concat());

    assert_eq!(receive(&mut s, CAPACITY, 8)[..4], [0, 0, 0, 1]);
    assert_eq!([0, 1].map(|b| receive(&mut s, read(b), 2048)[0]), [1, 6]);

    for (kind, byte) in [(0, 0xB2), (4, 0xA1)] {
        let got = receive(&mut s, [0xAD, 0, 0, 0, 0, 0, 0, kind, 8, 4, 0, 0], 0x804);
        assert_eq!((&got[..5], got[0x803]), (&[8, 2, 0, 0, byte][..], byte));
    }

    let greeting = receive(&mut s, READ_PAGE, 0x2A);
    assert_eq!(greeting[8..10], [0x3E, 0x20]);
    let vector: [u8; 16] = greeting[26..42].try_into().unwrap();
    let mut got = receive(&mut s, [0xAD, 0, 0xFF, 2, 0xFD, 0xFF, 0xFE, 0, 8, 4, 0, 0xC0], 0x804).split_off(4);
    assert_ne!(got, sector);
    dvd_auth::decrypt(&session, vector, &mut got[0x11..0x661]);
    assert_eq!(got, sector);

    let ask = |s: &mut Soc, id: u8, words: [u8; 4]| {
        let mut secret = [[0, 1, 0, 0xE1, 3, id], [words[0], words[1], words[2], words[3], 0, 0]].concat();
        secret.resize(16, 0);
        dvd_auth::encrypt(&session, vector, &mut secret);
        let ticks = send(s, &[&[0x3E, 0x20], &secret[..], &vector].concat());
        let page = receive(s, READ_PAGE, 0x2A).split_off(8);
        assert_eq!(page[..2], [0x3E, 0x20]);
        let mut answer = page[2..18].to_vec();
        dvd_auth::decrypt(&session, page[18..34].try_into().unwrap(), &mut answer);
        (answer[10..14].to_vec(), ticks)
    };
    // A value is as the table has it; an angle comes lowest byte first.
    for (i, want) in [(0, [0, 7, 8, 9]), (1, [9, 8, 7, 1])] {
        let (answer, ticks) = ask(&mut s, 0x40 + i, [i, 1, 2, 3]);
        assert_eq!(answer, want);
        assert!(ticks >= 2_500_000, "the hypervisor does not count an answer after {ticks} ticks");
        assert!(!s.dvd.unit.playing());
    }
    ask(&mut s, 0x42, [0x41, 0x40, 0, 0]);
    assert!(s.dvd.unit.playing());
    assert_eq!(receive(&mut s, CAPACITY, 8)[..4], [0, 0, 0, 3]);
    assert_eq!([0, 3].map(|b| receive(&mut s, read(b), 2048)[0]), [2, 5]);

    // When some games start, the hypervisor asks for the angle between two
    // places it has in a list, and once between two that are in none.
    s.ram[0x900..0x908].copy_from_slice(&(0x0E_1FF0u64 << 40 | 0x0F_3BA0 << 16 | 123).to_be_bytes());
    let mut angle = |from: u32, to: u32| {
        let mut secret = [&[0x11, 0][..], &from.to_be_bytes(), &to.to_be_bytes(), &[0, 0], &360u16.to_be_bytes(), &[0; 2]].concat();
        dvd_auth::encrypt(&session, iv, &mut secret);
        send(&mut s, &[&[0x39, 0x20], &secret[..], &iv].concat());
        let page = receive(&mut s, [0x5A, 0, 0x39, 0, 0, 0, 0, 0, 0x2A, 0, 0, 0], 0x2A).split_off(8);
        assert_eq!(page[..2], [0x39, 0x20]);
        let mut answer = page[2..18].to_vec();
        dvd_auth::decrypt(&session, iv, &mut answer);
        assert_eq!(answer[..10], [&[0x11, 0][..], &from.to_be_bytes(), &to.to_be_bytes()].concat());
        u16::from_be_bytes([answer[12], answer[13]])
    };
    assert_eq!(angle(0x0E_1FF0, 0x0F_3BA0), 123);
    assert!(angle(0x0E_1FF0, 0x0F_3BB0) < 360);

    s.press_eject();
    settle(&mut s);
    s.press_eject();
    settle(&mut s);
    assert_eq!(receive(&mut s, CAPACITY, 8)[..4], [0, 0, 0, 1]);
}

/// An image of nothing but a game partition, with one program on it.
fn plain_game(media_id: [u8; 16]) -> Vec<u8> {
    let mut image: Vec<u8> = (0..65 * 2048).map(|i| (i % 251) as u8).collect();
    let mut put = |at: usize, data: &[u8]| image[at..at + data.len()].copy_from_slice(data);
    let volume = [&b"MICROSOFT*XBOX*MEDIA"[..], &33u32.to_le_bytes(), &28u32.to_le_bytes()].concat();
    put(32 * 2048, &volume);
    let name = b"default.xex";
    put(33 * 2048, &[&[0; 4][..], &34u32.to_le_bytes(), &0x800u32.to_le_bytes(), &[0x80, name.len() as u8], name, &[0xFF; 3]].concat());
    put(34 * 2048, b"XEX2");
    put(34 * 2048 + 0x10, &0x200u32.to_be_bytes());
    put(34 * 2048 + 0x340, &media_id);
    image
}

#[test]
fn a_plain_image_is_shown_as_a_disc_of_our_own() {
    const NOTE: &[u8] = b"xbox-eos made this";
    let t = Temp::new("plain-game");
    let image = plain_game([0xD1; 16]);
    std::fs::write(&t.0, &image).unwrap();
    let mut s = Soc::new(vec![0; 0x1000], [0; 12]);
    s.dvd.unit.key = Some([7; 16]);
    s.dvd.unit.disc = Some(Disc::open(&t.0).unwrap());
    let (session, iv) = ([8; 16], [3; 16]);
    let mut secrets = [session, [9; 16]].concat();
    dvd_auth::encrypt(&[7; 16], iv, &mut secrets);
    mode(&mut s, &[&[dvd_auth::PLAIN, 0x40], &secrets[..], &iv, &[0; 16]].concat());

    // Nothing lies around the game, and the drive still has to show a disc.
    let capacity = |s: &mut Soc| u32::from_be_bytes(receive(s, [0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8)[..4].try_into().unwrap()) + 1;
    let read = |s: &mut Soc, block: u32, count: u8| {
        let [a, b, c, d] = block.to_be_bytes();
        receive(s, [0x28, 0, a, b, c, d, 0, 0, count, 0, 0, 0], count as usize * 2048)
    };
    assert_eq!(capacity(&mut s), 2);
    assert_eq!(read(&mut s, 0, 2), [0; 4096]);
    // Two layers of one block each.
    let format = receive(&mut s, [0xAD, 0, 0, 0, 0, 0, 0, 0, 8, 4, 0, 0], 0x804);
    assert_eq!(format[4..20], [1, 2, 0x31, 0x10, 0, 3, 0, 0, 0, 0xFC, 0xFF, 0xFF, 0, 3, 0, 0]);

    let greeting = receive(&mut s, [0x5A, 0, 0x3E, 0, 0, 0, 0, 0, 0x2A, 0, 0, 0], 0x2A);
    let vector: [u8; 16] = greeting[26..42].try_into().unwrap();
    let mut sector = receive(&mut s, [0xAD, 0, 0xFF, 2, 0xFD, 0xFF, 0xFE, 0, 8, 4, 0, 0xC0], 0x804).split_off(4);
    dvd_auth::decrypt(&session, vector, &mut sector[0x11..0x661]);
    let word = |b: &[u8], at: usize| u32::from_be_bytes(b[at..at + 4].try_into().unwrap());
    assert_eq!(sector[0], 0xE1);
    assert_eq!((word(&sector, 4), word(&sector, 12)), (0x3_0000, 0x3_0020));
    assert_eq!(sector[0x460..0x470], [0xD1; 16]);
    assert!(sector[0x4DF..].starts_with(NOTE), "says who made it where Microsoft would sign");

    // What the hypervisor wants of the questions: four about the disc, one of
    // the first kind, and the last.
    assert_eq!(sector[0x300], 2);
    let table: Vec<[u8; 12]> = sector[0x304..].as_chunks().0[..sector[0x301] as usize].to_vec();
    let count = |kinds: &[u8]| table.iter().filter(|q| kinds.contains(&q[0])).count();
    assert_eq!((count(&[0x14, 0x15, 0x24, 0x25]), count(&[0xE0])), (4, 1));
    assert!((1..=21).contains(&table.len()) && count(&[1]) > 0);
    for q in table.iter().filter(|q| q[0] != 0xE0).chain(table.iter().filter(|q| q[0] == 0xE0)) {
        assert!(!s.dvd.unit.playing());
        let mut secret = [&[0, 1, 0, 0xE1, 3, q[1]], &q[4..8], &[0; 6]].concat();
        dvd_auth::encrypt(&session, vector, &mut secret);
        send(&mut s, &[&[0x3E, 0x20], &secret[..], &vector].concat());
        let page = receive(&mut s, [0x5A, 0, 0x3E, 0, 0, 0, 0, 0, 0x2A, 0, 0, 0], 0x2A).split_off(10);
        let mut answer = page[..16].to_vec();
        dvd_auth::decrypt(&session, page[16..32].try_into().unwrap(), &mut answer);
        let mut want = q[8..12].to_vec();
        if q[0] & 0x20 != 0 {
            want.reverse();
        }
        assert_eq!(answer[10..14], want);
    }
    assert!(s.dvd.unit.playing());

    // The hypervisor picks pieces of the disc through two tables of hashes.
    let place = word(&sector, 0x100);
    assert!(place >= 65 && place + 32 <= capacity(&mut s));
    let first = read(&mut s, place, 16);
    assert_eq!(sha1(&[&first]), sector[0x108..0x11C]);
    let le = |at: usize| u32::from_le_bytes(first[at..at + 4].try_into().unwrap());
    let (stride, skip, pieces, tables) = (le(4), le(0x10), le(0x14), le(0x1C));
    assert_eq!((pieces - 12, tables, word(&first, 0xC)), (1, 1, 0));
    let second = read(&mut s, place + skip * 16, 16);
    assert_eq!(sha1(&[&second])[..16], first[0x24..0x34]);
    for (i, hash) in second.as_chunks::<16>().0[..12].iter().enumerate() {
        let piece = read(&mut s, i as u32 * stride % pieces * 16, 16);
        assert_eq!(sha1(&[&piece])[..16], *hash);
    }
    // One read over the end of the image.
    let across = read(&mut s, 64, place as u8 - 64 + 1);
    assert_eq!((&across[..2048], &across[across.len() - 2048..]), (&image[64 * 2048..], &first[..2048]));
}

/// A game of `blocks` blocks in one piece, as the package a server sends.
fn game(blocks: usize) -> Vec<u8> {
    let data: Vec<u8> = (0..blocks * 0x1000).map(|i| (i / 0x1000 + i % 251) as u8).collect();
    let mut hashes = [0; 0x1000];
    for (h, b) in hashes.chunks_mut(20).zip(data.chunks(0x1000)) {
        h.copy_from_slice(&sha1(&[b]));
    }
    let mut top = [0; 0x1000];
    top[..20].copy_from_slice(&sha1(&[&hashes]));
    let mut h = vec![0; 0x2000];
    h[..4].copy_from_slice(b"LIVE");
    for (at, v) in [(0x340, 0x2000u32), (0x344, 0x7000), (0x360, 0x1234_5678), (0x39D, 1), (0x3A5, (blocks as u32 + 2) << 12), (0x3A9, 1)] {
        h[at..at + 4].copy_from_slice(&v.to_be_bytes());
    }
    h[0x37D..0x391].copy_from_slice(&sha1(&[&top]));
    let id = sha1(&[&h[0x344..]]);
    h[0x32C..0x340].copy_from_slice(&id);
    [&h[..], &top, &hashes, &data].concat()
}

/// Packed as several streams, as the servers do.
fn pack(game: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in game.chunks(0x3456) {
        let mut z = flate2::write::ZlibEncoder::new(&mut out, flate2::Compression::fast());
        z.write_all(part).unwrap();
        z.finish().unwrap();
    }
    out
}

fn find(whole: &[u8], part: &[u8]) -> Option<usize> {
    whole.windows(part.len()).position(|w| w == part)
}

#[test]
fn a_game_is_installed_whole_or_not_at_all() {
    let (img, xcp) = (Temp::new("install"), Temp::new("game"));
    DiskImage::create(&img.0, 8_000_000_000 / 512).unwrap();
    let mut d = DiskImage::open(&img.0, false).unwrap();
    fatx::format(&mut d).unwrap();
    let start = STORAGE / 512;
    let table = ((d.sectors - start) / 32 * 4).next_multiple_of(4096) / 512;
    let root = start + 8 + table;
    let (mut first, mut empty) = (vec![0; 512], vec![0; 0x4000]);
    d.read(start + 8, &mut first).unwrap();
    d.read(root, &mut empty).unwrap();

    let good = game(9);
    let mut bad = good.clone();
    *bad.last_mut().unwrap() ^= 1;
    let mut install = |g: &[u8]| {
        std::fs::write(&xcp.0, pack(g)).unwrap();
        let r = Package::open(&xcp.0).unwrap().install(&mut d, |_, _| ());
        let (mut fat, mut data) = (vec![0; 512], vec![0; 16 * 0x4000]);
        d.read(start + 8, &mut fat).unwrap();
        d.read(root, &mut data).unwrap();
        (r, fat, data)
    };
    let (r, fat, data) = install(&bad);
    assert_eq!(r.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(fat, first);
    assert!(data[..0x4000] == empty);

    let (r, fat, data) = install(&good);
    r.unwrap();
    let piece = find(&data, &good[0x2000..]).expect("the piece in one run");
    let entry = find(&data, b"\x08\0Data0000").unwrap();
    let cluster = u32::from_be_bytes(data[entry + 44..entry + 48].try_into().unwrap());
    assert_eq!((cluster as usize - 1) * 0x4000, piece);
    assert_eq!(data[entry + 48..entry + 52], 0xB000u32.to_be_bytes());
    let chain: Vec<u32> = fat[cluster as usize * 4..][..12].chunks(4).map(|e| u32::from_be_bytes(e.try_into().unwrap())).collect();
    assert_eq!(chain, [cluster + 1, cluster + 2, 0xFFFF_FFFF]);
    assert!(find(&data, &good[..0x2000]).is_some());
    for name in ["Content", "0000000000000000", "12345678", "00007000"] {
        assert!(find(&data, &[&[name.len() as u8, 0x10], name.as_bytes()].concat()).is_some(), "{name}");
    }

    assert_eq!(install(&good).0.unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
}

/// Every byte a format leaves on a drive of 20 GB, as the console leaves it
/// apart from the volume's number and the dates.
#[test]
fn a_format_is_the_one_the_console_makes() {
    let img = Temp::new("format");
    DiskImage::create(&img.0, 20_000_000_000 / 512).unwrap();
    let mut d = DiskImage::open(&img.0, false).unwrap();
    // Left over from before.
    d.write((STORAGE + 0x2000) / 512, &[0xAA; 512]).unwrap();
    assert!(!fatx::formatted(&mut d).unwrap());
    fatx::format(&mut d).unwrap();
    assert!(fatx::formatted(&mut d).unwrap());
    let mut page = |at: u64| {
        let mut p = vec![0; 0x1000];
        d.read(at / 512, &mut p).unwrap();
        p
    };
    let header = page(STORAGE);
    assert_eq!((&header[..4], &header[8..18]), (&b"XTAF"[..], &[0, 0, 0, 0x20, 0, 0, 0, 1, 0, 0][..]));
    assert!(header[18..].iter().all(|&b| b == 0xFF));
    let table = page(STORAGE + 0x1000);
    assert_eq!(table[..12], [0xFF, 0xFF, 0xFF, 0xF8, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
    assert!(table[12..].iter().chain(&page(STORAGE + 0x2000)).all(|&b| b == 0));
    let root = page(0x1_3122_9000);
    assert_eq!(root[..10], *b"\x08\0name.txt");
    assert!(root[10..44].iter().chain(&root[64..]).all(|&b| b == 0xFF));
    assert_eq!(root[44..52], [0, 0, 0, 2, 0, 0, 0, 0x16]);
    assert_eq!(page(0x1_3122_D000)[..0x16], *b"\xFE\xFF\0H\0a\0r\0d\0 \0D\0r\0i\0v\0e");
}

#[test]
fn a_drive_that_cannot_be_read_is_not_a_blank_one() {
    let (img, larger) = (Temp::new("unreadable"), Temp::new("unreadable-larger"));
    DiskImage::create(&img.0, 8_000_000_000 / 512).unwrap();
    let mut d = DiskImage::open(&img.0, false).unwrap();
    fatx::format(&mut d).unwrap();
    let mut to = d.successor(&larger.0, 9_000_000_000 / 512).unwrap();
    std::fs::OpenOptions::new().write(true).open(&img.0).unwrap().set_len(STORAGE).unwrap();
    assert!(fatx::formatted(&mut d).is_err());
    assert!(fatx::grow(&mut d, &mut to, |_, _| ()).is_err());
}

#[test]
fn a_drive_that_ends_before_its_storage_is_a_blank_one() {
    let img = Temp::new("too-small");
    DiskImage::create(&img.0, 1 << 11).unwrap();
    let mut d = DiskImage::open(&img.0, false).unwrap();
    assert!(!fatx::formatted(&mut d).unwrap());
    assert!(fatx::format(&mut d).unwrap_err().to_string().contains("too small"));
}

/// The table has one entry more than the drive has clusters (observed), which
/// can take a page of its own.
#[test]
fn a_drives_table_has_room_for_one_entry_more_than_its_clusters() {
    const CLUSTERS: u64 = 0x1_0000;
    let img = Temp::new("table");
    DiskImage::create(&img.0, (STORAGE + CLUSTERS * 0x4000) / 512).unwrap();
    let mut d = DiskImage::open(&img.0, false).unwrap();
    fatx::format(&mut d).unwrap();
    let mut root = [0; 512];
    d.read((STORAGE + 0x1000 + 4 * CLUSTERS + 0x1000) / 512, &mut root).unwrap();
    assert_eq!(root[..10], *b"\x08\0name.txt");
}

#[test]
fn files_come_back_from_a_drive_as_they_went_in() {
    let img = Temp::new("copy");
    DiskImage::create(&img.0, 8_000_000_000 / 512).unwrap();
    let mut d = DiskImage::open(&img.0, false).unwrap();
    fatx::format(&mut d).unwrap();
    let content = |n: usize| (0..n).map(|i| (i / 0x4000 * 7 + i % 253) as u8).collect::<Vec<u8>>();
    let mut v = Volume::open(&mut d).unwrap();
    let before = v.free_bytes();
    // More names than one cluster has room for, so the directory's second
    // cluster comes between those of files.
    let dir = v.make_directory(&["Content", "Many"], &fatx::SOME_DAY).unwrap();
    for n in 0..300 {
        v.add_file(dir, &format!("file {n}"), &content(n), &fatx::SOME_DAY).unwrap();
    }
    v.add_file(dir, "large", &content(3_000_001), &fatx::SOME_DAY).unwrap();
    v.commit().unwrap();

    let mut v = Volume::open(&mut d).unwrap();
    assert_eq!(before - v.free_bytes(), (300 + 184 + 1 + 2) * 0x4000);
    assert!(v.free_bytes() < v.bytes());
    let mut names = Vec::new();
    let mut list = v.root().unwrap();
    for name in ["Content", "Many"] {
        let at = list.iter().find(|i| i.name == name).unwrap().clone();
        assert!(at.directory);
        list = v.list(&at).unwrap();
    }
    for i in &list {
        let mut out = Vec::new();
        let mut told = 0;
        v.copy(i, u32::MAX, &mut out, |n| told += n).unwrap();
        assert!(out == content(i.size as usize), "{}", i.name);
        assert_eq!(told, out.len());
        names.push(i.name.as_str());
    }
    assert_eq!((names.len(), names[299], names[300]), (301, "file 299", "large"));
}

/// Sectors in a cluster of the FAT32 volume below, where its table and its
/// clusters are, and what its files take.
const FAT32_CLUSTER: u64 = 32;
const FAT32_TABLE: u64 = 32;
const FAT32_DATA: u64 = FAT32_TABLE + 4096;
const TABLE_FILE: (u32, u32) = (4, 0x54000);
const DATA_FILES: [(u32, u32); 2] = [(100, 0x4000_0000), (100 + 0x1_0000, 0x1000_0000)];

fn fat32_entry(name: &str, folder: bool, (first, bytes): (u32, u32)) -> [u8; 64] {
    let mut e = [0xFF; 64];
    e[0] = 0x41;
    (e[11], e[12], e[13]) = (0x0F, 0, 0);
    e[26..28].fill(0);
    let places = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
    for (at, c) in places.into_iter().zip(name.encode_utf16().chain([0])) {
        e[at..at + 2].copy_from_slice(&c.to_le_bytes());
    }
    e[32..].fill(0);
    e[32..43].copy_from_slice(b"SHORT~1    ");
    e[43] = if folder { 0x10 } else { 0x20 };
    let [a, b, c, d] = first.to_le_bytes();
    (e[58], e[59], e[52], e[53]) = (a, b, c, d);
    e[60..].copy_from_slice(&if folder { 0 } else { bytes }.to_le_bytes());
    e
}

fn fat32_link(d: &mut DiskImage, cluster: u32, to: u32) {
    let (sector, at) = (FAT32_TABLE + cluster as u64 / 128, cluster as usize % 128 * 4);
    let mut s = [0; 512];
    d.read(sector, &mut s).unwrap();
    s[at..at + 4].copy_from_slice(&to.to_le_bytes());
    d.write(sector, &s).unwrap();
}

/// A USB drive laid out as the console does it, without what it signs.
fn usb_drive(img: &Temp) -> DiskImage {
    DiskImage::create_usb(&img.0, 8_000_000_000 / 512).unwrap();
    let mut d = DiskImage::open(&img.0, false).unwrap();
    let at = |cluster: u32| FAT32_DATA + (cluster as u64 - 2) * FAT32_CLUSTER;
    let mut boot = [0; 512];
    (boot[12], boot[13], boot[14], boot[16]) = (2, FAT32_CLUSTER as u8, FAT32_TABLE as u8, 1);
    boot[36..40].copy_from_slice(&4096u32.to_le_bytes());
    boot[44] = 2;
    boot[82..90].copy_from_slice(b"FAT32   ");
    boot[510..].copy_from_slice(&[0x55, 0xAA]);
    d.write(0, &boot).unwrap();
    let mut folder = [0; 512];
    folder[..64].copy_from_slice(&fat32_entry("Xbox360", true, (3, 0)));
    d.write(at(2), &folder).unwrap();
    let mut files = [0; 512];
    for (i, (name, file)) in [("Data0001", TABLE_FILE), ("Data0002", DATA_FILES[0]), ("Data0003", DATA_FILES[1])].into_iter().enumerate() {
        files[64 * i..][..64].copy_from_slice(&fat32_entry(name, false, file));
        let (first, count) = (file.0, file.1.div_ceil(512 * FAT32_CLUSTER as u32));
        let mut links = vec![0; ((first % 128 + count) as usize * 4).next_multiple_of(512)];
        d.read(FAT32_TABLE + first as u64 / 128, &mut links).unwrap();
        for n in 0..count {
            let to = if n + 1 == count { 0x0FFF_FFFF } else { first + n + 1 };
            links[(first % 128 + n) as usize * 4..][..4].copy_from_slice(&to.to_le_bytes());
        }
        d.write(FAT32_TABLE + first as u64 / 128, &links).unwrap();
    }
    d.write(at(3), &files).unwrap();
    for folder in [2, 3] {
        fat32_link(&mut d, folder, 0x0FFF_FFFF);
    }

    let mut header = [0xFF; 512];
    header[..18].copy_from_slice(b"XTAF\0\0\0\x01\0\0\0\x20\0\0\0\x01\0\0");
    d.write(at(TABLE_FILE.0), &header).unwrap();
    let mut table = [0; 512];
    table[..8].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xF8, 0xFF, 0xFF, 0xFF, 0xFF]);
    d.write(at(TABLE_FILE.0) + 8, &table).unwrap();
    d.write(at(DATA_FILES[0].0), &[0xFF; 0x4000]).unwrap();
    d
}

#[test]
fn files_go_on_a_usb_drive_that_the_console_has_formatted() {
    let img = Temp::new("usb");
    let mut d = usb_drive(&img);
    let mut v = Volume::open(&mut d).unwrap();
    assert_eq!(v.bytes(), 0x5000_0000);
    assert_eq!(v.free_bytes(), 0x5000_0000 - 0x4000);
    v.add_file(1, "hello", &[7; 0x5000], &fatx::SOME_DAY).unwrap();
    v.commit().unwrap();
    let mut v = Volume::open(&mut d).unwrap();
    let root = v.root().unwrap();
    let mut out = Vec::new();
    v.copy(&root[0], u32::MAX, &mut out, |_| ()).unwrap();
    assert!(out == [7; 0x5000]);
}

#[test]
fn a_usb_drive_that_is_blank_or_damaged_is_told_apart() {
    let img = Temp::new("usb-blank");
    DiskImage::create_usb(&img.0, 8_000_000_000 / 512).unwrap();
    let mut d = DiskImage::open(&img.0, false).unwrap();
    assert!(!fatx::formatted(&mut d).unwrap());
    assert!(fatx::format(&mut d).is_err(), "the console signs it");

    let ends = 0x0FFF_FFFF;
    let damages = [
        ("a file in pieces", DATA_FILES[0].0 + 9, 5),
        ("a file that is cut short", DATA_FILES[1].0 + 9, ends),
        ("a link to nowhere", TABLE_FILE.0, 0x0EEE_EEEE),
        ("a folder that goes on in nothing", 3, 1),
    ];
    for (n, (what, cluster, to)) in damages.into_iter().enumerate() {
        let img = Temp::new(&format!("usb-damaged-{n}"));
        let mut d = usb_drive(&img);
        if cluster == 3 {
            // Full, so that the folder's next cluster matters.
            d.write(FAT32_DATA + FAT32_CLUSTER, &[0xE5; 0x4000]).unwrap();
        }
        fat32_link(&mut d, cluster, to);
        assert!(fatx::formatted(&mut d).is_err(), "{what}");
    }
}
