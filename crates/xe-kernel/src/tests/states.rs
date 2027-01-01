//! Saved states, of programs that are in the middle of something.

use std::path::PathBuf;

use super::*;
use crate::files::How;
use xe_machine::disc::{BLOCK, Disc};
use xe_machine::disc_volume::MAGIC;
use xe_machine::{Machine, fatx, soc::Soc};

const PENDING: u32 = status::PENDING;
const READS: u32 = 0x8010_0000;
const WRITES: u32 = 0x4010_0000;
const WAIT_QUIETLY: u32 = 0x20;
/// Half a millisecond, and what times count in.
const SHORT: i32 = -5000;

/// What a console has that is not in its states.
struct Files(PathBuf);

impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Files {
    fn new(test: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("xe-kernel-states-{test}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let files = Files(folder);
        files.drive("drive.img");
        files
    }

    fn drive(&self, name: &str) {
        let path = self.0.join(name);
        DiskImage::create(&path, 8_000_000_000 / 512).unwrap();
        fatx::format(&mut DiskImage::open(&path, false).unwrap()).unwrap();
    }

    /// A console that has only just been turned on.
    fn console(&self) -> Kernel {
        let mut update = Update { version: 0x2044_9700, ..Update::default() };
        update.flash.insert("text.bin".into(), text());
        let mut k = Kernel::new(update, 0).unwrap();
        k.machine.soc.hdd.unit.image = Some(DiskImage::open(&self.0.join("drive.img"), true).unwrap());
        k
    }

    /// A USB drive with an empty volume that a console finds as `Mass0`.
    fn usb(&self) -> PathBuf {
        let path = self.0.join("usb.img");
        DiskImage::create_usb(&path, 8_000_000_000 / SECTOR as u64).unwrap();
        let mut disk = DiskImage::open(&path, false).unwrap();
        // Clusters of 32 sectors, the first of which has the directory and is the last
        // of its file.
        let start = [&b"XTAF"[..], &[0; 4], &32u32.to_be_bytes(), &1u32.to_be_bytes()].concat();
        for (at, bytes) in [(0, &start[..]), (8, &[0xFF; 8])] {
            disk.write(at, &[bytes, &vec![0; SECTOR - bytes.len()]].concat()).unwrap();
        }
        path
    }

    fn disc(&self, name: &str, byte: u8) -> Disc {
        let path = self.0.join(name);
        std::fs::write(&path, vec![byte; 4 * BLOCK]).unwrap();
        Disc::open(&path).unwrap()
    }

    /// Like discs of games, these are the same up to where the game is.
    fn game(&self, date: u64) -> Disc {
        const START: usize = 0x208_0000 + 32 * BLOCK;
        let path = self.0.join(format!("{date}.iso"));
        let volume = [&MAGIC[..], &[0; 8], &date.to_le_bytes()].concat();
        let mut image = vec![0; START + BLOCK];
        image[START..START + volume.len()].copy_from_slice(&volume);
        std::fs::write(&path, image).unwrap();
        Disc::open(&path).unwrap()
    }

    /// A disc whose only file is a game for the regions `allowed`.
    fn for_regions(&self, allowed: u32) -> Disc {
        const NAME: &[u8] = b"default.xex";
        let program = crate::modules::tests::title(0x8800_0000, allowed);
        let numbers = |of: &[u32]| of.iter().flat_map(|n| n.to_le_bytes()).collect::<Vec<_>>();
        // The volume, then its root folder, then the program.
        let volume = [&MAGIC[..], &numbers(&[33, BLOCK as u32, 1, 0])].concat();
        let entry = [&[0; 4], &numbers(&[34, program.len() as u32])[..], &[0x80, NAME.len() as u8], NAME].concat();
        let mut image = vec![0; 34 * BLOCK];
        image[32 * BLOCK..][..volume.len()].copy_from_slice(&volume);
        image[33 * BLOCK..].fill(0xFF);
        image[33 * BLOCK..][..entry.len()].copy_from_slice(&entry);
        image.extend(&program);
        image.resize(image.len().next_multiple_of(BLOCK), 0);
        // Each disc has another id.
        image[..4].copy_from_slice(&allowed.to_be_bytes());
        let path = self.0.join(format!("{allowed:x}.iso"));
        std::fs::write(&path, image).unwrap();
        Disc::open(&path).unwrap()
    }
}

/// The dashboard asks for the region when it offers to install a disc, so that
/// has to be right before the game starts.
#[test]
fn a_console_free_of_regions_goes_to_that_of_the_disc() {
    const AMERICA: u32 = 0xFF;
    const PAL: u32 = 0xFE_0000;
    const JAPANESE: u32 = 0x100;
    const CHINA: u32 = 0x200;
    const EVERY: u32 = !0;
    let files = Files::new("regions");
    let mut k = files.console();
    k.set_regions(&[Region::NORTH_AMERICA, EUROPE, JAPAN]);
    let insert = |k: &mut Kernel, allowed| {
        k.machine.soc.dvd.unit.disc = None;
        assert!(k.disc().is_err());
        k.machine.soc.dvd.unit.disc = Some(files.for_regions(allowed));
        k.disc().unwrap();
        k.r16(0x8E03_8602)
    };
    assert_eq!(insert(&mut k, JAPANESE), Region::NORTH_AMERICA.games, "the first setup is not in the language of a disc");
    k.use_settings([((3, 0xC), vec![0, 0, 0, 0x40])].into());
    assert_eq!(insert(&mut k, PAL), EUROPE.games);
    assert_eq!(k.region, EUROPE, "its television and DVDs too");
    k.machine.soc.dvd.unit.disc = None;
    assert!(k.disc().is_err());
    assert_eq!(k.region, Region::NORTH_AMERICA, "the disc is gone");

    assert!(k.fit_title(PAL, true));
    assert_eq!(k.region, EUROPE, "a game from the hard drive");
    assert!(k.fit_title(EVERY, true));
    assert_eq!(k.region, EUROPE, "another program of that game");
    assert_eq!(insert(&mut k, AMERICA), EUROPE.games, "the game goes on");
    assert!(k.fit_title(EVERY, false));
    assert_eq!(k.region, Region::NORTH_AMERICA, "the dashboard, for the disc that is in the drive now");
    assert!(k.fit_title(CHINA, true), "none of the regions fits, and it starts");
    assert!(k.fit_title(EVERY, false));

    insert(&mut k, PAL);
    let path = files.0.join("state");
    k.save_file(&path).unwrap();
    let load = |regions: &[Region]| {
        let mut k = files.console();
        k.set_regions(regions);
        k.machine.soc.dvd.unit.disc = Some(files.for_regions(PAL));
        k.load_file(&path).map(|()| k.region).map_err(|e| e.to_string())
    };
    assert_eq!(load(&[Region::NORTH_AMERICA, EUROPE, JAPAN]), Ok(EUROPE));
    assert!(load(&[EUROPE]).is_err_and(|e| e.contains("region")));

    assert_eq!(insert(&mut k, JAPANESE), JAPAN.games);
    assert_eq!(insert(&mut k, EVERY), Region::NORTH_AMERICA.games);
    k.set_region(Region::NORTH_AMERICA);
    assert_eq!(insert(&mut k, PAL), Region::NORTH_AMERICA.games, "a console sold somewhere stays there");
    assert!(!k.fit_title(PAL, true));
}

fn text() -> Vec<u8> {
    (0..0x200u32).map(|i| (i * 7) as u8).collect()
}

fn state(k: &mut Kernel) -> Vec<u8> {
    let mut state = Vec::new();
    k.save_state(&mut state).unwrap();
    state
}

fn repeat(p: &mut Program, times: u32, what: impl FnOnce(&mut Program)) {
    p.set(30, times);
    let start = p.code.len();
    what(p);
    // addic. r30, r30, -1; bne start
    p.code.push(0x37DE_FFFF);
    let back = (start as i32 - p.code.len() as i32) * 4;
    p.code.push(0x4082_0000 | back as u32 & 0xFFFC);
}

/// Add what is in r3 to a word.
fn add(p: &mut Program, at: u32) {
    p.set(11, at);
    p.load(12, 0, 11);
    // add r12, r12, r3
    p.code.push(0x7D8C_1A14);
    p.store(12, 0, 11);
}

/// Programs that wait for each other, for time, for messages and for a driver,
/// and that read and write files. Returns where they leave their results.
fn busy(c: &mut Console) -> [u32; 5] {
    let results @ [turns, expired, messages, called, read] = std::array::from_fn(|_| c.room(4));
    let short = c.room(8);
    c.k.w64(short, SHORT as i64 as u64);
    let delay = |p: &mut Program, k: &Kernel| p.call(k, call::DELAY, &[Is(1), Is(0), Is(short)]);
    let attributes = |c: &mut Console, path: &str| {
        let (path, at) = (c.text(path), c.room(0xC));
        c.k.words(at, &[0, path, 0x40]);
        at
    };

    // Three want the same mutant, and have it for a while.
    let mutant = c.room(0x20);
    c.k.put_mutant(mutant, false);
    for cpu in 1..4 {
        let mut p = Program::new();
        repeat(&mut p, 3, |p| {
            p.call(&c.k, call::WAIT, &[Is(mutant), Is(3), Is(1), Is(0), Is(0)]);
            delay(p, &c.k);
            p.set(3, 1);
            add(p, turns);
            p.call(&c.k, call::RELEASE_MUTANT, &[Is(mutant), Is(1), Is(0), Is(0)]);
        });
        c.start(cpu, 13, p);
    }

    // A timer goes off again and again. It has a deferred call.
    let (timer, dpc) = (c.room(0x28), c.room(0x20));
    let mut p = Program::new();
    p.set(3, 0x100);
    add(&mut p, expired);
    let routine = c.code(&p.end());
    c.k.dispatcher(timer, kind::AUTO_TIMER, 0);
    c.k.words(dpc, &[0x1300_0000, 0, 0, routine]);
    let mut p = Program::new();
    p.call(&c.k, call::SET_TIMER, &[Is(timer), Is(SHORT as u32), Is(1), Is(dpc)]);
    repeat(&mut p, 5, |p| {
        p.call(&c.k, call::WAIT, &[Is(timer), Is(3), Is(1), Is(0), Is(0)]);
        p.set(3, 1);
        add(p, expired);
    });
    p.call(&c.k, call::CANCEL_TIMER, &[Is(timer)]);
    c.start(4, 13, p);

    // One waits for messages of another.
    let [queue, first, second, block] = std::array::from_fn(|_| c.room(8));
    let mut p = Program::new();
    p.call(&c.k, call::CREATE_QUEUE, &[Is(queue), Is(0), Is(0), Is(0)]);
    repeat(&mut p, 4, |p| {
        p.call(&c.k, call::TAKE_MESSAGE, &[At(queue), Is(first), Is(second), Is(block), Is(0)]);
        p.set(11, second);
        p.load(3, 0, 11);
        add(p, messages);
        delay(p, &c.k);
    });
    c.start(5, 13, p);
    let mut p = Program::new();
    p.until(queue, |p| delay(p, &c.k));
    // They come together, so that some have to lie there for a while.
    (0..3).for_each(|_| delay(&mut p, &c.k));
    for n in [1, 0x10, 0x100, 0x1000] {
        p.call(&c.k, call::LEAVE_MESSAGE, &[At(queue), Is(5), Is(n), Is(0), Is(0)]);
    }
    c.start(5, 15, p);

    // A timer calls a function on the thread that set it, while that waits.
    let (own, due, set) = (c.room(4), c.room(8), c.room(4));
    c.k.w64(due, SHORT as i64 as u64);
    let mut p = Program::new();
    add(&mut p, called);
    let routine = c.code(&p.end());
    let mut p = Program::new();
    p.call(&c.k, call::CREATE_TIMER, &[Is(own), Is(0), Is(1)]);
    p.call(&c.k, call::NT_SET_TIMER, &[At(own), Is(due), Is(routine), Is(1), Is(3), Is(0), Is(0), Is(set)]);
    p.call(&c.k, call::DELAY, &[Is(1), Is(1), Is(due)]);
    delay(&mut p, &c.k);
    c.start(2, 13, p);

    // A file of the update goes to the hard drive in pieces.
    let (from, to) = (attributes(c, "\\Device\\Flash\\text.bin"), attributes(c, "\\Device\\Harddisk0\\Partition1\\Copy"));
    let [source, target, result, size] = std::array::from_fn(|_| c.room(8));
    let buffer = c.room(0x40);
    const CREATE: u32 = 2;
    let mut p = Program::new();
    p.call(&c.k, call::OPEN_FILE, &[Is(source), Is(READS), Is(from), Is(result), Is(1), Is(WAIT_QUIETLY)]);
    // The ninth argument is on the stack: how to open it.
    p.set(11, WAIT_QUIETLY);
    p.store(11, 0x54, 1);
    p.call(&c.k, call::CREATE_FILE, &[Is(target), Is(WRITES), Is(to), Is(result), Is(size), Is(0), Is(1), Is(CREATE)]);
    repeat(&mut p, text().len() as u32 / 0x40, |p| {
        for (file, ordinal) in [(source, call::READ_FILE), (target, call::WRITE_FILE)] {
            p.call(&c.k, ordinal, &[At(file), Is(0), Is(0), Is(0), Is(result), Is(buffer), Is(0x40), Is(0)]);
            delay(p, &c.k);
        }
    });
    p.call(&c.k, call::CLOSE, &[At(target)]);
    p.call(&c.k, call::CLOSE, &[At(source)]);
    c.start(0, 13, p);

    // A driver is asked for something that it does not have yet. Another thread
    // gives it.
    let asked = c.room(4);
    let mut p = Program::new();
    p.set(11, asked);
    p.store(4, 0, 11);
    p.set(3, PENDING);
    let reads = c.code(&p.end());
    let driver = counting_driver(c);
    c.k.w32(driver + 0xC + 4 * 2, reads);
    let (device, file) = (c.text("\\Device\\Mine"), attributes(c, "\\Device\\Mine\\file"));
    let [made, handle, result] = std::array::from_fn(|_| c.room(8));
    let mut p = Program::new();
    p.call(&c.k, call::CREATE_DEVICE, &[Is(driver), Is(0), Is(device), Is(7), Is(0), Is(made)]);
    p.call(&c.k, call::OPEN_FILE, &[Is(handle), Is(READS), Is(file), Is(result), Is(1), Is(WAIT_QUIETLY)]);
    p.call(&c.k, call::READ_FILE, &[At(handle), Is(0), Is(0), Is(0), Is(result), Is(buffer), Is(0x20), Is(0)]);
    p.set(11, result);
    p.load(3, 4, 11);
    add(&mut p, read);
    p.call(&c.k, call::CLOSE, &[At(handle)]);
    c.start(1, 13, p);
    let mut p = Program::new();
    p.until(asked, |p| delay(p, &c.k));
    (0..3).for_each(|_| delay(&mut p, &c.k));
    p.set(11, asked);
    p.load(3, 0, 11);
    p.set(12, 0);
    p.store(12, 0x10, 3);
    p.set(12, 0x123);
    p.store(12, 0x14, 3);
    p.set(4, 0);
    p.go(&c.k, call::COMPLETE_REQUEST);
    c.start(4, 13, p);
    results
}

fn is_over(k: &Kernel) -> bool {
    k.threads.values().all(|t| t.priority < 0)
}

#[test]
fn a_loaded_console_goes_on_like_the_one_that_was_saved() {
    /// Instructions between one state and the next.
    const PART: u64 = 100_000;
    let files = Files::new("same");
    let start = || {
        let mut k = files.console();
        let free = k.memory.allocate(memory::TITLE_LARGE, memory::LARGE).unwrap();
        k.tidy();
        let mut c = Console { k, free };
        let results = busy(&mut c);
        (c.k, results)
    };
    let (mut whole, results) = start();
    let (mut parts, _) = start();
    let (mut states, mut seen) = (0, [false; 6]);
    while !is_over(&whole) {
        assert!(states < 200, "the programs do not end:\n{}", whole.list_threads());
        for k in [&mut whole, &mut parts] {
            let stop = k.run(PART, &[]);
            assert!(matches!(stop, Stop::Limit), "{stop:?}");
        }
        let k = &parts;
        let waits = |t: &&crate::threads::Thread| matches!(t.state, State::Waiting(_));
        let has = [
            k.threads.values().filter(waits).count() > 3,
            !k.timers.is_empty(),
            !k.requests.is_empty(),
            k.objects.values().any(|o| matches!(&o.body, Body::Completion(m) if !m.is_empty())),
            k.objects.values().any(|o| matches!(&o.body, Body::File(f) if matches!(f.data, Data::Flash(_)) && f.at != 0)),
            k.objects.values().any(|o| matches!(&o.body, Body::File(f) if matches!(f.data, Data::Drive(..)) && f.at != 0)),
        ];
        (0..6).for_each(|i| seen[i] |= has[i]);
        let state = state(&mut parts);
        parts = files.console();
        parts.load_state(&mut &state[..]).unwrap();
        states += 1;
    }
    assert_eq!(seen, [true; 6], "in {states} states");
    assert!(is_over(&parts), "{}", parts.list_threads());
    for k in [&mut whole, &mut parts] {
        let [turns, expired, messages, called, read] = results.map(|at| k.r32(at));
        assert_eq!([turns, expired & 0xFF, messages, called, read], [9, 5, 0x1111, 3, 0x123]);
        assert!(expired >= 0x505, "{expired:#x}");
        assert_eq!(k.read_path("\\Device\\Harddisk0\\Partition1\\Copy", usize::MAX).unwrap(), text());
    }
    assert_eq!(whole.now(), parts.now());
    assert!(state(&mut whole) == state(&mut parts), "the states differ");
}

#[test]
fn a_usb_drive_is_the_same_one_after_a_state_is_loaded() {
    let files = Files::new("usb");
    let path = files.usb();
    let console = || {
        let mut k = files.console();
        k.machine.soc.usb.disks[0].image = Some(DiskImage::open(&path, true).unwrap());
        k
    };
    let mut first = console();
    first.notice_drives();
    let how = How { disposition: 2, options: 0, attributes: 0 };
    let (file, _) = first.open_as("\\Device\\Mass0\\File", how).unwrap();
    first.write_file(&file.data, 0, &text()).unwrap();
    // As at the end of a run.
    first.remember_drives();
    let saved = state(&mut first);
    let mut second = console();
    second.load_state(&mut &saved[..]).unwrap();
    // It would be told about again if it were taken for another drive.
    second.notice_drives();
    assert!(state(&mut second) == saved);
    for k in [&mut first, &mut second] {
        k.write_file(&file.data, 0, &[1]).unwrap();
        assert_eq!(k.read_path("\\Device\\Mass0\\File", usize::MAX).unwrap(), [&[1], &text()[1..]].concat());
    }
}

/// The console still tells the name of a profile whose drive was pulled.
#[test]
fn what_was_read_last_of_a_package_is_there_after_its_drive_is_pulled() {
    const PAGES: u32 = 0x20;
    const SET_PAGES: u32 = 0x21;
    const DEVICE: &str = "\\Device\\Package_1";
    let new = || How { disposition: 2, options: 0, attributes: 0 };
    let files = Files::new("pulled");
    let path = files.usb();
    let mut c = Console::new();
    assert_eq!(answers(&mut c, &[(PAGES, &[Is(0)]), (SET_PAGES, &[Is(0), Is(2)]), (PAGES, &[Is(0)])]), [16, 0, 2]);
    let k = &mut c.k;
    k.machine.soc.usb.disks[0].image = Some(DiskImage::open(&path, false).unwrap());
    k.notice_drives();
    let (file, _) = k.open_as("\\Device\\Mass0\\File", new()).unwrap();
    let kinds = [types::FILE, types::DEVICE].map(|kind| k.variable(kind));
    let file = k.create_object(kinds[0], 0x60, Body::File(file)).unwrap();
    let handle = k.add_handle(file);
    let device = k.create_object(kinds[1], 4, Body::Plain).unwrap();
    k.name_object(device, Some((DEVICE.into(), 0)));
    let mut empty = [0; crate::package::DESCRIPTOR];
    empty[0] = empty.len() as u8;
    k.mount(device, DEVICE, handle, 0xA000, 1 << 20, &empty).unwrap();
    let data = |name: &str| name.repeat(100).into_bytes();
    for name in ["a", "b", "c"] {
        let (file, _) = k.open_as(&format!("{DEVICE}\\{name}"), new()).unwrap();
        k.write_file(&file.data, 0, &data(name)).unwrap();
        k.leave(&file.data);
    }
    k.with_package(device, |p, file| p.flush(file)).unwrap();
    let read = |k: &mut Kernel, name: &str| k.read_path(&format!("{DEVICE}\\{name}"), 100);
    for name in ["a", "b", "a", "c"] {
        assert_eq!(read(k, name).unwrap(), data(name));
    }

    k.machine.soc.usb.disks[0].image = None;
    for _ in 0..2 {
        k.notice_drives();
        assert_eq!(["a", "b", "c"].map(|name| read(k, name)), [Ok(data("a")), Err(status::DEVICE_REMOVED), Ok(data("c"))]);
        k.machine.soc.usb.disks[0].image = Some(DiskImage::open(&path, true).unwrap());
    }
}

#[test]
fn an_installed_disc_is_there_after_a_state_is_loaded() {
    const FIRST: u32 = 1000;
    const DEVICE: &str = "\\Device\\Package_1";
    const GAME: &str = "\\Device\\Package_1\\default.xex";
    let part = |bytes: Vec<u8>| [&bytes[..], &vec![0; 2 * BLOCK - bytes.len()]].concat();
    // Places are in blocks of a disc, two of which are one of an installed disc.
    let words = |words: &[u32]| words.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>();
    let header = [&MAGIC[..], &words(&[2 * FIRST, 0x800, 5, 0])].concat();
    let root = [&words(&[0, 2 * FIRST + 2, text().len() as u32])[..], &[0x80, 11], b"default.xex"].concat();
    let (parts, descriptor) = crate::installed::tests::files(&[header, root, text()].map(part), FIRST);

    let files = Files::new("installed");
    let mut first = files.console();
    let folder = "\\Device\\Harddisk0\\Partition1\\game.data";
    first.open_as(folder, How { disposition: 2, options: 1, attributes: 0 }).unwrap();
    let how = How { disposition: 2, options: 0, attributes: 0 };
    let (file, _) = first.open_as(&format!("{folder}\\Data0000"), how).unwrap();
    first.write_file(&file.data, 0, &parts[0]).unwrap();
    let kind = first.variable(types::DEVICE);
    let device = first.create_object(kind, 4, Body::Plain).unwrap();
    first.name_object(device, Some((DEVICE.into(), 0)));
    first.mount_installed(device, DEVICE, folder, &descriptor).unwrap();
    first.remember_drives();

    let saved = state(&mut first);
    let mut second = files.console();
    second.load_state(&mut &saved[..]).unwrap();
    assert!(state(&mut second) == saved);
    for k in [&mut first, &mut second] {
        assert_eq!(k.read_path(GAME, usize::MAX).unwrap(), text());
        assert_eq!(k.open(GAME).unwrap().about.size, text().len() as u64);
        for (missing, why) in [
            ("\\nope", status::OBJECT_NAME_NOT_FOUND),
            ("\\nope\\x", status::OBJECT_PATH_NOT_FOUND),
            ("\\default.xex\\x", status::OBJECT_PATH_NOT_FOUND),
            ("\\default.xex\\", status::NOT_A_DIRECTORY),
        ] {
            assert_eq!(k.open(&format!("{DEVICE}{missing}")).err(), Some(why), "{missing}");
        }
        assert_eq!(k.room(&DEVICE.to_lowercase()).unwrap().units, 6);
        assert!(k.dismount(device));
        assert!(k.open(GAME).is_err());
        k.delete_device(device);
        assert!(!k.names.contains_key(&DEVICE.to_lowercase()));
    }
}

/// xam reads what it keeps with a device before it closes its last file there.
#[test]
fn a_device_stays_while_a_file_on_it_is_open() {
    const DISMOUNT: u32 = 0x3B;
    const DELETE: u32 = 0x39;
    let files = Files::new("held");
    let header = [&MAGIC[..], &[0; 2 * BLOCK - 20]].concat();
    let (parts, descriptor) = crate::installed::tests::files(&[header, vec![0; 2 * BLOCK]], 1000);
    let mut c = Console::new();
    c.k.machine.soc.hdd.unit.image = Some(DiskImage::open(&files.0.join("drive.img"), true).unwrap());
    let folder = "\\Device\\Harddisk0\\Partition1\\game.data";
    c.k.open_as(folder, How { disposition: 2, options: 1, attributes: 0 }).unwrap();
    let how = How { disposition: 2, options: 0, attributes: 0 };
    let (file, _) = c.k.open_as(&format!("{folder}\\Data0000"), how).unwrap();
    c.k.write_file(&file.data, 0, &parts[0]).unwrap();
    let kind = c.k.variable(types::DEVICE);
    let device = c.k.create_object(kind, 4, Body::Plain).unwrap();
    c.k.name_object(device, Some(("\\Device\\Package_1".into(), 0)));
    c.k.mount_installed(device, "\\Device\\Package_1", folder, &descriptor).unwrap();

    let path = c.text("\\Device\\Package_1\\");
    let (attributes, handle, result) = (c.room(0xC), c.room(4), c.room(8));
    c.k.words(attributes, &[0, path, 0x40]);
    let open = [Is(handle), Is(READS), Is(attributes), Is(result), Is(3), Is(1 | WAIT_QUIETLY)];
    let given = answers(&mut c, &[(call::OPEN_FILE, &open), (DISMOUNT, &[Is(device)]), (DELETE, &[Is(device)])]);
    assert_eq!(given[..2], [0, 0]);
    assert!(c.k.objects.contains_key(&device));
    answers(&mut c, &[(call::CLOSE, &[At(handle)])]);
    assert!(!c.k.objects.contains_key(&device));
}

#[test]
fn a_state_from_before_the_sound_decoder_started_has_it_once_it_is_loaded() {
    let files = Files::new("decoder");
    let mut k = files.console();
    k.devices.sound = Default::default();
    k.device_write(xe_machine::xma::BASE, 0);
    let old = state(&mut k);
    let mut k = files.console();
    k.load_state(&mut &old[..]).unwrap();
    let first = k.machine.soc.xma.read(xe_machine::xma::BASE);
    let free = k.memory.allocate(memory::TITLE_LARGE, memory::LARGE).unwrap();
    k.tidy();
    let mut c = Console { k, free };
    let out = c.room(4);
    assert_eq!(answers(&mut c, &[(call::OPEN_SOUND_STREAM, &[Is(out)])]), [status::SUCCESS]);
    assert_eq!(memory::physical_of(c.k.r32(out)), first);
}

#[test]
fn a_state_needs_the_fonts_it_was_made_with() {
    let files = Files::new("fonts");
    let path = files.0.join("state");
    let load = |had: [bool; 2], has: [bool; 2]| {
        let mut k = files.console();
        k.update.own_fonts = had;
        k.save_file(&path).unwrap();
        let mut k = files.console();
        k.update.own_fonts = has;
        k.load_file(&path).map(|()| k.update.own_fonts).map_err(|e| e.to_string())
    };
    assert_eq!(load([true; 2], [true; 2]), Ok([true; 2]));
    assert_eq!(load([false; 2], [true; 2]), Ok([false; 2]));
    assert_eq!(load([true, false], [true; 2]), Ok([true, false]));
    let why = load([true; 2], [false; 2]).unwrap_err();
    assert!(why.contains("Put the dump back"), "{why}");
}

#[test]
fn a_state_fits_only_what_it_was_made_with() {
    let files = Files::new("fits");
    let first = files.disc("first.iso", 1);
    let mut k = files.console();
    k.machine.soc.dvd.unit.disc = Some(first);
    k.disc().unwrap();
    let path = files.0.join("state");
    k.save_file(&path).unwrap();
    let load = |change: &dyn Fn(&mut Kernel)| {
        let mut k = files.console();
        k.machine.soc.dvd.unit.disc = Some(files.disc("first.iso", 1));
        change(&mut k);
        k.load_file(&path).map_err(|e| e.to_string())
    };
    assert_eq!(load(&|_| ()), Ok(()));
    let refused = |change: &dyn Fn(&mut Kernel), why: &str| {
        let what = load(change).unwrap_err();
        assert!(what.contains(why), "{what}");
    };
    refused(&|k| k.update.version += 0x100, "the system update 17559, and this one is 17560");
    refused(&|k| _ = k.update.files.insert("dash.xex".into(), b"XEX2".to_vec()), "other files of the system update 17559");
    refused(&|k| k.set_region(EUROPE), "another region");
    refused(&|k| k.machine.soc.dvd.unit.disc = Some(files.disc("second.iso", 2)), "another disc");
    refused(&|k| k.machine.soc.hdd.unit.image = None, "a hard drive");
    files.drive("other.img");
    let other = || DiskImage::open(&files.0.join("other.img"), true).unwrap();
    refused(&|k| k.machine.soc.hdd.unit.image = Some(other()), "another hard drive");

    let mut k = files.console();
    k.machine.soc.dvd.unit.disc = Some(files.game(1));
    k.save_file(&path).unwrap();
    let load = |date| {
        let mut k = files.console();
        k.machine.soc.dvd.unit.disc = Some(files.game(date));
        k.load_file(&path).map_err(|e| e.to_string())
    };
    assert_eq!(load(1), Ok(()));
    assert!(load(2).is_err_and(|e| e.contains("another disc")));
}

#[test]
fn a_damaged_state_or_one_of_a_nand_console_is_an_error() {
    let files = Files::new("damaged");
    let path = files.0.join("state");
    let load = || files.console().load_file(&path).unwrap_err().to_string();
    let mut machine = Machine::new(Soc::new(Vec::new(), [0; 12]));
    machine.save_file(&path).unwrap();
    assert!(load().contains("a NAND dump"), "{}", load());
    files.console().save_file(&path).unwrap();
    let why = machine.load_file(&path).unwrap_err().to_string();
    assert!(why.contains("a system update"), "{why}");
    let good = std::fs::read(&path).unwrap();
    let middle = good.len() / 2;
    let changed = [&good[..middle], &[!good[middle]], &good[middle + 1..]].concat();
    for damaged in [&good[..middle], &good[..5], &[], &changed[..]] {
        std::fs::write(&path, damaged).unwrap();
        assert!(load().contains("damaged"), "{}", load());
    }
}
