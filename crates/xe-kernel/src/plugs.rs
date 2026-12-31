//! Drives that are connected and disconnected while the console runs.
//!
//! How a console goes about this was observed with kernel 17559. It tells xam
//! about USB drives, which finds out what is on one and has the files that
//! hold the console's storage made into devices. A hard drive is only looked
//! for when the console is turned on.

use std::collections::VecDeque;

use xe_machine::Soc;
use xe_machine::disk_image::{DiskImage, SECTOR};
use xe_machine::usb::DISKS;

use crate::after::After;
use crate::files::{Data, PARTS, Whole};
use crate::guest::latin;
use crate::kernel::{Kernel, status};
use crate::objects::{Body, PERMANENT, types};
use crate::storage::Res;

/// The call that names the function to tell about USB drives.
pub(crate) const LISTENER: u32 = 0x20E;
const DEVICE_SIZE: u32 = 0x40;

/// What the kernel knows of the drives.
#[derive(Default)]
pub(crate) struct Plugs {
    /// The hard drive that was there last, as [`DiskImage::edition`] has it.
    hard: Option<[u64; 3]>,
    usb: [Port; DISKS],
    /// What xam has yet to ask for: a port, and whether a drive came or went.
    news: VecDeque<(usize, bool)>,
    /// How much of that xam has not been called for.
    untold: usize,
    /// How many volumes have been opened.
    volumes: u64,
}

xe_state::state!(Plugs { hard, usb, news, untold, volumes });

#[derive(Default)]
struct Port {
    drive: Option<[u64; 3]>,
    /// Where the files with the console's storage are, {start, bytes}, and
    /// their objects.
    files: Vec<(u64, u64)>,
    held: Vec<u32>,
    /// Where its name is for programs, once one has asked.
    name: u32,
}

xe_state::state!(Port { drive, files, held, name });

/// The drive that a part is on.
pub(crate) fn disk(soc: &mut Soc, on: Whole) -> Res<&mut DiskImage> {
    match on {
        Whole::HardDrive => soc.hdd.unit.image.as_mut().ok_or(status::NO_SUCH_DEVICE),
        Whole::Usb(n) | Whole::Files(n) => soc.usb.disks[n].image.as_mut().ok_or(status::DEVICE_REMOVED),
    }
}

impl Kernel {
    /// Look which drives there are. Only the user changes that, between runs.
    pub(crate) fn notice_drives(&mut self) {
        let hard = self.machine.soc.hdd.unit.image.as_ref().map(DiskImage::edition);
        if hard.is_some() && hard != self.plugs.hard {
            self.forget_volumes(|on| on == Whole::HardDrive);
        }
        for n in 0..DISKS {
            let now = self.machine.soc.usb.disks[n].image.as_ref().map(DiskImage::edition);
            let before = self.plugs.usb[n].drive;
            if now == before {
                continue;
            }
            if before.is_some() {
                self.tell(n, false);
            }
            if now.is_some() {
                self.let_go(n);
                self.add_device(Whole::Usb(n));
                self.tell(n, true);
            }
        }
        self.remember_drives();
    }

    /// Remember the drives as they are after what programs wrote to them.
    pub(crate) fn remember_drives(&mut self) {
        let soc = &self.machine.soc;
        self.plugs.hard = soc.hdd.unit.image.as_ref().map(DiskImage::edition).or(self.plugs.hard);
        for (port, disk) in self.plugs.usb.iter_mut().zip(&soc.usb.disks) {
            port.drive = disk.image.as_ref().map(DiskImage::edition);
        }
    }

    fn tell(&mut self, port: usize, came: bool) {
        self.plugs.news.push_back((port, came));
        self.plugs.untold += 1;
    }

    /// Call xam for drives that came or went, whereupon it asks which.
    pub(crate) fn storage_turn(&mut self) {
        let untold = std::mem::take(&mut self.plugs.untold);
        let Some(&listener) = self.devices.listeners.get(&LISTENER).filter(|&&l| l != 0) else { return };
        let news = &self.plugs.news;
        let calls: Vec<_> = news.range(news.len() - untold.min(news.len())..).copied().collect();
        for (port, came) in calls {
            let device = self.names.get(whole_path(port)).copied().unwrap_or(0);
            self.defer(listener, &[device, change(came)], true, After::Nothing);
        }
    }

    /// Tell a program about a drive that came or went: at 8 its counted name,
    /// which of these it was, and what kind of drive it is.
    pub(crate) fn next_drive(&mut self, record: u32) -> Res<()> {
        const USB: u32 = 0x10;
        let (port, came) = self.plugs.news.pop_front().ok_or(status::NO_MORE_ENTRIES)?;
        let name = format!("\\Device\\Mass{port}\0");
        if self.plugs.usb[port].name == 0 {
            let at = self.pool(name.len() as u32).ok_or(status::NO_MEMORY)?;
            self.write(at, name.as_bytes());
            self.plugs.usb[port].name = at;
        }
        let size = name.len() as u32;
        self.words(record + 8, &[(size - 1) << 16 | size, self.plugs.usb[port].name, change(came), USB]);
        Ok(())
    }

    /// Have devices for the parts that something is divided into.
    fn add_device(&mut self, on: Whole) {
        for (i, part) in PARTS.iter().enumerate().filter(|(_, p)| p.on == on) {
            let kind = self.variable(types::DEVICE);
            if let Some(at) = self.create_object(kind, DEVICE_SIZE, Body::Part(i)) {
                self.name_object(at, Some((part.path.to_owned(), PERMANENT)));
            }
        }
    }

    fn remove_device(&mut self, on: Whole) {
        for part in PARTS.iter().filter(|p| p.on == on) {
            if let Some(at) = self.names.remove(part.path) {
                self.objects.get_mut(&at).unwrap().name = None;
                self.release_object(at);
            }
        }
    }

    /// The number that the files of the next volume count from.
    pub(crate) fn next_volume(&mut self) -> u64 {
        self.plugs.volumes += 1;
        self.plugs.volumes << 32
    }

    fn forget_volumes(&mut self, of: impl Fn(Whole) -> bool) {
        for (drive, _) in self.drives.iter_mut().zip(&PARTS).filter(|(_, part)| of(part.on)) {
            *drive = None;
        }
    }

    /// Forget everything about what is on a USB drive.
    fn let_go(&mut self, port: usize) {
        self.forget_volumes(|on| [Whole::Usb(port), Whole::Files(port)].contains(&on));
        self.divide(port, Vec::new(), Vec::new());
        self.remove_device(Whole::Usb(port));
    }

    /// Have devices for the console's storage in these places on a USB drive,
    /// or none.
    fn divide(&mut self, port: usize, files: Vec<(u64, u64)>, held: Vec<u32>) {
        self.forget_volumes(|on| on == Whole::Files(port));
        self.remove_device(Whole::Files(port));
        if !files.is_empty() {
            self.add_device(Whole::Files(port));
        }
        self.plugs.usb[port].files = files;
        for file in std::mem::replace(&mut self.plugs.usb[port].held, held) {
            self.release_object(file);
        }
    }

    /// Make files on a USB drive into devices: {their bytes without the first
    /// two, name of the devices, handles}. The files go on as if they were one.
    pub(crate) fn join_files(&mut self, record: u32, size: u32) -> Res<()> {
        const HANDLES: u32 = 0x10;
        let name = latin(&self.counted(record + 8)).to_lowercase();
        let port = (0..DISKS).find(|n| name == format!("{}partitionfile", whole_path(*n))).ok_or(status::INVALID_PARAMETER)?;
        let handles: Vec<u32> = (HANDLES..size).step_by(4).map(|at| self.r32(record + at)).take_while(|&h| h != 0).collect();
        let (mut files, mut held) = (Vec::<(u64, u64)>::new(), Vec::new());
        for handle in handles {
            let (at, data) = self.file(handle).map(|(at, f)| (at, f.data.clone()))?;
            let Data::Drive(part, number) = data else { return Err(status::INVALID_PARAMETER) };
            let volume = self.drives[part].as_ref().filter(|_| PARTS[part].on == Whole::Usb(port));
            for (start, bytes) in volume.ok_or(status::INVALID_PARAMETER)?.places(number)? {
                match files.last_mut() {
                    Some((before, length)) if *before + *length == start => *length += bytes as u64,
                    _ => files.push((start, bytes as u64)),
                }
            }
            held.push(at);
        }
        held.iter().for_each(|&at| self.reference(at));
        self.divide(port, files, held);
        Ok(())
    }

    /// Bytes of all that a part is in.
    pub(crate) fn whole_size(&mut self, on: Whole) -> Res<u64> {
        let sectors = disk(&mut self.machine.soc, on)?.sectors;
        match on {
            Whole::Files(n) => match self.plugs.usb[n].files.iter().map(|f| f.1).sum() {
                0 => Err(status::NO_SUCH_DEVICE),
                size => Ok(size),
            },
            _ => Ok(sectors * SECTOR as u64),
        }
    }

    /// Where on its drive a part is, {start, bytes}.
    pub(crate) fn place_of(&mut self, part: usize) -> Res<Vec<(u64, u64)>> {
        let (mut start, mut left) = self.part_bounds(part)?;
        let Whole::Files(n) = PARTS[part].on else { return Ok(vec![(start, left)]) };
        let mut place = Vec::new();
        for &(at, size) in &self.plugs.usb[n].files {
            let bytes = size.saturating_sub(start).min(left);
            if bytes > 0 {
                place.push((at + start, bytes));
            }
            (start, left) = (start.saturating_sub(size), left - bytes);
        }
        Ok(place)
    }

    /// Forget the volume in a part, so that it is read again when somebody asks
    /// for its files. Returns whether there was one.
    ///
    /// The hard drive's stay while something is open. A USB drive can be gone,
    /// and xam lets go of all that it had divided it into with the drive.
    pub(crate) fn dismount_part(&mut self, part: usize) -> Res<bool> {
        let was = self.drives[part].is_some();
        match PARTS[part].on {
            Whole::HardDrive if self.drives[part].as_ref().is_some_and(|d| d.in_use()) => return Err(status::ACCESS_DENIED),
            Whole::HardDrive | Whole::Files(_) => self.drives[part] = None,
            Whole::Usb(port) => {
                self.let_go(port);
                if self.plugs.usb[port].drive.is_some() {
                    self.add_device(Whole::Usb(port));
                }
            }
        }
        Ok(was)
    }

    /// What tells a USB drive from others: the console signs this for a drive
    /// that it has formatted. It is a hash of {sectors, bytes in one}, and of
    /// how the drive describes itself.
    pub(crate) fn drive_identity(&mut self, port: usize) -> Res<[u8; 20]> {
        let sectors = disk(&mut self.machine.soc, Whole::Usb(port))?.sectors;
        let size = [u32::try_from(sectors).unwrap_or(u32::MAX), SECTOR as u32].map(u32::to_be_bytes);
        Ok(xe_crypto::sha1(&[size.as_flattened(), &self.machine.soc.usb.disks[port].description()]))
    }
}

fn change(came: bool) -> u32 {
    if came { 1 } else { 2 }
}

/// The path of a whole USB drive.
fn whole_path(port: usize) -> &'static str {
    PARTS.iter().find(|p| p.on == Whole::Usb(port)).unwrap().path
}
