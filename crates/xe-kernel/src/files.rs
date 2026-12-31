//! Devices with files, and what their paths stand for.

use std::collections::{BTreeMap, VecDeque};

use xe_machine::disc::BLOCK;
use xe_machine::disc_volume::{self, Volume};
use xe_machine::disk_image::SECTOR;
use xe_machine::fatx::STORAGE;
use xe_machine::tray::state::CLOSED;

use crate::drive::Drive;
use crate::installed::{self, Installed};
use crate::kernel::{Kernel, status};
use crate::objects::{Body, PERMANENT};
use crate::package::{self, Package};
use crate::plugs::disk;
use crate::storage::{Res, Row, Storage, name_bytes};
use crate::update::Update;
use crate::xex;

/// Names that stand for others from the start.
const LINKS: [(&str, &str); 1] = [("\\systemroot", "\\Device\\Flash")];
/// What asking for a device that is not there answers. Observed on a console
/// without any of them.
const ABSENT: [(&str, u32); 3] = [
    ("\\device\\mu", status::DEVICE_REMOVED),
    ("\\device\\mass", status::DEVICE_REMOVED),
    ("\\device\\hddvdrom", status::DEVICE_NOT_READY),
];
/// Devices that have a name even when they are not plugged in.
const DEVICES: [(&str, u32); 2] = [("\\device\\hddvdrom", status::DEVICE_NOT_READY), ("\\device\\builtinmusfc", status::DEVICE_REMOVED)];
const DEVICE_SIZE: u32 = 0x40;
/// Bytes in one of [`Pages`].
const PAGE: u64 = 0x1000;
/// Tells who asks when an accessory has to prove that it is a real one.
pub const DEVICE_AUTH: &str = "\\device\\deviceauth";
pub const DISC_DRIVE: &str = "\\device\\cdrom0";
pub const FLASH: &str = "\\device\\flash";
/// What a part is in.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Whole {
    HardDrive,
    /// The USB drive in this port.
    Usb(usize),
    /// The files on that with the console's storage, one after the other.
    Files(usize),
}
/// A part of a drive, whose path without a backslash behind it is the part
/// itself, and with one the volume in it.
pub(crate) struct Part {
    pub path: &'static str,
    pub on: Whole,
    /// In bytes from the start of what it is in.
    start: u64,
    /// None if it takes the rest of that.
    size: Option<u64>,
}
impl Part {
    const fn new(on: Whole, path: &'static str, start: u64, size: Option<u64>) -> Part {
        Part { path, on, start, size }
    }
}
/// The hard drive has all of the drive, two parts that games use as they like
/// (the first is in front of the second in the Free60 wiki's description of
/// FATX, the rest was observed), some for the system, of which one is around
/// others, and the one with games, saves and profiles. A USB drive has a volume
/// with files, and those have the parts of a console's drive (observed).
pub(crate) const PARTS: [Part; 18] = [
    Part::new(Whole::HardDrive, "\\device\\harddisk0\\partition0", 0, None),
    Part::new(Whole::HardDrive, "\\device\\harddisk0\\cache0", 0x8_0000, Some(0x8000_0000)),
    Part::new(Whole::HardDrive, "\\device\\harddisk0\\cache1", 0x8008_0000, Some(0x8000_0000)),
    Part::new(Whole::HardDrive, "\\device\\harddisk0\\dumppartition", 0x1_0008_0000, Some(0x20E3_0000)),
    Part::new(Whole::HardDrive, "\\device\\harddisk0\\systemurlcachepartition", 0x1_0008_0000, Some(0x600_0000)),
    Part::new(Whole::HardDrive, "\\device\\harddisk0\\titleurlcachepartition", 0x1_0608_0000, Some(0x200_0000)),
    Part::new(Whole::HardDrive, "\\device\\harddisk0\\systemauxpartition", 0x1_18EB_0000, Some(0x800_0000)),
    Part::new(Whole::HardDrive, "\\device\\harddisk0\\partition1", STORAGE, None),
    Part::new(Whole::Usb(0), "\\device\\mass0", 0, None),
    Part::new(Whole::Files(0), "\\device\\mass0partitionfile\\storagesystem", 0x800_0400, Some(0x400_0000)),
    Part::new(Whole::Files(0), "\\device\\mass0partitionfile\\systemurlcachepartition", 0xC00_0400, Some(0x600_0000)),
    Part::new(Whole::Files(0), "\\device\\mass0partitionfile\\systemextpartition", 0x1200_0400, Some(0xCE3_0000)),
    Part::new(Whole::Files(0), "\\device\\mass0partitionfile\\storage", 0x2000_0000, None),
    Part::new(Whole::Usb(1), "\\device\\mass1", 0, None),
    Part::new(Whole::Files(1), "\\device\\mass1partitionfile\\storagesystem", 0x800_0400, Some(0x400_0000)),
    Part::new(Whole::Files(1), "\\device\\mass1partitionfile\\systemurlcachepartition", 0xC00_0400, Some(0x600_0000)),
    Part::new(Whole::Files(1), "\\device\\mass1partitionfile\\systemextpartition", 0x1200_0400, Some(0xCE3_0000)),
    Part::new(Whole::Files(1), "\\device\\mass1partitionfile\\storage", 0x2000_0000, None),
];
/// The part of the hard drive for programs that the flash memory has no room
/// for, in a folder with their version. The update has them outside of its
/// package. They are shown from there, whatever hard drive there is.
const SYSTEM: &str = "\\device\\harddisk0\\systemextpartition";

/// Bits that describe a file.
pub(crate) mod attribute {
    pub const READ_ONLY: u32 = 1;
    pub const DIRECTORY: u32 = 0x10;
    pub const NORMAL: u32 = 0x80;
}

/// How to open a file, with the numbers of Windows NT.
#[derive(Clone, Copy)]
pub struct How {
    /// What to do if it is there, and if it is not.
    pub disposition: u32,
    pub options: u32,
    /// What it is like if it is made.
    pub attributes: u32,
}

mod disposition {
    pub const SUPERSEDE: u32 = 0;
    pub const OPEN: u32 = 1;
    pub const CREATE: u32 = 2;
    pub const OPEN_IF: u32 = 3;
    pub const OVERWRITE: u32 = 4;
    pub const OVERWRITE_IF: u32 = 5;
}

pub(crate) mod option {
    pub const DIRECTORY: u32 = 1;
    /// To wait for reads and writes until they are done, with or without
    /// calls in the meantime.
    pub const WAIT: u32 = 0x10 | WAIT_QUIETLY;
    pub const WAIT_QUIETLY: u32 = 0x20;
    pub const NO_DIRECTORY: u32 = 0x40;
    pub const DELETE_ON_CLOSE: u32 = 0x1000;
}

/// What opening a file came to.
mod outcome {
    pub const SUPERSEDED: u32 = 0;
    pub const OPENED: u32 = 1;
    pub const CREATED: u32 = 2;
    pub const OVERWRITTEN: u32 = 3;
}

impl How {
    pub fn open(options: u32) -> Self {
        How { disposition: disposition::OPEN, options, attributes: 0 }
    }
}

/// Where the content of a file is.
#[derive(Clone, Default)]
pub enum Data {
    /// It is a directory or a device, and has none.
    #[default]
    None,
    /// In the update, by name: one for the flash memory, or one for the hard
    /// drive.
    Flash(String),
    System(String),
    /// From a block on, on the disc with this number.
    Disc(u32, u32),
    /// The whole disc with this number, without regard to its files.
    WholeDisc(u32),
    /// In the package with this device, by number. It may be a directory.
    Packed(u32, usize),
    /// From a block on, on the installed disc with this device.
    Installed(u32, u32),
    /// In the volume in this part of a drive, by number. It may be a directory.
    Drive(usize, u64),
    /// This part of a drive, without regard to its files.
    Part(usize),
    /// Only a driver that a program brought knows.
    Driven,
}

#[rustfmt::skip]
xe_state::state_enum!(Data {
    None, Flash(name), System(name), Disc(number, block), WholeDisc(number), Packed(device, i), Installed(device, block), Drive(part, i),
    Part(part), Driven,
});

/// A package whose files programs can open, as if it were a device.
#[derive(Default)]
pub struct Mounted {
    /// The path of its device.
    path: String,
    pub package: Package,
    /// The object of the file it is in, and where that is.
    file: u32,
    data: Data,
    about: About,
    /// How large it may become.
    room: u64,
}

xe_state::state!(Mounted { path, package, file, data, about, room });

/// An installed disc whose files programs can open, as if it were a device.
#[derive(Default)]
pub struct MountedDisc {
    /// The path of its device.
    path: String,
    disc: Installed,
    /// The files it is in.
    files: Vec<(Data, About)>,
}

xe_state::state!(MountedDisc { path, disc, files });

/// Pages of the files that packages are in, by the package's device and their number, the
/// one that was used last at the end. A console reads from these when the drive is gone:
/// it still tells the name of a profile that it had read (observed with 17559). The real
/// kernel keeps pages of everything it reads, and which of them go first is not known.
pub(crate) struct Pages {
    /// How many there are at most.
    pub most: usize,
    kept: VecDeque<((u32, u64), Vec<u8>)>,
}

xe_state::state!(Pages { most, kept });

impl Default for Pages {
    fn default() -> Self {
        // As many as a console has at the start (observed).
        Pages { most: 16, kept: VecDeque::new() }
    }
}

impl Pages {
    fn take(&mut self, page: (u32, u64)) -> Option<Vec<u8>> {
        let i = self.kept.iter().position(|k| k.0 == page)?;
        self.kept.remove(i).map(|k| k.1)
    }

    fn keep(&mut self, page: (u32, u64), data: Vec<u8>) {
        self.kept.push_back((page, data));
        self.kept.drain(..self.kept.len().saturating_sub(self.most));
    }
}

/// The file that a package is in.
struct Within<'a> {
    kernel: &'a mut Kernel,
    device: u32,
    data: &'a Data,
    about: &'a About,
}

impl Storage for Within<'_> {
    fn read(&mut self, at: u64, bytes: usize) -> Res<Vec<u8>> {
        let mut out = Vec::with_capacity(bytes);
        while out.len() < bytes {
            let at = at + out.len() as u64;
            let (page, start) = ((self.device, at / PAGE), (at % PAGE) as usize);
            let data = match self.kernel.pages.take(page) {
                Some(data) => data,
                None => self.kernel.read_file(self.data, self.about, page.1 * PAGE, PAGE as usize)?,
            };
            let part = data.get(start..data.len().min(start + bytes - out.len())).unwrap_or_default();
            let end = part.is_empty();
            out.extend_from_slice(part);
            // The file can still grow behind a page that is not full.
            if data.len() == PAGE as usize {
                self.kernel.pages.keep(page, data);
            }
            if end {
                break;
            }
        }
        Ok(out)
    }
    fn write(&mut self, at: u64, data: &[u8]) -> Res<()> {
        for page in at / PAGE..(at + data.len() as u64).div_ceil(PAGE) {
            self.kernel.pages.take((self.device, page));
        }
        self.kernel.write_file(self.data, at, data)
    }
}

/// What programs can ask about a file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct About {
    pub size: u64,
    pub attributes: u32,
    /// When it was made and last written to.
    pub made: u64,
    pub date: u64,
    /// Sizes on its device are rounded up to this.
    pub unit: u64,
}

xe_state::state!(About { size, attributes, made, date, unit });

/// An open file or directory.
#[derive(Default)]
pub struct File {
    pub path: String,
    pub data: Data,
    /// As it was when it was opened; see [`Kernel::about`].
    pub about: About,
    /// Where to go on reading. In a directory that is a number of names.
    pub at: u64,
    /// Which names in a directory a program wants to have listed.
    pub pattern: Option<String>,
    /// The queue that is told when a read is done, and what it is told.
    pub port: Option<(u32, u32)>,
    /// Whether whoever reads or writes waits until that is done.
    pub waits: bool,
    /// The device of a package or an installed disc it is on, which stays as
    /// long as the file is open.
    pub device: Option<u32>,
}

xe_state::state!(File { path, data, about, at, pattern, port, waits, device });

/// Something in a directory.
pub struct Entry {
    pub name: String,
    pub about: About,
}

/// The room on a device: units in all and free, sectors in a unit, and bytes
/// in a sector. Then the name of the way files are kept on it, and how long
/// their names can be, which are from the Xenia project (`disc_image_device.h`,
/// `stfs_container_device.h`).
pub struct Room {
    pub units: u64,
    pub free: u64,
    pub unit: u32,
    pub sector: u32,
    pub kind: &'static str,
    pub longest: u32,
}

/// The disc in the drive.
#[derive(Default)]
pub struct Disc {
    /// Tells it from those before it.
    number: u32,
    id: [u8; 20],
    /// None if it is no disc of a game.
    pub volume: Option<Volume>,
    /// Those its game is for, if it could be read: [`xex::regions`].
    pub regions: Option<u32>,
    mounted: bool,
    /// Whether the drive knows what kind of disc it is.
    pub checked: bool,
}

// The volume is opened again; see [`Kernel::reopen_files`].
xe_state::state!(Disc { number, id, regions, mounted, checked } skip { volume });

/// The regions that the game on a disc is for.
fn disc_regions(volume: &mut Volume) -> Option<u32> {
    let [block, _] = volume.find("default.xex").ok()??;
    xex::regions(|at, size| volume.read_part(block, at as u64, size).ok())
}

fn open_volume(path: &std::path::Path) -> Option<Volume> {
    Volume::open(path).ok().flatten().filter(|v| !v.original_xbox())
}

impl File {
    fn new(path: String, data: Data, about: About) -> Self {
        File { path, data, about, at: 0, pattern: None, port: None, waits: true, device: None }
    }

    /// One that a program's driver has yet to open.
    pub(crate) fn driven(path: String, how: How) -> Self {
        let about = About { size: 0, attributes: attribute::NORMAL, made: 0, date: 0, unit: 1 };
        File { waits: how.options & option::WAIT != 0, ..File::new(path, Data::None, about) }
    }

    pub fn is_directory(&self) -> bool {
        self.about.attributes & attribute::DIRECTORY != 0
    }
}

impl Kernel {
    pub(crate) fn start_files(&mut self) {
        for (link, target) in LINKS {
            self.link(link, target);
        }
        let devices = DEVICES.map(|(name, status)| (name, Body::Absent(status)));
        for (name, body) in devices.into_iter().chain([(DISC_DRIVE, Body::DiscDrive)]) {
            let kind = self.variable(crate::objects::types::DEVICE);
            let at = self.create_object(kind, DEVICE_SIZE, body).unwrap();
            self.name_object(at, Some((name.to_owned(), PERMANENT)));
        }
    }

    /// Have one name stand for another.
    pub fn link(&mut self, link: &str, target: &str) -> bool {
        if self.names.contains_key(&link.to_lowercase()) {
            return false;
        }
        let kind = self.variable(crate::objects::types::LINK);
        let target = target.trim_end_matches('\\').to_owned();
        let Some(at) = self.create_object(kind, 0x10, Body::Link(target)) else { return false };
        self.name_object(at, Some((link.to_owned(), PERMANENT)));
        true
    }

    /// Follow links until a path begins with a device.
    pub fn resolve(&self, path: &str) -> String {
        let mut path = path.to_owned();
        for _ in 0..8 {
            let ends = path.match_indices('\\').map(|(i, _)| i).chain([path.len()]).rev();
            let found = ends.into_iter().find_map(|end| {
                let at = self.names.get(&path[..end].to_lowercase())?;
                match &self.objects.get(at)?.body {
                    Body::Link(target) => Some(target.clone() + &path[end..]),
                    _ => None,
                }
            });
            match found {
                Some(next) => path = next,
                None => break,
            }
        }
        while path.contains("\\\\") {
            path = path.replace("\\\\", "\\");
        }
        path
    }

    /// The path on a device that a path stands for, whether or not that is
    /// there. If it leads to no device, the last directory of names on the way
    /// (observed).
    pub fn translate(&self, path: &str) -> Result<String, &str> {
        const DIRECTORIES: [&str; 4] = ["\\Device\\Harddisk0", "\\Device", "\\System??", "\\??"];
        let known = |path: &str| {
            let path = path.to_lowercase();
            let mut ends = path.match_indices('\\').map(|(i, _)| i).chain([path.len()]);
            ends.any(|end| self.names.contains_key(&path[..end]))
                || part_of(&path).is_some()
                || [SYSTEM, FLASH].iter().any(|device| inside(&path, device).is_some())
                || ABSENT.iter().any(|(device, _)| path.starts_with(device))
        };
        // Behind a name a single backslash means nothing.
        let short = path.strip_suffix('\\').unwrap_or(path);
        let lower = short.to_lowercase();
        let is_device = [FLASH, SYSTEM].contains(&&*lower) || part_of(&lower).is_some_and(|(_, rest)| rest.is_empty());
        let path = self.resolve(if is_device || self.names.contains_key(&lower) { short } else { path });
        if known(&path) {
            return Ok(path);
        }
        let found = DIRECTORIES.into_iter().find(|d| inside(&path.to_lowercase(), &d.to_lowercase()).is_some());
        match found {
            Some(directory) if path.len() <= directory.len() + 1 => Ok(directory.to_owned()),
            found => Err(found.unwrap_or_default()),
        }
    }

    /// Whether a path is that of one of the system's own files.
    pub(crate) fn is_systems(&self, path: &str) -> bool {
        let path = self.resolve(path).to_lowercase();
        [SYSTEM, FLASH].iter().any(|device| inside(&path, device).is_some())
    }

    /// The disc in the drive, if there is one and the tray is closed.
    pub fn disc(&mut self) -> Result<&mut Disc, u32> {
        let closed = self.machine.soc.smc.tray.state == CLOSED;
        let Some(disc) = self.machine.soc.dvd.unit.disc.as_ref().filter(|_| closed) else {
            if self.disc.take().is_some() {
                self.fit_disc();
            }
            return Err(status::NO_MEDIA);
        };
        if self.disc.as_ref().is_none_or(|d| d.id != disc.id) {
            self.discs += 1;
            let (id, mut volume) = (disc.id, open_volume(&disc.path));
            let regions = volume.as_mut().and_then(disc_regions);
            self.disc = Some(Disc { number: self.discs, id, volume, regions, mounted: false, checked: false });
            self.fit_disc();
        }
        Ok(self.disc.as_mut().unwrap())
    }

    /// The first who opens something on a disc has it checked (observed).
    fn mount_disc(&mut self) -> Res<()> {
        let disc = self.disc()?;
        disc.checked |= !disc.mounted;
        disc.mounted = true;
        Ok(())
    }

    /// False if the disc was not mounted.
    pub fn dismount_disc(&mut self) -> bool {
        self.disc().is_ok_and(|disc| std::mem::take(&mut disc.mounted))
    }

    /// The files on the disc in the drive, and the disc's number.
    fn volume(&mut self) -> Result<(u32, &mut Volume), u32> {
        let disc = self.disc()?;
        let number = disc.number;
        disc.volume.as_mut().map(|v| (number, v)).ok_or(status::UNRECOGNIZED_VOLUME)
    }

    /// What the drive knows of the disc in it if there is a game on it.
    pub fn disc_game(&self) -> Option<&xe_machine::game_disc::Game> {
        self.machine.soc.dvd.unit.disc.as_ref()?.game.as_ref()
    }

    /// Blocks of the disc from where its files start, and how many of these are
    /// in the image. That can have more, which is not part of the game.
    fn disc_blocks(&mut self) -> Res<[u64; 2]> {
        let all = self.volume()?.1.blocks();
        Ok(self.disc_game().map_or([all, all], |g| [g.shown(true, 0), g.blocks]).map(u64::from))
    }

    /// Sectors of the drive that a part is on.
    pub fn drive_sectors(&mut self, part: usize) -> Res<u64> {
        disk(&mut self.machine.soc, PARTS[part].on).map(|disk| disk.sectors)
    }

    /// When the game on the disc in the drive was put there. The disc's id is
    /// from before the game, where the discs of many games are the same.
    pub(crate) fn disc_date(&self) -> Option<u64> {
        self.machine.soc.dvd.unit.disc.as_ref().and_then(|d| open_volume(&d.path)).map(|v| v.date)
    }

    /// Where a part starts in what it is in, and its size, in bytes.
    pub fn part_bounds(&mut self, part: usize) -> Res<(u64, u64)> {
        let Part { start, size, on, .. } = PARTS[part];
        Ok((start, self.whole_size(on)?.saturating_sub(start).min(size.unwrap_or(u64::MAX))))
    }

    /// The bytes of a part of a drive.
    fn with_part<T>(&mut self, part: usize, act: impl FnOnce(&mut Row) -> Res<T>) -> Res<T> {
        let parts = &self.place_of(part)?;
        act(&mut Row { disk: disk(&mut self.machine.soc, PARTS[part].on)?, parts })
    }

    /// The files in a part of a drive, and its bytes.
    fn with_drive<T>(&mut self, part: usize, act: impl FnOnce(&mut Drive, &mut dyn Storage) -> Res<T>) -> Res<T> {
        if self.drives[part].is_none() {
            let (made, size) = (self.next_volume(), self.part_bounds(part)?.1);
            self.drives[part] = self.with_part(part, |row| Ok(Drive::open(row, size, made)))?;
        }
        let mut drive = self.drives[part].take().ok_or(status::UNRECOGNIZED_VOLUME)?;
        let result = self.with_part(part, |row| act(&mut drive, row));
        self.drives[part] = Some(drive);
        result
    }

    /// Have everything about files be where a state that is loaded finds it.
    /// Volumes of drives that were unplugged are forgotten.
    pub(crate) fn settle_files(&mut self) -> Res<()> {
        self.notice_drives();
        for part in 0..PARTS.len() {
            let Some(mut drive) = self.drives[part].take() else { continue };
            let settled = self.with_part(part, |row| drive.settle(row));
            if let Err(status::NO_SUCH_DEVICE | status::DEVICE_REMOVED) = settled {
                continue;
            }
            self.drives[part] = Some(drive);
            settled?;
        }
        self.remember_drives();
        Ok(())
    }

    /// After a state was loaded, open what is not in it: the disc and the
    /// volumes of the drives. False if one of those is not there.
    pub(crate) fn reopen_files(&mut self) -> bool {
        // Another disc is found when somebody asks for its files.
        if let (Some(known), Some(disc)) = (&mut self.disc, &self.machine.soc.dvd.unit.disc)
            && known.id == disc.id
        {
            known.volume = open_volume(&disc.path);
        }
        (0..PARTS.len()).all(|part| {
            let Some(mut drive) = self.drives[part].take() else { return true };
            let bounds = self.part_bounds(part);
            let found = bounds.and_then(|(_, size)| self.with_part(part, |row| Ok(drive.reopen(row, size))));
            self.drives[part] = Some(drive);
            found == Ok(true)
        })
    }

    /// A package, and the file that it is in. Nobody else finds the package in
    /// the meantime.
    pub(crate) fn with_package<T>(&mut self, device: u32, act: impl FnOnce(&mut Package, &mut dyn Storage) -> Res<T>) -> Res<T> {
        let mut m = self.packages.remove(&device).ok_or(status::NOT_MOUNTED)?;
        let result = act(&mut m.package, &mut Within { kernel: self, device, data: &m.data, about: &m.about });
        self.packages.insert(device, m);
        result
    }

    fn change_package<T>(&mut self, device: u32, act: impl FnOnce(&mut Package, &mut dyn Storage) -> Res<T>) -> Res<T> {
        self.with_package(device, |p, file| if p.can_change() { act(p, file) } else { Err(status::WRITE_PROTECTED) })
    }

    /// Open what is at a path. Whoever does has to [`Kernel::leave`] it.
    pub fn open(&mut self, path: &str) -> Res<File> {
        self.open_as(path, How::open(0)).map(|(file, _)| file)
    }

    /// Whether somebody who wants to change a file is refused, no matter if it
    /// is there. The bits of `access` are those to write, append, change
    /// attributes, delete and the like (observed one by one).
    pub fn refuses(&self, path: &str, access: u32, how: How) -> bool {
        const CHANGES: u32 = 0x5005_0156;
        let path = self.resolve(path).to_lowercase();
        let makes = !matches!(how.disposition, disposition::OPEN | disposition::OPEN_IF);
        let on_disc = path.starts_with(DISC_DRIVE) || self.on_installed(&path).is_some();
        on_disc && access & CHANGES != 0 || makes && (on_disc || path.starts_with(FLASH))
    }

    /// Why nothing can be opened at a path that leads to no device (observed).
    fn no_device(&self, path: &str) -> u32 {
        match self.translate(path) {
            Err(known) if path[known.len()..].trim_start_matches('\\').contains('\\') => status::OBJECT_PATH_NOT_FOUND,
            Err(_) => status::OBJECT_NAME_NOT_FOUND,
            Ok(_) => status::OBJECT_TYPE_MISMATCH,
        }
    }

    /// Open or make a file. Also returns which of these it was.
    pub fn open_as(&mut self, path: &str, how: How) -> Res<(File, u32)> {
        let whole = self.resolve(path);
        let path = whole.to_lowercase();
        if !path.starts_with("\\device\\") {
            return Err(self.no_device(&path));
        }
        let make = !matches!(how.disposition, disposition::OPEN | disposition::OVERWRITE);
        let (file, made) = match self.look(&path) {
            Err(status::OBJECT_NAME_NOT_FOUND) if make => (self.make(&whole, &path, how)?, true),
            found => (found?, false),
        };
        let prepared = if made { Ok(outcome::CREATED) } else { self.prepare(&file, how) };
        let prepared = prepared.and_then(|outcome| {
            if how.options & option::DELETE_ON_CLOSE != 0 {
                self.doom(&file.data, true)?;
            }
            Ok(outcome)
        });
        match prepared {
            Ok(outcome) => {
                let waits = how.options & option::WAIT != 0;
                Ok((File { about: self.about(&file.data, file.about), waits, ..file }, outcome))
            }
            Err(e) => {
                self.leave(&file.data);
                Err(e)
            }
        }
    }

    /// Do with a file that is there what somebody wants who opens it.
    fn prepare(&mut self, file: &File, how: How) -> Res<u32> {
        // A device can be opened as either.
        let device = [DISC_DRIVE, FLASH].contains(&&*file.path)
            || matches!(file.data, Data::Part(_))
            || self.packaged(&file.path).or(self.on_installed(&file.path)).is_some_and(|p| p.1.is_empty());
        if !device && how.options & option::DIRECTORY != 0 && !file.is_directory() {
            return Err(status::NOT_A_DIRECTORY);
        }
        if !device && how.options & option::NO_DIRECTORY != 0 && file.is_directory() {
            return Err(status::FILE_IS_A_DIRECTORY);
        }
        let outcome = match how.disposition {
            disposition::CREATE => return Err(status::OBJECT_NAME_COLLISION),
            disposition::SUPERSEDE => outcome::SUPERSEDED,
            disposition::OVERWRITE | disposition::OVERWRITE_IF => outcome::OVERWRITTEN,
            _ => return Ok(outcome::OPENED),
        };
        self.resize(&file.data, 0).map(|()| outcome)
    }

    /// Make a file or directory. `path` is `whole` in lower case.
    fn make(&mut self, whole: &str, path: &str, how: How) -> Res<File> {
        let (now, folder) = (self.date(), how.options & option::DIRECTORY != 0);
        let data = if let Some((device, name)) = self.packaged(path) {
            let name = &whole[path.len() - name.len()..];
            let file = self.change_package(device, |p, file| {
                let made = p.create(name, folder, now, file)?;
                p.enter(made).map(|()| made)
            });
            Data::Packed(device, file?)
        } else if let Some((part, name)) = part_of(path) {
            let name = &whole[path.len() - name.len()..];
            Data::Drive(part, self.with_drive(part, |d, disk| d.create(disk, name, folder, how.attributes, now))?)
        } else if inside(path, SYSTEM).is_some() {
            return Err(status::WRITE_PROTECTED);
        } else {
            return Err(status::OBJECT_NAME_NOT_FOUND);
        };
        let about = self.about(&data, self.nothing());
        Ok(File::new(path.to_owned(), data, about))
    }

    /// What is known about a device.
    fn nothing(&self) -> About {
        About { size: 0, attributes: attribute::DIRECTORY, made: self.epoch, date: self.epoch, unit: BLOCK as u64 }
    }

    /// What there is to know about an open file now. `about` is what it was
    /// when it was opened.
    pub fn about(&self, data: &Data, about: About) -> About {
        let now = match *data {
            Data::Packed(device, i) => self.packages.get(&device).and_then(|m| m.package.entry(i).ok()).map(in_package),
            Data::Drive(part, i) => self.drives[part].as_ref().and_then(|d| d.about(i).ok()),
            _ => None,
        };
        now.unwrap_or(about)
    }

    /// Close what was opened.
    pub fn leave(&mut self, data: &Data) {
        let left = match *data {
            Data::Packed(device, i) if self.packages.contains_key(&device) => self.with_package(device, |p, file| p.leave(i, file)),
            Data::Drive(part, i) => self.with_drive(part, |d, disk| d.leave(disk, i)),
            _ => Ok(()),
        };
        if let Err(e) = left {
            self.note(format!("a file was not closed well: {e:#x}"));
        }
    }

    /// Have an open file go away when it is closed, or stay after all.
    pub fn doom(&mut self, data: &Data, doomed: bool) -> Res<()> {
        match *data {
            Data::Packed(device, i) => self.change_package(device, |p, _| p.doom(i, doomed)),
            Data::Drive(part, i) => self.with_drive(part, |d, disk| d.doom(disk, i, doomed)),
            _ => Err(status::WRITE_PROTECTED),
        }
    }

    pub fn resize(&mut self, data: &Data, size: u64) -> Res<()> {
        match *data {
            Data::Packed(device, i) => self.change_package(device, |p, file| p.resize(i, size, file)),
            Data::Drive(part, i) => self.with_drive(part, |d, disk| d.resize(disk, i, size)),
            _ => Err(status::WRITE_PROTECTED),
        }
    }

    /// Give an open file another path on its device. Returns that as files
    /// have it. On a drive, a file that is there already goes if `replace` says
    /// so.
    pub fn rename(&mut self, data: &Data, path: &str, replace: bool) -> Res<String> {
        let whole = self.resolve(path);
        let path = whole.to_lowercase();
        let packaged = self.packaged(&path).map(|(device, name)| (device, name.len()));
        match *data {
            Data::Packed(device, i) => {
                let (_, length) = packaged.filter(|p| p.0 == device).ok_or(status::NOT_SAME_DEVICE)?;
                self.change_package(device, |p, file| p.rename(i, &whole[path.len() - length..], file))?;
            }
            Data::Drive(part, i) => {
                let name = inside(&path, PARTS[part].path).ok_or(status::NOT_SAME_DEVICE)?;
                self.with_drive(part, |d, disk| d.rename(disk, i, &whole[path.len() - name.len()..], replace))?;
            }
            _ => return Err(status::WRITE_PROTECTED),
        }
        Ok(path)
    }

    /// Change what is known about an open file: attributes, and when it was
    /// made, written and read. None leaves something as it is.
    pub fn change(&mut self, data: &Data, attributes: Option<u32>, dates: [Option<u64>; 3]) -> Res<()> {
        match *data {
            Data::Packed(device, i) => self.change_package(device, |p, file| p.set_dates(i, [dates[0], dates[1]], file)),
            Data::Drive(part, i) => self.with_drive(part, |d, disk| d.change(disk, i, attributes, dates)),
            _ => Err(status::WRITE_PROTECTED),
        }
    }

    /// Write to an open file, which grows if needed.
    pub fn write_file(&mut self, data: &Data, from: u64, bytes: &[u8]) -> Res<()> {
        let now = self.date();
        match *data {
            Data::None => Err(status::INVALID_DEVICE_REQUEST),
            Data::Packed(device, i) => self.change_package(device, |p, file| p.write(i, from, bytes, now, file)),
            Data::Drive(part, i) => self.with_drive(part, |d, disk| d.write(disk, i, from, bytes, now)),
            Data::Part(part) => {
                let (_, size) = self.part_bounds(part)?;
                if from.checked_add(bytes.len() as u64).is_none_or(|end| end > size) {
                    return Err(status::INVALID_PARAMETER);
                }
                self.with_part(part, |row| row.write(from, bytes))
            }
            _ => Err(status::WRITE_PROTECTED),
        }
    }

    /// Have what was written be on the user's drive for good.
    pub fn flush(&mut self, data: &Data) -> Res<()> {
        match *data {
            Data::Drive(part, _) | Data::Part(part) => {
                let disk = disk(&mut self.machine.soc, PARTS[part].on)?;
                disk.flush().map_err(|_| status::DEVICE_DATA_ERROR)
            }
            _ => Ok(()),
        }
    }

    /// Open what is at a path in lower case.
    fn look(&mut self, path: &str) -> Res<File> {
        let (path, nothing) = (path.to_owned(), self.nothing());
        if path == DEVICE_AUTH {
            return Ok(File::new(path, Data::None, nothing));
        }
        if let Some(name) = path.strip_prefix(DISC_DRIVE) {
            if self.mount_disc().is_err() {
                // Only the drive itself is there (observed).
                let drive = File::new(path.clone(), Data::WholeDisc(0), nothing);
                return if name.is_empty() { Ok(drive) } else { Err(status::NO_MEDIA) };
            }
            let [blocks, _] = self.disc_blocks()?;
            let (number, volume) = self.volume()?;
            if name.is_empty() {
                // Without a backslash it is the device, not its root folder.
                return Ok(File::new(path, Data::WholeDisc(number), About { size: blocks * BLOCK as u64, ..nothing }));
            }
            let entry = there(name, |name| volume.entry(name).map_err(|_| status::DEVICE_DATA_ERROR))?;
            let data = if entry.is_folder() { Data::None } else { Data::Disc(number, entry.place[0]) };
            let about = on_disc(&entry, volume.date);
            return Ok(File::new(path, data, about));
        }
        if let Some((device, name)) = self.on_installed(&path) {
            if name.is_empty() {
                return Ok(File::new(path, Data::None, nothing));
            }
            let (entry, date) = self.with_installed(device, |d, read| Ok((there(name, |name| d.entry(name, read))?, d.date)))?;
            let data = if entry.is_folder() { Data::None } else { Data::Installed(device, entry.place[0]) };
            return Ok(File::new(path, data, on_disc(&entry, date)));
        }
        if let Some((device, name)) = self.packaged(&path) {
            let package = &mut self.packages.get_mut(&device).unwrap().package;
            let found = package.find(name).ok_or(status::OBJECT_NAME_NOT_FOUND)?;
            let Some(i) = found else { return Ok(File::new(path, Data::None, nothing)) };
            package.enter(i)?;
            let about = in_package(package.entry(i)?);
            return Ok(File::new(path, Data::Packed(device, i), about));
        }
        if let Some((part, name)) = part_of(&path) {
            if name.is_empty() {
                let (_, size) = self.part_bounds(part)?;
                let about = About { size, attributes: attribute::NORMAL, unit: SECTOR as u64, ..nothing };
                return Ok(File::new(path, Data::Part(part), about));
            }
            let (i, about) = self.with_drive(part, |d, disk| {
                let i = d.find(disk, name)?;
                Ok((i, d.about(i)?))
            })?;
            return Ok(File::new(path, Data::Drive(part, i), about));
        }
        if let Some(name) = inside(&path, SYSTEM) {
            let name = name.trim_matches('\\');
            let first = self.system_files(name).next();
            let (data, about) = match first.ok_or(status::OBJECT_NAME_NOT_FOUND)? {
                ("", data) => (Data::System(self.system_paths[name].clone()), self.in_flash(data)),
                _ => (Data::None, nothing),
            };
            return Ok(File::new(path, data, about));
        }
        let Some(name) = path.strip_prefix(FLASH) else {
            return Err(ABSENT.iter().find(|a| path.starts_with(a.0)).map_or_else(|| self.no_device(&path), |a| a.1));
        };
        let name = name.trim_start_matches('\\');
        if name.is_empty() {
            return Ok(File::new(path, Data::None, nothing));
        }
        // It has no folders.
        if name.contains('\\') {
            return Err(status::OBJECT_NAME_INVALID);
        }
        let data = self.update.flash.get(name).ok_or(status::OBJECT_NAME_NOT_FOUND)?;
        let (data, about) = (Data::Flash(name.to_owned()), self.in_flash(data));
        Ok(File::new(path, data, about))
    }

    /// The device of the package a path leads into, and what is left of it.
    pub(crate) fn packaged<'a>(&self, path: &'a str) -> Option<(u32, &'a str)> {
        self.packages.iter().find_map(|(&at, m)| Some((at, inside(path, &m.path)?)))
    }

    /// Have the files in a package be on a device: the object at `at`, which
    /// has that name.
    pub fn mount(&mut self, at: u32, path: &str, file: u32, start: u64, room: u64, descriptor: &[u8; package::DESCRIPTOR]) -> Res<()> {
        let (file, data, about) = self.file(file).map(|(at, f)| (at, f.data.clone(), f.about))?;
        // The device before it at this address may have been of another package.
        self.pages.kept.retain(|k| k.0.0 != at);
        let package = Package::open(descriptor, start, &mut Within { kernel: self, device: at, data: &data, about: &about })?;
        self.reference(file);
        self.packages.insert(at, Mounted { path: path.to_lowercase(), package, file, data, about, room });
        Ok(())
    }

    /// The device of the installed disc a path leads into, and what is left of
    /// it.
    pub(crate) fn on_installed<'a>(&self, path: &'a str) -> Option<(u32, &'a str)> {
        self.installed.iter().find_map(|(&at, m)| Some((at, inside(path, &m.path)?)))
    }

    /// An installed disc, and what reads the files it is in.
    fn with_installed<T>(&mut self, device: u32, act: impl FnOnce(&mut Installed, &mut installed::Read) -> Res<T>) -> Res<T> {
        let mut m = self.installed.remove(&device).ok_or(status::NOT_MOUNTED)?;
        let result = act(&mut m.disc, &mut |file, at, bytes| {
            let (data, about) = m.files.get(file).ok_or(status::DISK_CORRUPT)?;
            self.read_file(data, about, at, bytes)
        });
        self.installed.insert(device, m);
        result
    }

    /// Have the files on an installed disc be on a device: the object at `at`,
    /// which has that name. The disc is in the files in `folder`.
    pub fn mount_installed(&mut self, at: u32, path: &str, folder: &str, descriptor: &[u8; installed::DESCRIPTOR]) -> Res<()> {
        self.installed.insert(at, MountedDisc { path: path.to_lowercase(), disc: Installed::new(descriptor), files: Vec::new() });
        let opened = self.open_installed(at, folder);
        if opened.is_err() {
            self.forget_installed(at);
        }
        opened
    }

    fn open_installed(&mut self, at: u32, folder: &str) -> Res<()> {
        for i in 0..self.installed[&at].disc.files() {
            let file = self.open(&format!("{folder}\\Data{i:04}"))?;
            self.installed.get_mut(&at).unwrap().files.push((file.data, file.about));
        }
        self.with_installed(at, |disc, read| disc.open(read))
    }

    fn forget_installed(&mut self, at: u32) -> bool {
        let Some(m) = self.installed.remove(&at) else { return false };
        m.files.iter().for_each(|(data, _)| self.leave(data));
        true
    }

    /// Have no more files on the device of a package or an installed disc. False
    /// if it is not one. That of a package goes away with this; who made one of
    /// an installed disc has to delete it (observed).
    pub fn dismount(&mut self, at: u32) -> bool {
        if self.forget_installed(at) {
            return true;
        }
        let Some(m) = self.packages.remove(&at) else { return false };
        self.release_object(m.file);
        self.delete_device(at);
        true
    }

    /// Nothing can be opened on a device from now on.
    pub fn delete_device(&mut self, at: u32) {
        if let Some(name) = self.objects.get_mut(&at).and_then(|o| o.name.take()) {
            self.names.remove(&name);
        }
        self.release_object(at);
    }

    fn in_flash(&self, data: &[u8]) -> About {
        const CLUSTER: u64 = 0x4000;
        let attributes = attribute::NORMAL | attribute::READ_ONLY;
        About { size: data.len() as u64, attributes, unit: CLUSTER, ..self.nothing() }
    }

    /// Read at most `most` bytes of a file from `from` on.
    pub fn read_file(&mut self, data: &Data, about: &About, from: u64, most: usize) -> Result<Vec<u8>, u32> {
        let about = self.about(data, *about);
        let left = about.size.saturating_sub(from).min(most as u64) as usize;
        match data {
            Data::None | Data::Driven => Err(status::INVALID_DEVICE_REQUEST),
            Data::Flash(name) | Data::System(name) => {
                let files = if let Data::Flash(_) = data { &self.update.flash } else { &self.update.files };
                let data = files.get(name).ok_or(status::DEVICE_DATA_ERROR)?;
                Ok(data.get(from as usize..).map_or(Vec::new(), |d| d[..left].to_vec()))
            }
            &Data::Disc(number, block) => {
                let (now, volume) = self.volume()?;
                if now != number {
                    return Err(status::WRONG_VOLUME);
                }
                volume.read_part(block, from, left).map_err(|_| status::DEVICE_DATA_ERROR)
            }
            &Data::WholeDisc(number) => {
                let [_, there] = self.disc_blocks()?;
                let (now, volume) = self.volume()?;
                if now != number {
                    return Err(status::WRONG_VOLUME);
                }
                let end = there * BLOCK as u64;
                let inside = end.saturating_sub(from).min(left as u64) as usize;
                let mut data = volume.read_part(0, from, inside).map_err(|_| status::DEVICE_DATA_ERROR)?;
                if let Some(game) = self.disc_game().filter(|_| inside < left) {
                    // Behind the image come the blocks it does not have.
                    let made = game.made(game.blocks, game.shown(true, 0) - game.blocks);
                    let at = (from + inside as u64 - end) as usize;
                    data.extend_from_slice(made.get(at..at + left - inside).ok_or(status::DEVICE_DATA_ERROR)?);
                }
                Ok(data)
            }
            &Data::Packed(device, i) => self.with_package(device, |p, file| p.read(i, from.min(about.size), left, file)),
            &Data::Installed(device, block) => {
                self.with_installed(device, |d, read| d.read(block as u64 * BLOCK as u64 + from, left, read))
            }
            &Data::Drive(part, i) => self.with_drive(part, |d, disk| d.read(disk, i, from.min(about.size), left)),
            &Data::Part(part) => self.with_part(part, |row| row.read(from.min(about.size), left)),
        }
    }

    /// At most the first `most` bytes of the file at a path.
    pub fn read_path(&mut self, path: &str, most: usize) -> Result<Vec<u8>, u32> {
        let file = self.open(path)?;
        let folder = file.is_directory();
        let data = if folder { Err(status::OBJECT_TYPE_MISMATCH) } else { self.read_file(&file.data, &file.about, 0, most) };
        self.leave(&file.data);
        data
    }

    /// What is in an open directory, by name.
    pub fn list(&mut self, path: &str, data: &Data) -> Result<Vec<Entry>, u32> {
        if let &Data::Drive(part, i) = data {
            return self.with_drive(part, |d, disk| d.list(disk, i));
        }
        if let Some(name) = path.strip_prefix(DISC_DRIVE) {
            let (_, volume) = self.volume()?;
            let mut list = || volume.entry(name)?.map_or(Ok(Vec::new()), |folder| volume.list(folder.place));
            let entries = list().map_err(|_| status::DEVICE_DATA_ERROR)?;
            let date = volume.date;
            return Ok(entries.into_iter().map(|e| Entry { about: on_disc(&e, date), name: e.name }).collect());
        }
        if let Some((device, name)) = self.on_installed(path) {
            return self.with_installed(device, |d, read| {
                let folder = d.entry(name, read)?.ok_or(status::OBJECT_NAME_NOT_FOUND)?;
                let entries = d.list(folder.place, read)?;
                Ok(entries.into_iter().map(|e| Entry { about: on_disc(&e, d.date), name: e.name }).collect())
            });
        }
        if let Some((device, name)) = self.packaged(path) {
            let package = &self.packages[&device].package;
            let folder = package.find(name).ok_or(status::OBJECT_NAME_NOT_FOUND)?;
            return Ok(package.list(folder).map(|e| Entry { name: e.name.clone(), about: in_package(e) }).collect());
        }
        if let Some(folder) = inside(path, SYSTEM) {
            let mut all = BTreeMap::new();
            for (rest, data) in self.system_files(folder.trim_matches('\\')) {
                let (name, about) = match rest.split_once('\\') {
                    Some((name, _)) => (name, self.nothing()),
                    None => (rest, self.in_flash(data)),
                };
                all.insert(name, about);
            }
            return Ok(all.into_iter().map(|(name, about)| Entry { name: name.to_owned(), about }).collect());
        }
        if inside(path, FLASH).is_none_or(|rest| !rest.trim_matches('\\').is_empty()) {
            return Ok(Vec::new());
        }
        Ok(self.update.flash.iter().map(|(name, data)| Entry { name: name.clone(), about: self.in_flash(data) }).collect())
    }

    /// The update's files on the hard drive that are at or below a path there:
    /// what is left of the path of each, and the file.
    fn system_files(&self, path: &str) -> impl Iterator<Item = (&str, &[u8])> {
        self.system_paths.iter().filter_map(move |(at, name)| {
            let rest = at.strip_prefix(path)?;
            let rest = if path.is_empty() || rest.is_empty() { rest } else { rest.strip_prefix('\\')? };
            Some((rest, self.update.files[name].as_slice()))
        })
    }

    /// Where on the hard drive the update puts its files, by path. The system
    /// looks for them there, and does without all of them if one is missing
    /// (observed).
    pub(crate) fn system_paths(update: &Update) -> BTreeMap<String, String> {
        let manifest = update.files.get("system.manifest").map_or(&[][..], Vec::as_slice);
        // It has the length of a name, the name with a zero, and its version.
        let version = |name: &str| {
            let entry = [&(name.len() as u16 + 1).to_be_bytes(), name.as_bytes(), &[0]].concat();
            let at = manifest.windows(entry.len()).position(|w| w.eq_ignore_ascii_case(&entry))?;
            manifest[at + entry.len()..].first_chunk().map(|v| u32::from_be_bytes(*v))
        };
        let places = update.files.keys().map(|name| {
            let place = match name.as_str() {
                "system.manifest" => name.clone(),
                content if content.starts_with("fffe07df") => format!("content\\0000000000000000\\fffe07df\\00008000\\{content}"),
                program => format!("{:08x}\\{program}", version(program).unwrap_or(update.version)),
            };
            (place, name.clone())
        });
        places.collect()
    }

    /// The room on the device of a file.
    pub fn room(&mut self, path: &str) -> Result<Room, u32> {
        if path.starts_with(DISC_DRIVE) {
            let [units, _] = self.disc_blocks()?;
            return Ok(Room { units, free: 0, unit: 1, sector: BLOCK as u32, kind: "GDFX", longest: 255 });
        }
        if let Some((part, _)) = part_of(path) {
            let ([units, free], cluster, fatx) = self.with_drive(part, |d, _| Ok((d.room(), d.cluster(), d.is_fatx())))?;
            let (kind, longest) = if fatx { ("FATX", 42) } else { ("FAT32", 255) };
            return Ok(Room { units, free, unit: (cluster / SECTOR) as u32, sector: SECTOR as u32, kind, longest });
        }
        if let Some((device, _)) = self.on_installed(path) {
            let units = self.installed[&device].disc.sectors();
            return Ok(Room { units, free: 0, unit: 1, sector: BLOCK as u32, kind: "GDFX", longest: 255 });
        }
        if let Some((device, _)) = self.packaged(path) {
            let m = &self.packages[&device];
            let blocks = m.package.blocks as u64;
            let (mut units, mut free) = (blocks, 0);
            if m.package.can_change() {
                // As much as it may grow, if its drive has that.
                units = blocks.max(m.room / package::BLOCK as u64);
                free = units - blocks + m.package.free as u64;
                if let Data::Drive(part, _) = m.data {
                    let left = self.room(PARTS[part].path)?;
                    free = free.min(left.free * left.unit as u64 * left.sector as u64 / package::BLOCK as u64);
                }
            }
            return Ok(Room { units, free, unit: 8, sector: 0x200, kind: "STFS", longest: 40 });
        }
        let units = self.update.flash.values().map(|d| self.in_flash(d)).map(|a| a.size.div_ceil(a.unit)).sum();
        Ok(Room { units, free: 0, unit: 0x20, sector: 0x200, kind: "FATX", longest: 42 })
    }

    /// When a file was made, read, written and changed.
    fn put_dates(&mut self, at: u32, about: &About) {
        for (i, date) in (0..).zip([about.made, about.date, about.date, about.date]) {
            self.w64(at + 8 * i, date);
        }
    }

    /// Write what `FILE_NETWORK_OPEN_INFORMATION` holds: four dates, the size
    /// on the device, the size, and attributes.
    pub fn put_file_info(&mut self, at: u32, about: &About) {
        self.put_dates(at, about);
        self.w64(at + 0x20, about.size.next_multiple_of(about.unit));
        self.w64(at + 0x28, about.size);
        self.w32(at + 0x30, about.attributes);
    }

    /// Write what `FILE_DIRECTORY_INFORMATION` holds: two unused words, four
    /// dates, the size, the size on the device, attributes and the name.
    pub fn put_entry(&mut self, at: u32, e: &Entry) {
        self.words(at, &[0, 0]);
        self.put_dates(at + 8, &e.about);
        self.w64(at + 0x28, e.about.size);
        self.w64(at + 0x30, e.about.size.next_multiple_of(e.about.unit));
        let name = name_bytes(&e.name);
        self.words(at + 0x38, &[e.about.attributes, name.len() as u32]);
        self.write(at + ENTRY_SIZE, &name);
    }
}

/// What is at a path on a disc, or why there is nothing.
fn there(path: &str, mut find: impl FnMut(&str) -> Res<Option<disc_volume::Entry>>) -> Res<disc_volume::Entry> {
    let name = path.trim_end_matches('\\');
    if let Some(entry) = find(name)? {
        return if name == path || entry.is_folder() { Ok(entry) } else { Err(status::NOT_A_DIRECTORY) };
    }
    let folder = name.rsplit_once('\\').map_or("", |(folder, _)| folder);
    let is_there = find(folder)?.is_some_and(|f| f.is_folder());
    Err(if is_there { status::OBJECT_NAME_NOT_FOUND } else { status::OBJECT_PATH_NOT_FOUND })
}

/// Folders have a size on the disc, but not for programs.
fn on_disc(e: &disc_volume::Entry, date: u64) -> About {
    let size = if e.is_folder() { 0 } else { e.place[1] as u64 };
    About { size, attributes: e.attributes as u32, made: date, date, unit: BLOCK as u64 }
}

fn in_package(e: &package::Entry) -> About {
    let attributes = if e.folder { attribute::DIRECTORY } else { attribute::NORMAL };
    About { size: e.size as u64, attributes, made: e.made(), date: e.written(), unit: package::BLOCK as u64 }
}

/// What is left of a path on this device.
fn inside<'a>(path: &'a str, device: &str) -> Option<&'a str> {
    path.strip_prefix(device).filter(|rest| rest.is_empty() || rest.starts_with('\\'))
}

/// The part of a drive that a path in lower case leads into, and what is left
/// of the path.
pub(crate) fn part_of(path: &str) -> Option<(usize, &str)> {
    PARTS.iter().enumerate().find_map(|(i, part)| Some((i, inside(path, part.path)?)))
}

/// Bytes about an entry of a directory in front of its name.
pub const ENTRY_SIZE: u32 = 0x40;

/// Whether a name fits a pattern, where `*` is any text and `?` any character.
pub fn fits(name: &[u8], pattern: &[u8]) -> bool {
    match (name, pattern) {
        (_, [b'*', rest @ ..]) => (0..=name.len()).any(|i| fits(&name[i..], rest)),
        ([_, name @ ..], [b'?', rest @ ..]) => fits(name, rest),
        ([n, name @ ..], [p, rest @ ..]) => n.eq_ignore_ascii_case(p) && fits(name, rest),
        (name, pattern) => name.is_empty() && pattern.is_empty(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_of_an_update_is_in_the_folder_of_its_own_version() {
        let part = |name: &str, version: u32| {
            let length = (name.len() as u16 + 1).to_be_bytes();
            [&length, name.as_bytes(), &[0], &version.to_be_bytes(), &[0; 12]].concat()
        };
        // A longer name that ends in another is not that one.
        let manifest =
            [part("Not.New.xex", 0x2041_0000), part("New.xex", 0x2044_9700), part("Old.xex", 0x2041_7F00), b"\0\x08Cut.xex\0\x20".to_vec()];
        let names = ["system.manifest", "new.xex", "old.xex", "cut.xex", "other.xex", "fffe07df00000001"];
        let mut update = Update { version: 0x2044_9700, ..Update::default() };
        update.files = names.iter().map(|n| (n.to_string(), Vec::new())).collect();
        update.files.insert("system.manifest".into(), manifest.concat());
        let paths = Kernel::system_paths(&update);
        let expected = [
            "20417f00\\old.xex",
            "20449700\\cut.xex",
            "20449700\\new.xex",
            "20449700\\other.xex",
            "content\\0000000000000000\\fffe07df\\00008000\\fffe07df00000001",
            "system.manifest",
        ];
        assert_eq!(paths.keys().collect::<Vec<_>>(), expected);
    }

    #[test]
    fn names_fit_patterns() {
        for (name, pattern, expected) in [
            ("dash.xex", "*", true),
            ("dash.xex", "*.xex", true),
            ("Dash.xex", "dash.???", true),
            ("dash.xexp", "*.xex", false),
            ("dash.xex", "", false),
            ("a", "a?", false),
        ] {
            assert_eq!(fits(name.as_bytes(), pattern.as_bytes()), expected, "{name} {pattern}");
        }
    }
}
