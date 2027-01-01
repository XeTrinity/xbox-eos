//! System updates on a console with a NAND dump: made-up consoles with loaders that
//! hold nothing but what tells one update from another.

use std::path::{Path, PathBuf};

use xe_boot::options::{self, Change};
use xe_boot::{BootConfig, about::About, flash, prepare};
use xe_machine::smc::{TX_DATA, TX_STATUS};
use xe_machine::{Soc, Stop};
use xe_nand::files::BLOCK;
use xe_nand::image::{NandImage, PAGE, SPARE, SpareLayout, fix_edc};
use xe_nand::{Keys, boot};

const ONEBL: [u8; 16] = [0x22; 16];
const SLOTS: [usize; 2] = [0x1_0000, 0x2_0000];

fn loader(name: &[u8; 2], build: u16, count: u8, encrypted: usize) -> Vec<u8> {
    const ENTRY: usize = 0x300;
    let mut l = vec![0; 0x400];
    l[..2].copy_from_slice(name);
    l[2..4].copy_from_slice(&build.to_be_bytes());
    l[8..12].copy_from_slice(&(ENTRY as u32).to_be_bytes());
    l[12..16].copy_from_slice(&0x400u32.to_be_bytes());
    // `li r3,0` passes for code.
    l[ENTRY..0x3B0].as_chunks_mut().0.fill(0x3860_0000u32.to_be_bytes());
    l[boot::CF_UPDATE_COUNT] = count;
    xe_crypto::rc4(&boot::derive(&ONEBL, &[0; 16], None), &mut l[encrypted..]);
    l
}

fn install(flash: &mut [u8], slot: usize, dashboard: u16, count: u8) {
    flash[SLOTS[slot]..][..0x400].copy_from_slice(&loader(b"CF", dashboard, count, 0x30));
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("xeos-updates-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The list of files, which calls one block free: settings are in such.
const LIST: usize = 14 * BLOCK;
const SETTINGS: usize = 12 * BLOCK;

/// One of a copy of the settings. Of several copies that with the highest sequence
/// counts, and then the last.
fn settings_page(spare: &mut [u8; SPARE], page: &[u8; PAGE], sequence: u8) {
    (spare[2], spare[0xC]) = (sequence, 0x31);
    fix_edc(page, spare);
}

/// A console with its first update, 1000.
fn console(dir: &Path, name: &str, cpu: [u8; 16]) -> BootConfig {
    let mut flash = vec![0; 16 * BLOCK];
    flash[..2].copy_from_slice(&[0xFF, 0x4F]);
    let mut put = |at: usize, v: u32| flash[at..at + 4].copy_from_slice(&v.to_be_bytes());
    put(0x8, 0x8000);
    put(0xC, SLOTS[0] as u32);
    put(0x60, 0x4000);
    put(0x68, 2 << 16);
    put(0x6C, 0x4000);
    put(0x70, 0x1_0000);
    flash[0x8000..0x8400].copy_from_slice(&loader(b"CB", 9188, 0, 0x20));
    install(&mut flash, 0, 1000, 1);
    flash[0x4000..0x8000].copy_from_slice(&xe_nand::kv::encrypt(&[0; 0x4000], &cpu));
    for block in 0..16 {
        let next: u16 = if block == SETTINGS / BLOCK { 0x1FFE } else { 0x1FFB };
        flash[LIST + 2 * block..][..2].copy_from_slice(&next.to_be_bytes());
    }
    let spare = Some(vec![[0; SPARE]; flash.len() / PAGE]);
    let mut image = NandImage { data: flash.clone(), spare, layout: Some(SpareLayout::SmallBlock), raw_len: 0 };
    flash.chunks(BLOCK).enumerate().for_each(|(i, block)| image.write_block(i, block));
    let mut raw = Vec::new();
    for (i, page) in flash.as_chunks::<PAGE>().0.iter().enumerate() {
        if i * PAGE / BLOCK == LIST / BLOCK {
            image.spare.as_mut().unwrap()[i][0xC] = 0x30;
            image.write_page(i, page);
        }
        if i * PAGE / BLOCK == SETTINGS / BLOCK {
            settings_page(&mut image.spare.as_mut().unwrap()[i], page, 1);
        }
        raw.extend(page);
        raw.extend(image.spare.as_ref().unwrap()[i]);
    }
    let home = dir.join(name);
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("nand.bin"), raw).unwrap();
    give_keys(&home, cpu, ONEBL);
    BootConfig { settings: Some(dir.join("settings.bin")), ..BootConfig::in_folder(&home) }
}

fn give_keys(home: &Path, cpu: [u8; 16], onebl: [u8; 16]) {
    std::fs::write(home.join("keys.toml"), Keys { cpu: Some(cpu), onebl: Some(onebl), ..Keys::default() }.write()).unwrap();
}

/// What the console has done to its flash, as it counts.
fn write(soc: &mut Soc, at: usize, value: u8) {
    soc.nand[at] = value;
    soc.nand_changed.insert((at / PAGE) as u32);
}

fn dashboard(cfg: &BootConfig) -> Option<u16> {
    let dashboard = About::of_files(cfg).unwrap().dashboard;
    let used = prepare(&BootConfig { hdd_scratch: true, ..cfg.clone() }).unwrap().used;
    assert_eq!(used.dashboard, dashboard, "the warnings about drives go by this one");
    dashboard
}

/// Have the console do something to its flash, then turn it off.
fn run(cfg: &BootConfig, state: Option<&Path>, work: impl FnOnce(&mut Soc)) {
    let mut console = prepare(cfg).unwrap().machine;
    if let Some(state) = state {
        console.load_file(state).unwrap();
    }
    work(&mut console.soc);
    console.soc.nand_changed.insert((SLOTS[0] / PAGE) as u32);
    ask_for_off(&mut console.soc);
    assert!(matches!(console.run(1000, &[]), Stop::Power(_)));
}

/// Have a console's program ask for the power to go off.
fn ask_for_off(soc: &mut Soc) {
    let smc = &mut soc.smc;
    smc.write32(TX_STATUS, 4);
    smc.write32(TX_DATA, 0x8201_0000);
    smc.write32(TX_STATUS, 0);
    smc.tick(smc.next_event().unwrap());
}

#[test]
fn a_half_written_update_is_not_kept() {
    let dir = folder("half");
    let cfg = console(&dir, "a", [1; 16]);
    const UPDATE: u32 = 1600;
    let write = |off: bool, saved: Option<&Path>| {
        let mut console = prepare(&cfg).unwrap().machine;
        install(&mut console.soc.nand, 1, 2000, 2);
        console.soc.nand_changed.extend(0..UPDATE);
        console.run(1, &[]);
        if let Some(file) = saved {
            console.save_file(file).unwrap();
        }
        // Longer than a console waits between two settings.
        console.cpus[0].tb += 2 * 50_000_000;
        console.run(1, &[]);
        if off {
            ask_for_off(&mut console.soc);
            assert!(matches!(console.run(1000, &[]), Stop::Power(_)));
        }
    };
    let state = dir.join("state");
    write(false, Some(&state));
    assert_eq!(dashboard(&cfg), Some(1000));
    // Nor by way of a state from the middle of it.
    prepare(&cfg).unwrap().machine.load_file(&state).unwrap();
    assert_eq!(dashboard(&cfg), Some(1000));
    write(true, None);
    assert_eq!(dashboard(&cfg), Some(2000));
    std::fs::remove_dir_all(dir).unwrap();
}

/// The window lets a console run for a moment at a time.
#[test]
fn an_update_is_kept_if_the_console_goes_off_just_as_its_time_is_up() {
    let dir = folder("moment");
    let cfg = console(&dir, "a", [1; 16]);
    let mut console = prepare(&cfg).unwrap().machine;
    install(&mut console.soc.nand, 1, 2000, 2);
    console.soc.nand_changed.insert((SLOTS[1] / PAGE) as u32);
    ask_for_off(&mut console.soc);
    console.until = console.ticks;
    assert!(matches!(console.run(1000, &[]), Stop::Limit));
    drop(console);
    assert_eq!(dashboard(&cfg), Some(2000));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_window_closed_at_once_keeps_settings_but_no_part_of_an_update() {
    let dir = folder("closed");
    let cfg = console(&dir, "a", [1; 16]);
    let now = |at: usize| prepare(&cfg).unwrap().machine.soc.nand[at];
    for (part, what) in [(0x8000, "loader"), (SLOTS[1], "update slot"), (LIST + 0x3000, "list of files")] {
        let was = now(part);
        write(&mut prepare(&cfg).unwrap().machine.soc, part, was ^ 0xFF);
        assert_eq!(now(part), was, "{what}");
    }
    write(&mut prepare(&cfg).unwrap().machine.soc, SETTINGS, 7);
    assert_eq!(now(SETTINGS), 7);
    std::fs::remove_dir_all(dir).unwrap();
}

/// As when the user turns the console off and on: the old one is still there when the
/// new one is made.
#[test]
fn a_console_takes_over_from_the_one_before() {
    let dir = folder("reset");
    let cfg = console(&dir, "a", [1; 16]);
    let mut old = prepare(&cfg).unwrap().machine;
    write(&mut old.soc, SETTINGS, 7);
    old.leave();
    let mut new = prepare(&cfg).unwrap().machine;
    assert_eq!(new.soc.nand[SETTINGS], 7);
    write(&mut new.soc, SETTINGS, 8);
    new.leave();
    drop(old);
    assert_eq!(prepare(&cfg).unwrap().machine.soc.nand[SETTINGS], 8);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_wrong_key_does_not_cost_the_user_what_is_kept() {
    let dir = folder("key");
    let cfg = console(&dir, "a", [1; 16]);
    run(&cfg, None, |soc| install(&mut soc.nand, 1, 2000, 2));
    let home = cfg.keys.parent().unwrap();
    give_keys(home, [1; 16], [0x23; 16]);
    assert!(prepare(&cfg).err().unwrap().contains("onebl_key"));
    std::fs::write(&cfg.keys, format!("cpu_key = \"{}\"\n", "01".repeat(16))).unwrap();
    assert!(prepare(&cfg).err().unwrap().contains("onebl_key"));
    give_keys(home, [1; 16], ONEBL);
    assert_eq!(dashboard(&cfg), Some(2000));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_cpu_key_that_opens_the_backup_is_used() {
    let dir = folder("which");
    let cfg = console(&dir, "a", [1; 16]);
    let listing = |cpu: u8| {
        let rows = xe_machine::fuses::make(&[cpu; 16], 1, 0);
        std::fs::write(&cfg.fuses, rows.iter().enumerate().map(|(i, r)| format!("fuseset {i:02}: {r:016X}\n")).collect::<String>())
            .unwrap();
    };
    for (keys, fuses) in [(1, 5), (5, 1), (1, 1)] {
        give_keys(cfg.keys.parent().unwrap(), [keys; 16], ONEBL);
        listing(fuses);
        let rows = prepare(&cfg).unwrap().machine.soc.fuses;
        assert!(xe_machine::fuses::cpu_key(&rows) == [1; 16], "{keys} in the keys, {fuses} in the listing");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

fn burned(cfg: &BootConfig) -> u32 {
    prepare(cfg).unwrap().machine.soc.fuses[7].count_ones() / 4
}

#[test]
fn an_update_lasts_until_the_user_goes_back() {
    let dir = folder("lasts");
    let cfg = console(&dir, "a", [1; 16]);
    let dump = std::fs::read(&cfg.nand).unwrap();
    assert_eq!((dashboard(&cfg), burned(&cfg)), (Some(1000), 1));
    run(&cfg, None, |soc| install(&mut soc.nand, 1, 2000, 2));
    assert_eq!((dashboard(&cfg), burned(&cfg)), (Some(2000), 2));
    run(&cfg, None, |soc| install(&mut soc.nand, 0, 3000, 3));
    assert_eq!((dashboard(&cfg), burned(&cfg)), (Some(3000), 3));
    assert!(std::fs::read(&cfg.nand).unwrap() == dump);

    let scratch = BootConfig { hdd_scratch: true, ..cfg.clone() };
    run(&scratch, None, |soc| install(&mut soc.nand, 1, 4000, 4));
    assert_eq!(dashboard(&cfg), Some(3000));

    flash::forget(&cfg).unwrap();
    assert_eq!((dashboard(&cfg), burned(&cfg)), (Some(1000), 1));
    std::fs::remove_dir_all(dir).unwrap();
}

const GERMAN: u8 = 3;
/// Where the settings have the language's last byte.
const LANGUAGE: usize = 0x2F;

#[test]
fn a_setting_changed_while_the_console_is_off_keeps_its_update() {
    let dir = folder("off");
    let cfg = console(&dir, "a", [1; 16]);
    run(&cfg, None, |soc| install(&mut soc.nand, 1, 2000, 2));
    options::change(&cfg, &Change { language: Some(GERMAN), ..Default::default() }).unwrap();
    assert_eq!((dashboard(&cfg), burned(&cfg)), (Some(2000), 2));
    assert_eq!(options::read(&cfg).unwrap().language, Some(GERMAN));

    flash::forget(&cfg).unwrap();
    assert_eq!((dashboard(&cfg), options::read(&cfg).unwrap().language), (Some(1000), None));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_setting_changed_after_an_update_goes_into_the_settings_it_left() {
    const COUNTRY: usize = 0x40;
    const JAPAN: u8 = 53;
    let dir = folder("after");
    let cfg = console(&dir, "a", [1; 16]);
    options::change(&cfg, &Change { language: Some(1), ..Default::default() }).unwrap();
    // The newest copy moves from the end of the block to its start.
    run(&cfg, None, |soc| {
        install(&mut soc.nand, 1, 2000, 2);
        soc.nand[SETTINGS + COUNTRY] = JAPAN;
        for (i, page) in soc.nand[SETTINGS..][..0x800].as_chunks().0.iter().enumerate() {
            settings_page(&mut soc.nand_spare[SETTINGS / PAGE + i], page, 2);
        }
    });
    options::change(&cfg, &Change { language: Some(GERMAN), ..Default::default() }).unwrap();
    let now = options::read(&cfg).unwrap();
    assert_eq!((now.language, now.country, dashboard(&cfg)), (Some(GERMAN), Some(JAPAN), Some(2000)));
    let flash = prepare(&cfg).unwrap().machine.soc.nand.clone();
    let old = SETTINGS + BLOCK - 0x800;
    assert_eq!([SETTINGS, old].map(|at| flash[at + LANGUAGE]), [GERMAN, 1]);
    std::fs::remove_dir_all(dir).unwrap();
}

/// What is in the file has to stay as it is then.
#[test]
fn settings_that_cannot_be_read_are_not_changed() {
    let dir = folder("unreadable");
    let cfg = console(&dir, "a", [1; 16]);
    run(&cfg, None, |soc| install(&mut soc.nand, 1, 2000, 2));
    let file = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).find(|p| p.is_file()).unwrap();
    let good = std::fs::read(&file).unwrap();
    let change = || options::change(&cfg, &Change { language: Some(GERMAN), ..Default::default() });

    give_keys(cfg.keys.parent().unwrap(), [1; 16], [0x23; 16]);
    assert!(change().unwrap_err().contains("keys"));
    assert!(std::fs::read(&file).unwrap() == good);
    give_keys(cfg.keys.parent().unwrap(), [1; 16], ONEBL);
    std::fs::write(&file, b"damaged").unwrap();
    assert!(change().unwrap_err().contains("damaged"));
    assert_eq!(std::fs::read(&file).unwrap(), b"damaged");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_saved_state_brings_the_flash_it_was_saved_with() {
    let dir = folder("states");
    let (cfg, other) = (console(&dir, "a", [1; 16]), console(&dir, "b", [2; 16]));
    let state = |name: &str| dir.join(name);
    let save = |cfg: &BootConfig, name: &str| prepare(cfg).unwrap().machine.save_file(&state(name)).unwrap();
    save(&cfg, "before");
    save(&other, "other");
    run(&cfg, None, |soc| install(&mut soc.nand, 1, 2000, 2));
    save(&cfg, "after");

    // Whole or not at all: never the fuses of one with the flash of the other.
    run(&cfg, Some(&state("before")), |soc| {
        assert_eq!(soc.fuses[7].count_ones() / 4, 1);
        soc.nand[0x3_0000] = 1;
    });
    assert_eq!((dashboard(&cfg), burned(&cfg)), (Some(1000), 1));
    run(&cfg, Some(&state("after")), |soc| soc.nand[0x3_0000] = 1);
    assert_eq!((dashboard(&cfg), burned(&cfg)), (Some(2000), 2));

    // Another console's flash would not start with this one's key.
    run(&cfg, Some(&state("other")), |soc| install(&mut soc.nand, 1, 5000, 5));
    assert_eq!([dashboard(&cfg), dashboard(&other)], [Some(2000), Some(1000)]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_console_whose_kept_flash_does_not_start_is_the_one_in_the_dump() {
    let dir = folder("bad");
    let cfg = console(&dir, "a", [1; 16]);
    let files = |aside: bool| {
        let files = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path());
        files.filter(|p| p.is_file() && p.to_string_lossy().contains("-old-") == aside).collect::<Vec<_>>()
    };
    let kept = || files(false);
    // Written whole, but with nothing in it that starts.
    for (times, byte) in [0xFF, 0xFE].into_iter().enumerate() {
        run(&cfg, None, |soc| soc.nand[0x8000..0x8400].fill(byte));
        assert_eq!(dashboard(&cfg), Some(1000));
        assert_eq!(prepare(&cfg).unwrap().warnings.len(), 1);
        assert_eq!((kept().len(), files(true).len()), (0, times + 1), "each is put aside");
        assert!(prepare(&cfg).unwrap().warnings.is_empty());
    }

    run(&cfg, None, |soc| install(&mut soc.nand, 1, 2000, 2));
    let file = kept().remove(0);
    let half = std::fs::read(&file).unwrap();
    std::fs::write(&file, &half[..half.len() / 2]).unwrap();
    assert_eq!(dashboard(&cfg), Some(1000));
    assert_eq!(prepare(&cfg).unwrap().warnings.len(), 1);
    let scratch = BootConfig { settings: None, ..cfg.clone() };
    let [now, dump] = [&cfg, &scratch].map(|c| prepare(c).unwrap().machine.soc.nand.clone());
    assert!(now == dump);
    std::fs::remove_dir_all(dir).unwrap();
}
