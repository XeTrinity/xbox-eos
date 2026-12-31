//! Packages as devices, what drives can be asked, and devices going away.

use xe_machine::disk_image::SECTOR;

use super::Table;
use crate::files::{DISC_DRIVE, PARTS, Whole, part_of};
use crate::guest::latin;
use crate::installed;
use crate::kernel::{Kernel, Out, status};
use crate::objects::{Body, types};
use crate::package::DESCRIPTOR;
use crate::storage::Res;

/// Bytes of a device's object in front of what its owner keeps in it, for a
/// package and for an installed disc (observed).
const DEVICE: u32 = 0x140;
const DISC_DEVICE: u32 = 0x538;

pub(super) const TABLE: Table = &[
    (0x259, "StfsCreateDevice", |k, a| {
        // {name, place of the first block: u64, room: u64, file, descriptor:
        // 0x24 bytes, memory for blocks, bytes for the owner, out: device,
        // out: what is the owner's, ...} (observed)
        let record = a[0];
        let name = latin(&k.counted(record));
        let (start, room) = (k.r64(record + 8), k.r64(record + 0x10));
        let (file, own) = (k.r32(record + 0x18), k.r32(record + 0x44));
        let descriptor = *k.bytes(record + 0x1C, DESCRIPTOR).first_chunk().unwrap();
        let kind = k.variable(types::DEVICE);
        let made = own.checked_add(DEVICE).and_then(|size| k.create_object(kind, size, Body::Plain));
        let Some(at) = made else { return status::NO_MEMORY.into() };
        k.name_object(at, Some((name.clone(), 0)));
        if let Err(e) = k.mount(at, &name, file, start, room, &descriptor) {
            k.release_object(at);
            return e.into();
        }
        // The first reference lasts until it is deleted; this is the caller's.
        k.reference(at);
        k.words(record + 0x48, &[at, at + DEVICE]);
        status::SUCCESS.into()
    }),
    (0x2CC, "SvodCreateDevice", |k, a| {
        // {name, folder with the files, a word, place of the descriptor, memory
        // for blocks, bytes for the owner, out: device, out: what is the
        // owner's, a byte} (observed)
        let record = a[0];
        let (name, folder) = (latin(&k.counted(record)), latin(&k.counted(record + 8)));
        let (descriptor, own) = (k.r32(record + 0x14), k.r32(record + 0x1C));
        let descriptor = *k.bytes(descriptor, installed::DESCRIPTOR).first_chunk().unwrap();
        let kind = k.variable(types::DEVICE);
        let made = own.checked_add(DISC_DEVICE).and_then(|size| k.create_object(kind, size, Body::Plain));
        let Some(at) = made else { return status::NO_MEMORY.into() };
        k.name_object(at, Some((name.clone(), 0)));
        if let Err(e) = k.mount_installed(at, &name, &folder, &descriptor) {
            k.release_object(at);
            return e.into();
        }
        k.reference(at);
        k.words(record + 0x20, &[at, at + DISC_DEVICE]);
        status::SUCCESS.into()
    }),
    (0x25A, "StfsControlDevice", |k, a| {
        // (device, what to do, out). A program that has changed a package
        // locks it, has everything written, asks for the descriptor, writes
        // that to the header itself, and says so (observed).
        const LOCK: u32 = 0;
        const UNLOCK: u32 = 1;
        const FLUSH: u32 = 2;
        const DESCRIBE: u32 = 3;
        const DESCRIBED: u32 = 4;
        match a[1] {
            // Calls are never in the middle of something when another comes.
            LOCK | UNLOCK | DESCRIBED => status::SUCCESS.into(),
            FLUSH => k.with_package(a[0], |p, file| p.flush(file)).into(),
            DESCRIBE => {
                let descriptor = k.with_package(a[0], |p, _| Ok(p.descriptor()));
                descriptor.map(|d| k.write(a[2], &d)).into()
            }
            n => Out::Stop(format!("doing {n} with a package is not written yet")),
        }
    }),
    (0x3B, "IoDismountVolume", |k, a| dismount(k, a[0])),
    (0x3C, "IoDismountVolumeByFileHandle", |k, a| match k.file(a[0]).map(|(_, f)| f.path.clone()) {
        Ok(path) => match k.packaged(&path).or(k.on_installed(&path)) {
            Some((device, _)) => dismount(k, device),
            None => match part_of(&path) {
                Some((part, _)) => k.dismount_part(part).map(|_| ()).into(),
                None if path.starts_with(DISC_DRIVE) && k.dismount_disc() => status::SUCCESS.into(),
                None => status::NOT_MOUNTED.into(),
            },
        },
        Err(e) => e.into(),
    }),
    (0x3D, "IoDismountVolumeByName", |k, a| {
        let name = latin(&k.counted(a[0])).to_lowercase();
        let found = |name: &str| k.names.get(name).copied();
        match found(&name) {
            Some(at) => dismount(k, at),
            // With a backslash it is a directory (observed).
            None if name.strip_suffix('\\').and_then(found).is_some() => status::OBJECT_TYPE_MISMATCH.into(),
            None => status::OBJECT_NAME_NOT_FOUND.into(),
        }
    }),
];

/// What can be asked about a part of a drive (observed).
mod ask {
    pub const IDENTITY: u32 = 0x2D_0010;
    /// Sent without data to a USB drive that was just plugged in, which
    /// accepts it.
    pub const ACCEPT: u32 = 0x2D_001C;
    /// xam asks a USB drive for something with this, which has no answer.
    pub const NOTHING: u32 = 0x3A_0004;
    /// The dashboard asks the hard drive for this before it shows the drives. A
    /// drive as consoles have it is said to be damaged, and is shown all the
    /// same.
    pub const DIVISION: u32 = 0x7_0042;
    pub const DRIVE_SIZE: u32 = 0x7_0000;
    pub const BOUNDS: u32 = 0x7_4004;
}

/// Ask a part of a drive for something. None if it is not known what that is.
pub(super) fn ask_part(k: &mut Kernel, part: usize, what: u32) -> Option<Res<Vec<u8>>> {
    let port = match PARTS[part].on {
        Whole::HardDrive => None,
        Whole::Usb(port) | Whole::Files(port) => Some(port),
    };
    match (what, port) {
        // {sectors of the drive, bytes in one}
        (ask::DRIVE_SIZE, _) => Some(k.drive_sectors(part).map(|n| (n << 32 | SECTOR as u64).to_be_bytes().to_vec())),
        // {start, bytes}
        (ask::BOUNDS, _) => Some(k.part_bounds(part).map(|(start, size)| [start, size].map(u64::to_be_bytes).concat())),
        (ask::DIVISION, None) => Some(k.drive_sectors(part).and(Err(status::DISK_CORRUPT))),
        (ask::IDENTITY, Some(port)) => Some(k.drive_identity(port).map(|id| id.to_vec())),
        (ask::ACCEPT, Some(port)) => Some(k.whole_size(Whole::Usb(port)).map(|_| Vec::new())),
        (ask::NOTHING, Some(_)) => Some(Err(status::INVALID_DEVICE_REQUEST)),
        _ => None,
    }
}

/// Packages and the volumes of programs' own drivers are mounted by someone.
/// The others are when they are used, and the answer for them was observed.
fn dismount(k: &mut Kernel, device: u32) -> Out {
    if k.dismount_driven(device) {
        return Out::Nothing;
    }
    if let Some(&Body::Part(part)) = k.objects.get(&device).map(|o| &o.body) {
        let was = k.dismount_part(part).and_then(|was| if was { Ok(()) } else { Err(status::NOT_MOUNTED) });
        return was.into();
    }
    let was = match k.objects.get(&device).map(|o| &o.body) {
        Some(Body::DiscDrive) => k.dismount_disc(),
        _ => k.dismount(device),
    };
    if was { status::SUCCESS } else { status::NOT_MOUNTED }.into()
}
