//! The user's drives: making them, what is on them, and moving things on and
//! off.

use std::cell::LazyCell;
use std::io::{Error, ErrorKind, Result as IoResult};
use std::path::{Path, PathBuf};

use serde::Serialize;
use xe_machine::content::{self, Content, Kind};
use xe_machine::disk_image::{self, DiskImage, Kind as Port};
use xe_machine::fatx::{self, Item, Volume};
use xe_machine::package::Package;
use xe_machine::usb::DISKS;
use xe_machine::usb_volume;

use crate::settings::Settings;

/// The size of the first drive, in GB.
const USUAL: u64 = 120;
/// Sizes a hard drive can have, in GB, and a USB drive: the console uses no more
/// than 32 GB of one.
const SIZES: std::ops::RangeInclusive<u64> = 8..=2000;
const USB_SIZES: std::ops::RangeInclusive<u64> = 8..=32;
const GB: u64 = 1_000_000_000;
pub const USB_DRIVES: usize = DISKS;
/// The last dashboard seen to read no more than `OLD_MOST` bytes of storage on a USB
/// drive. It calls a drive with more unformatted. 16113 reads such drives.
const OLD_DASHBOARD: u16 = 16091;
const OLD_MOST: u64 = 16 << 30;

/// A file or folder on a drive.
#[derive(Debug, Serialize)]
pub struct Node {
    pub name: String,
    pub bytes: u64,
    /// None for a file.
    pub inside: Option<Vec<Node>>,
}

/// Something a player would know by its name.
#[derive(Debug, Serialize)]
pub struct Thing {
    pub kind: &'static str,
    pub name: String,
    /// The game it belongs to, if it says so.
    pub game: String,
    /// The game's number, as folders are called.
    pub title: String,
    pub bytes: u64,
    /// From the drive's root.
    pub path: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum State {
    Ready {
        bytes: u64,
        free: u64,
        contents: Vec<Thing>,
        files: Vec<Node>,
    },
    /// A USB drive that the console has yet to format, or a hard drive made
    /// before xbox-eos formatted them itself.
    Blank,
    /// A USB drive that the console has its files on without a storage of its
    /// own around them. They cannot be listed or added to yet.
    Plain,
    /// A console has it, and nothing else may touch it.
    InUse,
    Bad {
        why: String,
    },
}

#[derive(Debug, Serialize)]
pub struct Drive {
    pub path: PathBuf,
    pub name: String,
    /// Whether it is one of the console's drives. One with `unread_by` is left out of it.
    pub attached: bool,
    pub usb: bool,
    /// The drive's size, of which the console keeps a part for itself.
    pub gb: u64,
    /// The room its file takes on the user's computer, if that can be told.
    pub on_disk: Option<u64>,
    /// The console's dashboard, if it cannot read this drive.
    pub unread_by: Option<u16>,
    #[serde(flatten)]
    pub state: State,
}

pub fn name(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

fn storage(drive: &Path) -> IoResult<u64> {
    Volume::open(&mut DiskImage::open(drive, true)?).map(|v| v.bytes())
}

/// Whether the older dashboards cannot read this USB drive.
pub(crate) fn too_large(drive: &Path) -> bool {
    storage(drive).is_ok_and(|bytes| bytes > OLD_MOST)
}

/// `dashboard` is slow to tell, so it is asked only about a drive with much storage.
fn unread_by(storage: u64, dashboard: impl Fn() -> Option<u16>) -> Option<u16> {
    (storage > OLD_MOST).then(dashboard).flatten().filter(|&d| d <= OLD_DASHBOARD)
}

/// The USB drives to put into the console, and those to leave out: its dashboard would
/// call them unformatted, and the user could lose what is on them.
pub fn plugged(home: &Path, s: &Settings, dashboard: impl Fn() -> Option<u16>) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let dashboard = LazyCell::new(dashboard);
    s.usb(home).into_iter().partition(|d| storage(d).map_or(true, |bytes| unread_by(bytes, || *dashboard).is_none()))
}

/// Every drive there is to know about, the console's first. While one runs, the drives
/// `inside` it are not touched.
pub fn look(home: &Path, s: &Settings, inside: Option<&[PathBuf]>, dashboard: impl Fn() -> Option<u16>) -> Vec<Drive> {
    let usb = s.usb(home);
    let drive = |path: PathBuf| {
        let held = inside.is_some_and(|i| i.contains(&path));
        let (port, state) = if held { (None, State::InUse) } else { look_into(&path) };
        let usb = port.map_or_else(|| usb.contains(&path), |p| p == Port::Usb);
        let unread_by = match state {
            State::Ready { bytes, .. } if usb => unread_by(bytes, &dashboard),
            _ => None,
        };
        Drive {
            name: name(&path),
            attached: s.has(home, &path),
            usb,
            gb: std::fs::metadata(&path).map_or(0, |m| m.len() / GB),
            on_disk: disk_image::on_disk(&path).ok(),
            unread_by,
            state,
            path,
        }
    };
    let mut all: Vec<Drive> = known(home, s).into_iter().map(drive).collect();
    all.sort_by_cached_key(|d| (!d.attached, d.usb, d.name.clone()));
    all
}

/// Put a drive into the console: a hard drive in place of the one there, a USB
/// drive beside the others.
pub fn connect(home: &Path, drive: &Path) -> Result<Settings, String> {
    let port = DiskImage::open(drive, true).map_err(|e| format!("{}: {e}.", drive.display()))?.kind;
    let mut full = false;
    let s = Settings::change(home, |s| match port {
        Port::Hard => s.attach(home, Some(drive)),
        Port::Usb => full = !s.plug(home, drive, DISKS),
    })?;
    if full { Err(full_up()) } else { Ok(s) }
}

fn full_up() -> String {
    format!("The console takes {DISKS} USB drives at a time. Disconnect one of them first.")
}

/// Why a console that is on does not take a drive.
#[derive(Debug)]
pub struct Refused {
    pub why: String,
    /// Whether another program has it, which may only be looking into it.
    pub in_use: bool,
}

impl From<String> for Refused {
    fn from(why: String) -> Refused {
        Refused { why, in_use: false }
    }
}

/// Open a USB drive for a console that is on and has those `inside`. The settings in
/// the folder `keep` list it and have it as one of the console's from then on.
///
/// A hard drive has to wait: no kernel seen looks for one after its start.
pub fn plug(
    drive: &Path,
    inside: &[PathBuf],
    scratch: bool,
    keep: Option<&Path>,
    dashboard: impl Fn() -> Option<u16>,
) -> Result<DiskImage, Refused> {
    let name = name(drive);
    if inside.iter().any(|d| d == drive) {
        return Err(format!("{name} is connected already.").into());
    }
    let mut image = DiskImage::open(drive, scratch).map_err(|e| Refused {
        why: match e.kind() {
            ErrorKind::NotFound => format!("{name} is not where it was."),
            ErrorKind::WouldBlock => format!("{name} is in use by another window of xbox-eos."),
            _ => format!("{name} cannot be used: {e}."),
        },
        in_use: e.kind() == ErrorKind::WouldBlock,
    })?;
    if image.kind != Port::Usb {
        return Err(format!("{name} is a hard drive. Turn the console off to change that.").into());
    }
    let storage = Volume::open(&mut image).map_or(0, |v| v.bytes());
    if let Some(dashboard) = unread_by(storage, dashboard) {
        let why = format!("Dashboard {dashboard} cannot read {name}. It would call it unformatted, and formatting erases what is on it.");
        return Err(why.into());
    }
    if inside.len() >= DISKS {
        return Err(full_up().into());
    }
    let mut full = false;
    if let Some(home) = keep {
        Settings::change(home, |s| {
            full = !s.plug(home, drive, DISKS);
            if !full {
                s.link(home, &[drive.into()], &beside(home));
            }
        })?;
    }
    if full { Err(full_up().into()) } else { Ok(image) }
}

/// The USB drives there are that nobody uses.
pub fn spare_usb(home: &Path) -> Vec<PathBuf> {
    let mut all = known(home, &Settings::load(home).0);
    all.retain(|d| DiskImage::open(d, true).is_ok_and(|d| d.kind == Port::Usb));
    all
}

pub fn disconnect(home: &Path, drive: &Path) -> Result<Settings, String> {
    Settings::change(home, |s| s.detach(home, drive))
}

fn images(folder: &Path) -> impl Iterator<Item = PathBuf> {
    let files = std::fs::read_dir(folder).into_iter().flat_map(|d| d.flatten().map(|e| e.path()));
    files.filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("img")))
}

/// The drives in the user's folder.
fn beside(home: &Path) -> Vec<PathBuf> {
    images(home).chain(images(&usual_folder(home))).collect()
}

fn known(home: &Path, s: &Settings) -> Vec<PathBuf> {
    let mut all = beside(home);
    all.retain(|p| !s.unlinked.iter().any(|u| home.join(u) == *p));
    all.extend(s.drives.iter().chain(&s.drive).chain(&s.usb).map(|d| home.join(d)));
    all.sort();
    all.dedup();
    all
}

pub fn link(home: &Path, drives: &[PathBuf]) -> Result<Settings, String> {
    Settings::change(home, |s| s.link(home, drives, &beside(home)))
}

pub fn unlink(home: &Path, drive: &Path) -> Result<Settings, String> {
    Settings::change(home, |s| s.unlink(home, drive, &beside(home)))
}

fn look_into(path: &Path) -> (Option<Port>, State) {
    let mut port = None;
    let look = || {
        let mut disk = DiskImage::open(path, true)?;
        port = Some(disk.kind);
        if !fatx::formatted(&mut disk)? {
            let plain = disk.kind == Port::Usb && usb_volume::formatted(&mut disk)?;
            return Ok(if plain { State::Plain } else { State::Blank });
        }
        let mut v = Volume::open(&mut disk)?;
        let root = v.root()?;
        let contents = content::contents(&mut v)?.into_iter().map(thing).collect();
        Ok(State::Ready { bytes: v.bytes(), free: v.free_bytes(), contents, files: tree(&mut v, root)? })
    };
    let state = { look }().unwrap_or_else(|e: Error| match e.kind() {
        ErrorKind::WouldBlock => State::InUse,
        ErrorKind::NotFound => State::Bad { why: "The file is not there any more.".into() },
        _ => State::Bad { why: format!("It cannot be used: {e}.") },
    });
    (port, state)
}

fn thing(c: Content) -> Thing {
    let kind = match c.kind {
        Kind::Game => "game",
        Kind::AddOn => "add-on",
        Kind::Update => "update",
        Kind::Save => "save",
        Kind::Profile => "profile",
        Kind::Other => "other",
    };
    let title = format!("{:08X}", c.title);
    let name = [&c.name, &c.game, &title].into_iter().find(|n| !n.is_empty()).cloned().unwrap_or_default();
    Thing { kind, name, game: c.game, title, bytes: c.bytes, path: c.path.into_iter().map(|i| i.name).collect() }
}

fn tree(v: &mut Volume, items: Vec<Item>) -> IoResult<Vec<Node>> {
    let mut out = Vec::new();
    for item in items {
        let list = v.list(&item)?;
        let inside = tree(v, list)?;
        let bytes = item.size as u64 + inside.iter().map(|n| n.bytes).sum::<u64>();
        out.push(Node { name: item.name, bytes, inside: item.directory.then_some(inside) });
    }
    Ok(out)
}

pub fn usual_folder(home: &Path) -> PathBuf {
    home.join("drives")
}

pub fn new_name(folder: &Path, usb: bool) -> String {
    let what = if usb { "USB drive" } else { "Hard drive" };
    let names = (1..).map(|n| if n == 1 { what.into() } else { format!("{what} {n}") });
    names.into_iter().find(|n: &String| !folder.join(format!("{n}.img")).exists()).unwrap()
}

pub fn check_size(gb: u64, usb: bool) -> Result<(), String> {
    let (what, sizes) = if usb { ("USB", USB_SIZES) } else { ("hard", SIZES) };
    if sizes.contains(&gb) { Ok(()) } else { Err(format!("A {what} drive has from {} to {} GB.", sizes.start(), sizes.end())) }
}

/// Make a hard drive in `folder`, formatted, or a USB drive for the console to
/// format. It is not on the list before it is [linked](link).
pub fn make(folder: &Path, name: &str, gb: u64, usb: bool) -> Result<PathBuf, String> {
    let name = name.trim();
    if name.is_empty() || name.starts_with('.') || name.contains(forbidden) {
        return Err(r#"A name cannot be empty, start with a dot or have any of \ / : * ? " < > |"#.into());
    }
    check_size(gb, usb)?;
    let path = folder.join(format!("{name}.img"));
    std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let create = if usb { DiskImage::create_usb } else { DiskImage::create };
    create(&path, gb * GB / 512).map_err(|e| match e.kind() {
        ErrorKind::AlreadyExists => format!("There is a drive called {name} already."),
        ErrorKind::Unsupported => format!("{}: {e}. Choose a folder on a disk with NTFS.", folder.display()),
        _ => format!("{}: {e}", path.display()),
    })?;
    if usb {
        return Ok(path);
    }
    if let Err(e) = DiskImage::open(&path, false).and_then(|mut d| fatx::format(&mut d)) {
        let _ = std::fs::remove_file(&path);
        return Err(format!("{}: {e}", path.display()));
    }
    Ok(path)
}

/// Give a new console a hard drive, if there is none around.
pub fn make_first(home: &Path) -> Result<(), String> {
    let hard = |p: PathBuf| DiskImage::open(&p, true).map_or(true, |d| d.kind == Port::Hard);
    if Settings::load(home).0.drive.is_some() || images(&usual_folder(home)).any(hard) {
        return Ok(());
    }
    let drive = make(&usual_folder(home), "Hard drive", USUAL, false)?;
    Settings::change(home, |s| s.attach(home, Some(&drive))).map(drop)
}

pub fn format(path: &Path) -> Result<(), String> {
    let run = || {
        let mut disk = DiskImage::open(path, false)?;
        if fatx::formatted(&mut disk)? { Ok(()) } else { fatx::format(&mut disk) }
    };
    run().map_err(|e| format!("{} could not be formatted: {e}.", name(path)))
}

/// Give a hard drive more room and keep what is on it. `progress` is told the
/// bytes done and their number.
///
/// The larger drive is made beside the old one and takes its place at the end,
/// so that nothing is lost if this is cut short.
pub fn grow(path: &Path, gb: u64, progress: impl FnMut(u64, u64)) -> Result<(), String> {
    check_size(gb, false)?;
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    // Left by a try that was cut short.
    if DiskImage::open(&part, false).is_ok() {
        let _ = std::fs::remove_file(&part);
    }
    let run = || {
        let mut old = DiskImage::open(path, false)?;
        let mut new = old.successor(&part, gb * GB / 512)?;
        let grown = fatx::grow(&mut old, &mut new, progress);
        drop((old, new));
        grown.and_then(|()| std::fs::rename(&part, path)).inspect_err(|_| {
            let _ = std::fs::remove_file(&part);
        })
    };
    run().map_err(|e: Error| match e.kind() {
        ErrorKind::StorageFull => format!("{} was not changed: your disk needs room for a second copy of what is on it.", name(path)),
        _ => format!("{} was not changed: {e}.", name(path)),
    })
}

/// Put packages on a drive. `progress` is told the pieces done of the present
/// one, and their number.
pub fn install(drive: &Path, files: &[PathBuf], mut progress: impl FnMut(u64, u64)) -> Result<String, String> {
    let (mut done, mut unlicensed) = (Vec::new(), Vec::new());
    for f in files {
        let mut run = || {
            let package = Package::open(f)?;
            let what = (package.name.clone(), package.licensed());
            let mut disk = DiskImage::open(drive, false)?;
            package.install(&mut disk, |n, all| progress(n as u64, all as u64))?;
            Ok(what)
        };
        let (name, licensed) = run().map_err(|e: Error| {
            let before = if done.is_empty() { String::new() } else { format!(" Installed before that: {}.", done.join(", ")) };
            format!("{} was not installed: {e}.{before}", f.file_name().unwrap_or_default().to_string_lossy())
        })?;
        if !licensed {
            unlicensed.push(name.clone());
        }
        done.push(name);
    }
    let mut what = format!("Installed: {}.", done.join(", "));
    if !unlicensed.is_empty() {
        what += &format!(
            " No console or profile is named as allowed to play {}, so the console will list that but not start it.",
            unlicensed.join(", ")
        );
    }
    Ok(what)
}

/// Copy a file or folder of a drive, named from its root, into the folder `to`.
/// `progress` is told the bytes done and their number.
pub fn copy_out(drive: &Path, path: &[String], to: &Path, mut progress: impl FnMut(u64, u64)) -> Result<(), String> {
    let what = path.last().map_or("", String::as_str);
    let mut run = || {
        let mut disk = DiskImage::open(drive, true)?;
        let mut v = Volume::open(&mut disk)?;
        let items = find(&mut v, path)?;
        let mut all = 0;
        for i in &items {
            all += content::bytes(&mut v, i)?;
        }
        let mut done = 0;
        let mut progress = |n| {
            done += n as u64;
            progress(done, all);
        };
        items.iter().try_for_each(|i| copy(&mut v, i, to, &mut progress))
    };
    run().map_err(|e: Error| match e.kind() {
        ErrorKind::AlreadyExists => format!("{} has a file of that name already.", to.display()),
        _ => format!("{what} was not copied: {e}."),
    })
}

/// Copy a file or folder of the computer into the drive's root, or nothing if
/// something is in the way.
pub fn copy_in(drive: &Path, from: &Path) -> Result<(), String> {
    let run = || {
        let mut disk = DiskImage::open(drive, false)?;
        let mut v = Volume::open(&mut disk)?;
        let from = from.canonicalize()?;
        let name = drive_name(&from)?;
        if v.exists(&[&name])? {
            return Err(Error::new(ErrorKind::AlreadyExists, format!("the drive has {name} already")));
        }
        put(&mut v, &from, &mut Vec::new())?;
        v.commit()
    };
    run().map_err(|e| format!("{} was not copied: {e}.", from.display()))
}

fn put(v: &mut Volume, from: &Path, above: &mut Vec<String>) -> IoResult<()> {
    let name = drive_name(from)?;
    if from.is_dir() {
        above.push(name);
        v.make_directory(&above.iter().map(String::as_str).collect::<Vec<_>>(), &fatx::SOME_DAY)?;
        for inside in std::fs::read_dir(from)? {
            put(v, &inside?.path(), above)?;
        }
        above.pop();
        return Ok(());
    }
    if std::fs::metadata(from)?.len() > u32::MAX as u64 {
        return Err(Error::new(ErrorKind::InvalidInput, format!("{name} is larger than the 4 GB a file can have")));
    }
    let dir = v.make_directory(&above.iter().map(String::as_str).collect::<Vec<_>>(), &fatx::SOME_DAY)?;
    v.add_file(dir, &name, &std::fs::read(from)?, &fatx::SOME_DAY)
}

fn drive_name(path: &Path) -> IoResult<String> {
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    if (1..=42).contains(&name.len()) && name.is_ascii() && !name.contains(forbidden) {
        return Ok(name);
    }
    Err(Error::new(
        ErrorKind::InvalidInput,
        format!("the console allows no name like \"{name}\", only up to 42 plain characters and none of \\ / : * ? \" < > |"),
    ))
}

/// The item at `path`, and the folder a large package keeps the rest of its
/// data in, next to it.
fn find(v: &mut Volume, path: &[String]) -> IoResult<Vec<Item>> {
    let gone = || Error::new(ErrorKind::NotFound, "it is not on the drive any more");
    let (last, above) = path.split_last().ok_or_else(gone)?;
    let mut list = v.root()?;
    for name in above {
        let folder = list.into_iter().find(|i| i.name == *name).ok_or_else(gone)?;
        list = v.list(&folder)?;
    }
    let item = list.iter().find(|i| i.name == *last).ok_or_else(gone)?;
    let data = format!("{last}.data");
    let beside = list.iter().find(|i| !item.directory && i.directory && i.name == data);
    Ok(std::iter::once(item).chain(beside).cloned().collect())
}

fn copy(v: &mut Volume, item: &Item, to: &Path, progress: &mut dyn FnMut(usize)) -> IoResult<()> {
    let to = to.join(plain(&item.name));
    if item.directory {
        std::fs::create_dir_all(&to)?;
        return v.list(item)?.iter().try_for_each(|i| copy(v, i, &to, progress));
    }
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&to)?;
    let copied = v.copy(item, u32::MAX, &mut file, progress);
    if copied.is_err() {
        drop(file);
        let _ = std::fs::remove_file(&to);
    }
    copied
}

fn forbidden(c: char) -> bool {
    c.is_control() || r#"\/:*?"<>|"#.contains(c)
}

/// A name from the drive as one for the computer.
fn plain(name: &str) -> String {
    let n = name.replace(forbidden, "_");
    if n.trim_matches(['.', ' ']).is_empty() { "_".repeat(n.len()) } else { n }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("xe-boot-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    fn look(home: &Path, s: &Settings, on: bool) -> Vec<Drive> {
        let inside: Vec<_> = s.attached(home).into_iter().chain(s.usb(home)).collect();
        super::look(home, s, on.then_some(&inside), || None)
    }

    /// Lay a USB drive out as the console does it, with this much storage and without
    /// what the console signs.
    pub(crate) fn lay_out(path: &Path, gib: u32) {
        const CLUSTER: u32 = 128 * 512;
        const TABLE: u64 = 32;
        const TABLE_SECTORS: u64 = 4096;
        const STORAGE_TABLE: (u32, u32) = (4, 0x12_0000);
        let at = |cluster: u32| TABLE + TABLE_SECTORS + (cluster as u64 - 2) * 128;
        let mut d = DiskImage::open(path, false).unwrap();
        let mut boot = [0; 512];
        (boot[12], boot[13], boot[14], boot[16]) = (2, 128, TABLE as u8, 1);
        boot[36..40].copy_from_slice(&(TABLE_SECTORS as u32).to_le_bytes());
        boot[44] = 2;
        boot[82..87].copy_from_slice(b"FAT32");
        boot[510..].copy_from_slice(&[0x55, 0xAA]);
        d.write(0, &boot).unwrap();

        let mut links = vec![0; TABLE_SECTORS as usize * 512];
        let mut entry = |name: &str, folder: bool, (first, bytes): (u32, u32)| {
            let count = bytes.div_ceil(CLUSTER).max(1);
            for c in first..first + count {
                let to = if c + 1 == first + count { 0x0FFF_FFFF } else { c + 1 };
                links[c as usize * 4..][..4].copy_from_slice(&to.to_le_bytes());
            }
            let mut e = [0; 64];
            (e[0], e[11], e[43]) = (0x41, 0x0F, if folder { 0x10 } else { 0x20 });
            for (at, c) in [1, 3, 5, 7, 9, 14, 16, 18].into_iter().zip(name.bytes()) {
                e[at] = c;
            }
            e[32] = b'S';
            let [a, b, c, d] = first.to_le_bytes();
            (e[58], e[59], e[52], e[53]) = (a, b, c, d);
            e[60..].copy_from_slice(&bytes.to_le_bytes());
            e
        };
        entry("", true, (2, 0));
        let mut root = [0; 512];
        root[..64].copy_from_slice(&entry("Xbox360", true, (3, 0)));
        let mut files = entry("Data0001", false, STORAGE_TABLE).to_vec();
        for n in 0..gib {
            files.extend(entry(&format!("Data{:04}", n + 2), false, (100 + n * 0x4000, 1 << 30)));
        }
        files.resize(files.len().next_multiple_of(512), 0);
        d.write(at(2), &root).unwrap();
        d.write(at(3), &files).unwrap();
        d.write(TABLE, &links).unwrap();

        let mut header = [0; 512];
        header[..16].copy_from_slice(b"XTAF\0\0\0\x01\0\0\0\x80\0\0\0\x01");
        d.write(at(STORAGE_TABLE.0), &header).unwrap();
        let mut table = [0; 512];
        table[..8].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xF8, 0xFF, 0xFF, 0xFF, 0xFF]);
        d.write(at(STORAGE_TABLE.0) + 8, &table).unwrap();
        d.write(at(100), &[0xFF; CLUSTER as usize]).unwrap();
    }

    #[test]
    fn a_console_does_not_get_a_usb_drive_that_its_dashboard_calls_unformatted() {
        let home = folder("too-large");
        let [large, small] = ["Large", "Small"].map(|n| make(&usual_folder(&home), n, 32, true).unwrap());
        lay_out(&large, 17);
        lay_out(&small, 16);
        connect(&home, &large).unwrap();
        let s = connect(&home, &small).unwrap();
        for dashboard in [None, Some(16113), Some(16202), Some(17559)] {
            assert_eq!(plugged(&home, &s, || dashboard), (vec![large.clone(), small.clone()], vec![]));
        }
        for dashboard in [9199, 15574, 16091] {
            assert_eq!(plugged(&home, &s, || Some(dashboard)), (vec![small.clone()], vec![large.clone()]));
        }

        for inside in [None, Some(std::slice::from_ref(&small))] {
            let list = super::look(&home, &s, inside, || Some(9199));
            let seen: Vec<_> = list.into_iter().map(|d| (d.name, d.attached, d.unread_by)).collect();
            assert_eq!(seen, [("Large".into(), true, Some(9199)), ("Small".into(), true, None)]);
        }
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_new_drive_is_formatted_listed_and_gives_its_files_back() {
        let home = folder("drives");
        assert!(make(&usual_folder(&home), "a/b", 20, false).is_err());
        assert!(make(&usual_folder(&home), "Mine", 1, false).is_err());
        let path = make(&usual_folder(&home), "Mine", 20, false).unwrap();
        assert!(make(&usual_folder(&home), "Mine", 20, false).is_err(), "never replaces one");
        assert_eq!(known(&home, &Settings::default()), [path.clone()]);

        {
            let mut disk = DiskImage::open(&path, false).unwrap();
            assert!(matches!(look_into(&path).1, State::InUse));
            let mut v = Volume::open(&mut disk).unwrap();
            let dir = v.make_directory(&["Content", "Deep.data"], &fatx::SOME_DAY).unwrap();
            v.add_file(dir, "more", b"hello", &fatx::SOME_DAY).unwrap();
            let dir = v.make_directory(&["Content"], &fatx::SOME_DAY).unwrap();
            v.add_file(dir, "Deep", b"abc", &fatx::SOME_DAY).unwrap();
            v.commit().unwrap();
        }
        let State::Ready { files, .. } = look_into(&path).1 else { panic!("not ready") };
        assert_eq!(
            files.iter().map(|n| (n.name.as_str(), n.inside.is_some())).collect::<Vec<_>>(),
            [("name.txt", false), ("Content", true)]
        );
        assert_eq!(files[1].bytes, 8);

        let mut told = Vec::new();
        let file = ["Content".to_string(), "Deep".to_string()];
        copy_out(&path, &file, &home, |n, all| told.push((n, all))).unwrap();
        assert_eq!(std::fs::read(home.join("Deep")).unwrap(), b"abc");
        assert_eq!(std::fs::read(home.join("Deep.data/more")).unwrap(), b"hello", "the rest of its data comes along");
        assert_eq!(told.last(), Some(&(8, 8)));
        assert!(copy_out(&path, &file, &home, |_, _| ()).is_err(), "never replaces a file");
        assert!(copy_out(&path, &["Gone".to_string()], &home, |_, _| ()).is_err());
        assert_eq!([plain(".."), plain("a:b"), plain("save.dat")], ["__", "a_b", "save.dat"]);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_folder_of_the_computer_goes_on_a_drive_and_comes_back() {
        let home = folder("copy-in");
        let drive = make(&usual_folder(&home), "Mine", 20, false).unwrap();
        let app = home.join("App");
        std::fs::create_dir_all(app.join("Media/empty")).unwrap();
        std::fs::write(app.join("default.xex"), [7; 40_000]).unwrap();
        std::fs::write(app.join("Media/a.txt"), b"abc").unwrap();
        copy_in(&drive, &app).unwrap();
        assert!(copy_in(&drive, &app).is_err(), "never replaces one");

        let back = home.join("back");
        std::fs::create_dir_all(&back).unwrap();
        copy_out(&drive, &["App".to_string()], &back, |_, _| ()).unwrap();
        assert_eq!(std::fs::read(back.join("App/default.xex")).unwrap(), [7; 40_000]);
        assert_eq!(std::fs::read(back.join("App/Media/a.txt")).unwrap(), b"abc");
        assert!(back.join("App/Media/empty").is_dir());

        let bad = home.join("Bad");
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(bad.join("fine"), b"").unwrap();
        std::fs::write(bad.join("x".repeat(43)), b"").unwrap();
        assert!(copy_in(&drive, &bad).is_err());
        let mut deep = home.join("Deep");
        (0..30).for_each(|_| deep.push("d"));
        std::fs::create_dir_all(&deep).unwrap();
        assert!(copy_in(&drive, &home.join("Deep")).is_err(), "nothing could list it");
        assert!(drive_name(Path::new("Track 1: Intro?.mp3")).is_err());
        let State::Ready { files, .. } = look_into(&drive).1 else { panic!("not ready") };
        assert!(files.iter().all(|f| f.name != "Bad" && f.name != "Deep"), "all or nothing");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_hard_drive_grows_with_everything_on_it() {
        let home = folder("grow");
        let drive = make(&usual_folder(&home), "Mine", 20, false).unwrap();
        let app = home.join("App");
        std::fs::create_dir_all(&app).unwrap();
        let data: Vec<u8> = (0..3_000_000u32).map(|n| (n / 251 + n) as u8).collect();
        std::fs::write(app.join("data"), &data).unwrap();
        copy_in(&drive, &app).unwrap();
        let State::Ready { bytes: before, .. } = look_into(&drive).1 else { panic!("not ready") };

        assert!(grow(&drive, 20, |_, _| ()).is_err(), "not larger");
        assert!(grow(&drive, 2001, |_, _| ()).is_err());
        let mut told = (0, 1);
        grow(&drive, 500, |done, all| told = (done, all)).unwrap();
        assert_eq!(told.0, told.1);

        let State::Ready { bytes, free, .. } = look_into(&drive).1 else { panic!("not ready") };
        assert!(bytes > 490 * GB && bytes > before && free > bytes - 4_000_000);
        copy_in(&drive, &home.join("App/data")).unwrap();
        let back = home.join("back");
        std::fs::create_dir_all(&back).unwrap();
        for path in [&["App".to_string()][..], &["data".to_string()]] {
            copy_out(&drive, path, &back, |_, _| ()).unwrap();
        }
        assert!(std::fs::read(back.join("App/data")).unwrap() == data);
        assert!(std::fs::read(back.join("data")).unwrap() == data);
        assert_eq!(images(&usual_folder(&home)).collect::<Vec<_>>(), [drive]);
        assert_eq!(std::fs::read_dir(usual_folder(&home)).unwrap().count(), 1, "nothing is left over");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn the_console_takes_one_hard_drive_and_two_usb_drives() {
        let home = folder("connect");
        let all = usual_folder(&home);
        assert!(make(&all, "Large", 64, true).is_err(), "more than the console uses");
        let hard = ["A", "B"].map(|n| make(&all, n, 20, false).unwrap());
        let usb = ["C", "D", "E"].map(|n| make(&all, n, 8, true).unwrap());
        for d in hard.iter().chain(&usb[..2]).chain(&usb[..1]) {
            connect(&home, d).unwrap();
        }
        assert!(connect(&home, &usb[2]).is_err());
        let s = Settings::load(&home).0;
        assert_eq!((s.attached(&home), s.usb(&home)), (Some(hard[1].clone()), usb[..2].to_vec()));
        let list = look(&home, &s, false);
        let seen: Vec<_> = list.iter().map(|d| (d.name.as_str(), d.attached, d.usb, d.gb)).collect();
        assert_eq!(
            seen,
            [("B", true, false, 20), ("C", true, true, 8), ("D", true, true, 8), ("A", false, false, 20), ("E", false, true, 8)]
        );
        assert!(matches!(list[1].state, State::Blank));
        assert!(format(&usb[0]).is_err() && grow(&usb[0], 32, |_, _| ()).is_err(), "only the console can");
        assert!(look(&home, &s, true)[1].usb, "known without looking into it");

        disconnect(&home, &usb[0]).unwrap();
        assert_eq!(connect(&home, &usb[0]).unwrap().usb, s.usb, "in the same ports as before");

        disconnect(&home, &usb[0]).unwrap();
        unlink(&home, &usb[1]).unwrap();
        let s = connect(&home, &usb[2]).unwrap();
        assert_eq!((s.attached(&home), s.usb(&home)), (Some(hard[1].clone()), usb[2..].to_vec()));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_console_that_is_on_takes_a_usb_drive_or_says_why_not() {
        let home = folder("plug");
        let all = usual_folder(&home);
        let hard = make(&all, "Hard", 20, false).unwrap();
        let usb = ["A", "B", "C"].map(|n| make(&all, n, 32, true).unwrap());
        let plug = |drive: &Path, inside: &[PathBuf]| super::plug(drive, inside, false, Some(&home), || Some(9199));

        let a = plug(&usb[0], &[]).unwrap();
        assert_eq!(a.path, usb[0]);
        assert_eq!(Settings::load(&home).0.usb(&home), usb[..1]);
        assert_eq!(spare_usb(&home), usb[1..], "neither hard drives nor one that a console has");

        let missing = all.join("Gone.img");
        let damaged = all.join("Damaged.img");
        std::fs::write(&damaged, [0; 4096]).unwrap();
        lay_out(&usb[1], 17);
        for (drive, inside, why) in [
            (&usb[0], &usb[..1], "A is connected already."),
            (&usb[0], &[], "A is in use by another window of xbox-eos."),
            (&missing, &[], "Gone is not where it was."),
            (&damaged, &[], "Damaged cannot be used: "),
            (&hard, &[], "Hard is a hard drive. Turn the console off to change that."),
            (&usb[1], &[], "Dashboard 9199 cannot read B."),
            (&usb[2], &usb[..2], "The console takes 2 USB drives at a time."),
        ] {
            let said = plug(drive, inside).err().unwrap();
            assert!(said.why.starts_with(why), "{said:?}");
            assert_eq!(said.in_use, why.contains("in use"));
        }
        assert_eq!(Settings::load(&home).0.usb(&home), usb[..1], "as it was");

        drop(a);
        assert!(super::plug(&usb[2], &[], false, None, || None).is_ok());
        assert_eq!(Settings::load(&home).0.usb(&home), usb[..1], "the settings have no say in this console");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_drive_from_anywhere_is_listed_once_a_console_that_is_on_had_it() {
        let home = folder("plug-anywhere");
        let elsewhere = make(&home.join("elsewhere"), "Away", 8, true).unwrap();
        let removed = make(&usual_folder(&home), "Removed", 8, true).unwrap();
        unlink(&home, &removed).unwrap();
        for drive in [&elsewhere, &removed] {
            assert!(spare_usb(&home).is_empty());
            drop(plug(drive, &[], false, Some(&home), || None).unwrap());
            disconnect(&home, drive).unwrap();
            assert_eq!(spare_usb(&home), std::slice::from_ref(drive));
            unlink(&home, drive).unwrap();
        }
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_usb_drive_without_the_consoles_own_storage_is_not_called_blank() {
        let home = folder("plain");
        let path = make(&usual_folder(&home), "Stick", 8, true).unwrap();
        lay_out(&path, 1);
        // An empty root folder.
        DiskImage::open(&path, false).unwrap().write(32 + 4096, &[0; 512]).unwrap();
        assert!(matches!(look_into(&path).1, State::Plain));
        let s = connect(&home, &path).unwrap();
        assert_eq!(plugged(&home, &s, || Some(17559)), (vec![path], vec![]));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_new_console_gets_one_drive_and_it_is_left_alone_while_on() {
        let home = folder("first-drive");
        make_first(&home).unwrap();
        make_first(&home).unwrap();
        let s = Settings::load(&home).0;
        let all = look(&home, &s, false);
        assert!(matches!(&all[..], [Drive { attached: true, state: State::Ready { .. }, .. }]));
        assert!(matches!(look(&home, &s, true)[0].state, State::InUse));

        let elsewhere = home.join("gone").join("away.img");
        let s = link(&home, std::slice::from_ref(&elsewhere)).unwrap();
        assert_eq!(look(&home, &s, false).len(), 2);
        assert!(unlink(&home, &elsewhere).unwrap().unlinked.is_empty(), "nothing would find it again");

        Settings::change(&home, |s| s.attach(&home, None)).unwrap();
        make_first(&home).unwrap();
        assert_eq!(Settings::load(&home).0.drive, None, "taking it out is a choice");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_first_drive_that_failed_is_made_the_next_time() {
        let home = folder("first-drive-again");
        // What a try that could not make the drive leaves.
        std::fs::create_dir_all(usual_folder(&home)).unwrap();
        make(&usual_folder(&home), "USB drive", 8, true).unwrap();
        make_first(&home).unwrap();
        let all = look(&home, &Settings::load(&home).0, false);
        assert!(matches!(&all[..], [Drive { attached: true, state: State::Ready { .. }, .. }, Drive { usb: true, .. }]));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn an_unlinked_drive_keeps_its_file_and_can_come_back() {
        let home = folder("unlink-drive");
        make_first(&home).unwrap();
        let drive = Settings::load(&home).0.attached(&home).unwrap();
        let s = unlink(&home, &drive).unwrap();
        assert!(look(&home, &s, false).is_empty() && s.drive.is_none());
        assert!(drive.exists());
        assert_eq!(new_name(&usual_folder(&home), false), "Hard drive 2");
        assert_eq!(new_name(&usual_folder(&home), true), "USB drive");

        let s = link(&home, std::slice::from_ref(&drive)).unwrap();
        assert!(matches!(&look(&home, &s, false)[..], [d] if d.path == drive && !d.attached));
        assert!(s.drives.is_empty() && s.unlinked.is_empty());
        std::fs::remove_dir_all(&home).unwrap();
    }
}
