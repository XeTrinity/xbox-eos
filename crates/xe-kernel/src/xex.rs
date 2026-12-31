//! Programs and libraries (XEX files): their headers, and the image they
//! unpack to.
//!
//! The layout is described in the Free60 wiki ("XEX") and by the Xenia
//! project's loader; the offsets here were checked against the files of
//! Microsoft's system update.

use std::borrow::Cow;

use aes::Aes128;
use aes::cipher::{BlockCipherDecrypt, KeyInit};

use crate::lzx;

type R<T> = Result<T, String>;

/// Optional headers. The low byte tells how the value is stored: 0 or 1 in
/// place, 0xFF with its size in front, otherwise that many words elsewhere.
pub mod header {
    pub const FILE_FORMAT: u32 = 0x0000_03FF;
    pub const ENTRY: u32 = 0x0001_0100;
    pub const IMAGE_BASE: u32 = 0x0001_0201;
    pub const IMPORTS: u32 = 0x0001_03FF;
    pub const TLS: u32 = 0x0002_0104;
    pub const STACK_SIZE: u32 = 0x0002_0200;
    pub const EXECUTION: u32 = 0x0004_0006;
    pub const EXPORTS_BY_NAME: u32 = 0x00E1_0402;
}

/// Bits of the module's flags.
pub mod flags {
    pub const TITLE: u32 = 1;
    pub const DLL: u32 = 8;
    const PATCH: u32 = 0x10;
    const FULL_PATCH: u32 = 0x20;
    const DELTA_PATCH: u32 = 0x40;
    pub const ANY_PATCH: u32 = PATCH | FULL_PATCH | DELTA_PATCH;
}

/// The marks in front of a library's table of exports.
const EXPORTS_MAGIC: [u32; 3] = [0x4800_0000, 0x0048_5645, 0x4800_0000];

pub fn word(data: &[u8], at: usize) -> R<u32> {
    let end = at.checked_add(4).ok_or("bad offset")?;
    data.get(at..end).map(|b| u32::from_be_bytes(b.try_into().unwrap())).ok_or_else(|| "the file ends early".into())
}

fn half(data: &[u8], at: usize) -> R<u16> {
    word(data, at & !3).map(|w| (w >> (16 * (1 - (at >> 1 & 1)))) as u16)
}

#[derive(Default)]
pub struct Import {
    pub ordinal: u16,
    /// Where the address goes.
    pub slot: u32,
    /// For functions, the four instructions programs call instead.
    pub thunk: Option<u32>,
}

xe_state::state!(Import { ordinal, slot, thunk });

#[derive(Default)]
pub struct Library {
    pub name: String,
    pub imports: Vec<Import>,
}

xe_state::state!(Library { name, imports });

/// Pages of the image with the same use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Section {
    pub start: u32,
    pub size: u32,
    pub kind: Kind,
}

xe_state::state!(Section { start, size, kind });

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Code,
    Data,
    ReadOnly,
}

xe_state::state_enum!(Kind { Code, Data, ReadOnly });

#[derive(Default)]
pub struct Xex {
    /// Everything in front of the image, which programs look things up in.
    pub header: Vec<u8>,
    /// As it is in memory at `base`, before imports are filled in.
    pub image: Vec<u8>,
    pub base: u32,
    pub flags: u32,
    pub entry: Option<u32>,
    pub sections: Vec<Section>,
    pub libraries: Vec<Library>,
    exports: u32,
}

// With the image, since the file it comes from can be gone by then.
xe_state::state!(Xex { header, image, base, flags, entry, sections, libraries, exports });

/// The regions that a program is made for, a bit for each. `read` has bytes of its
/// file from an offset. The Xenia project lists them (`xex2_info.h`): North
/// America has the lowest byte, Asia the next one with Japan as 0x100, and PAL the
/// one after that with Australia as 0x1_0000.
pub fn regions(mut read: impl FnMut(usize, usize) -> Option<Vec<u8>>) -> Option<u32> {
    const REGIONS: usize = 0x178;
    let start = read(0, 0x14).filter(|s| s.starts_with(b"XEX2"))?;
    let security = word(&start, 0x10).ok()? as usize;
    word(&read(security + REGIONS, 4)?, 0).ok()
}

impl Xex {
    pub fn parse(file: &[u8]) -> R<Self> {
        if file.get(..4) != Some(b"XEX2") {
            return Err("not a program".into());
        }
        let size = word(file, 8)? as usize;
        let header = file.get(..size).ok_or("the file ends early")?.to_vec();
        let flags = word(&header, 4)?;
        if flags & flags::ANY_PATCH != 0 {
            return Err("a patch for a program, not a whole one".into());
        }
        let security = word(&header, 0x10)? as usize;
        let image_size = word(&header, security + 4)? as usize;
        if image_size > 0x1000_0000 {
            return Err("a program larger than memory".into());
        }
        let load_address = word(&header, security + 0x110)?;
        let base = find(&header, header::IMAGE_BASE)?.unwrap_or(load_address);
        let data = decrypt(&header, security, &file[size..])?;
        let image = unpack(&header, &data, image_size)?;
        let sections = sections(&header, security, base, image_size)?;
        let libraries = libraries(&header, &image, base)?;
        let entry = find(&header, header::ENTRY)?;
        let exports = word(&header, security + 0x160)?;
        Ok(Xex { image, base, flags, entry, sections, libraries, exports, header })
    }

    /// An optional header's value, or where it is in `header`.
    pub fn find(&self, id: u32) -> Option<u32> {
        find(&self.header, id).ok().flatten()
    }

    /// See [`regions`].
    pub fn regions(&self) -> u32 {
        regions(|at, size| self.header.get(at..)?.get(..size).map(<[u8]>::to_vec)).unwrap_or(0)
    }

    /// The address of the export with this number.
    pub fn export(&self, ordinal: u16) -> Option<u32> {
        let table = self.exports.checked_sub(self.base)? as usize;
        let at = |o: usize| word(&self.image, table + o).ok();
        if (0..3).any(|i| at(4 * i) != Some(EXPORTS_MAGIC[i])) {
            return None;
        }
        let (high, count, first) = (at(0x20)?, at(0x24)?, at(0x28)?);
        let i = (ordinal as u32).checked_sub(first).filter(|&i| i < count)?;
        let offset = at(0x2C + 4 * i as usize)?;
        (offset != 0).then(|| (high << 16).wrapping_add(offset))
    }

    /// The address of the export with this name. Few libraries have names:
    /// theirs are in a table as in a Windows program, so in little endian, but
    /// with places counted from the table itself (from the Xenia project).
    pub fn export_named(&self, name: &str) -> Option<u32> {
        let table = word(&self.header, self.find(header::EXPORTS_BY_NAME)? as usize).ok()? as usize;
        let bytes = |at: u32, n: usize| self.image.get(table.checked_add(at as usize)?..)?.get(..n);
        let long = |at: u32| Some(u32::from_le_bytes(bytes(at, 4)?.try_into().unwrap()));
        let (count, functions, names, numbers) = (long(0x18)?, long(0x1C)?, long(0x20)?, long(0x24)?);
        let is_it = |&i: &u32| {
            let at = names.checked_add(4 * i).and_then(long);
            at.and_then(|at| bytes(at, name.len() + 1)).is_some_and(|b| b.strip_suffix(&[0]) == Some(name.as_bytes()))
        };
        let i = (0..count.min(0x1_0000)).find(is_it)?;
        let number = u16::from_le_bytes(bytes(numbers.checked_add(2 * i)?, 2)?.try_into().unwrap());
        let offset = long(functions.checked_add(4 * number as u32)?)?;
        (offset != 0).then(|| self.base.wrapping_add(offset))
    }

    /// A named resource in the image: address and size.
    pub fn resource(&self, name: &str) -> Option<(u32, u32)> {
        const RESOURCES: u32 = 0x2FF;
        let at = self.find(RESOURCES)? as usize;
        let size = word(&self.header, at).ok()? as usize;
        (at + 4..at + size).step_by(16).find_map(|e| {
            let found = self.header.get(e..e + 8)?;
            let end = found.iter().position(|&b| b == 0).unwrap_or(8);
            (&found[..end] == name.as_bytes()).then_some(())?;
            Some((word(&self.header, e + 8).ok()?, word(&self.header, e + 12).ok()?))
        })
    }
}

/// The version a program says it has, as one number: 4 bits, 4 bits, 16 bits
/// and 8 bits.
pub fn version(file: &[u8]) -> R<u32> {
    let at = find(file, header::EXECUTION)?.ok_or("the program does not tell its version")? as usize;
    word(file, at.checked_add(4).ok_or("the file ends early")?)
}

/// Whether a program is encrypted with a key that is not here.
pub fn is_locked(file: &[u8]) -> R<bool> {
    let (header, data) = file.split_at_checked(word(file, 8)? as usize).ok_or("the file ends early")?;
    Ok(half(header, format(header)? + 4)? != 0 && decrypt(header, word(header, 0x10)? as usize, data).is_err())
}

fn find(header: &[u8], id: u32) -> R<Option<u32>> {
    for i in 0..word(header, 0x14)? as usize {
        if word(header, 0x18 + 8 * i)? == id {
            return word(header, 0x1C + 8 * i).map(Some);
        }
    }
    Ok(None)
}

fn format(header: &[u8]) -> R<usize> {
    Ok(find(header, header::FILE_FORMAT)?.ok_or("the program does not tell how it is packed")? as usize)
}

/// Where what the header has about security has the program's key.
pub const KEY: usize = 0x150;
/// What programs that Microsoft did not sign are encrypted with.
pub const DEVELOPERS: [u8; 16] = [0; 16];
/// What the programs of Microsoft's discs are encrypted with, on every console the
/// same. From the Xenia project (`xex_module.cc`). It is the only key in the source.
#[rustfmt::skip]
pub const DISCS: [u8; 16] = [0x20, 0xB1, 0x85, 0xA5, 0x9D, 0x28, 0xFD, 0xC3, 0x40, 0x58, 0x3F, 0xBB, 0x08, 0x96, 0xBF, 0x91];

/// Each program has a key of its own, which is itself encrypted with another.
pub fn own_key(sealed: [u8; 16], with: &[u8; 16]) -> [u8; 16] {
    let mut own = sealed.into();
    Aes128::new(with.into()).decrypt_block(&mut own);
    own.into()
}

fn decrypt<'a>(header: &[u8], security: usize, data: &'a [u8]) -> R<Cow<'a, [u8]>> {
    let format = format(header)?;
    if half(header, format + 4)? == 0 {
        return Ok(data.into());
    }
    let sealed: [u8; 16] = header.get(security + KEY..).and_then(<[u8]>::first_chunk).copied().ok_or("the file ends early")?;
    // The header has the hash of the first block, or the file starts like any
    // Windows program.
    let first = word(header, format + 12)? as usize;
    let packed = half(header, format + 6)? == 2;
    let right = |data: &[u8]| match data.get(..first).filter(|_| packed) {
        Some(block) => header.get(format + 16..format + 36) == Some(&xe_crypto::sha1(&[block])[..]),
        None => !packed && data.starts_with(b"MZ"),
    };
    for key in [&DISCS, &DEVELOPERS] {
        let cipher = Aes128::new(&own_key(sealed, key).into());
        let mut out = data.to_vec();
        let mut before = [0; 16];
        for block in out.as_chunks_mut::<16>().0 {
            let was = *block;
            cipher.decrypt_block(block.into());
            block.iter_mut().zip(before).for_each(|(b, x)| *b ^= x);
            before = was;
        }
        if right(&out) {
            return Ok(out.into());
        }
    }
    Err("the program is encrypted with another key".into())
}

fn unpack(header: &[u8], data: &[u8], size: usize) -> R<Vec<u8>> {
    let format = format(header)?;
    let early = || String::from("the file ends early");
    let mut image = match half(header, format + 6)? {
        0 => data.to_vec(),
        1 => {
            let mut image = Vec::with_capacity(size);
            let mut at = 0;
            for e in (format + 8..format + word(header, format)? as usize).step_by(8) {
                let (bytes, zeros) = (word(header, e)? as usize, word(header, e + 4)? as usize);
                image.extend(data.get(at..at + bytes).ok_or_else(early)?);
                at += bytes;
                if image.len() + zeros > size {
                    break;
                }
                image.resize(image.len() + zeros, 0);
            }
            image
        }
        2 => {
            // Each block starts with the size and hash of the next one.
            let mut packed = Vec::with_capacity(data.len());
            let (mut at, mut block) = (0, word(header, format + 12)? as usize);
            while block != 0 {
                let whole = data.get(at..at + block).ok_or_else(early)?;
                let next = word(whole, 0)? as usize;
                let mut chunk = 24;
                while let n @ 1.. = whole.get(chunk..chunk + 2).map_or(0, |b| u16::from_be_bytes([b[0], b[1]]) as usize) {
                    packed.extend(whole.get(chunk + 2..chunk + 2 + n).ok_or_else(early)?);
                    chunk += 2 + n;
                }
                at += block;
                block = next;
            }
            lzx::unpack(&packed, word(header, format + 8)? as usize, size)?
        }
        n => return Err(format!("a program packed in an unknown way ({n})")),
    };
    image.resize(size, 0);
    Ok(image)
}

fn sections(header: &[u8], security: usize, base: u32, size: usize) -> R<Vec<Section>> {
    let small = word(header, security + 0x10C)? & 0x1000_0000 != 0;
    let page = if small { 0x1000 } else { 0x1_0000 };
    let mut all: Vec<Section> = Vec::new();
    let mut start = base;
    for i in 0..word(header, security + 0x180)? as usize {
        let info = word(header, security + 0x184 + 24 * i)?;
        let kind = match info & 0xF {
            1 => Kind::Code,
            3 => Kind::ReadOnly,
            _ => Kind::Data,
        };
        let bytes = (info >> 4).checked_mul(page).filter(|&n| (start - base) as usize + n as usize <= size.next_multiple_of(0x1_0000));
        let size = bytes.ok_or("the program's pages do not fit its size")?;
        match all.last_mut() {
            Some(s) if s.kind == kind => s.size += size,
            _ => all.push(Section { start, size, kind }),
        }
        start += size;
    }
    Ok(all)
}

/// Each name ends with a 0 and starts at a multiple of 4. What is in between
/// can be anything.
fn library_names(mut table: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    while let Some(end) = table.iter().position(|&b| b == 0) {
        if end != 0 {
            names.push(String::from_utf8_lossy(&table[..end]).into_owned());
        }
        table = table.get((end + 1).next_multiple_of(4)..).unwrap_or_default();
    }
    names
}

fn libraries(header: &[u8], image: &[u8], base: u32) -> R<Vec<Library>> {
    let Some(table) = find(header, header::IMPORTS)? else { return Ok(Vec::new()) };
    let table = table as usize;
    let end = table + word(header, table)? as usize;
    let names = header.get(table + 12..table + 12 + word(header, table + 4)? as usize).ok_or("the file ends early")?;
    let names = library_names(names);
    let mut all: Vec<Library> = Vec::new();
    let mut at = table + 12 + word(header, table + 4)? as usize;
    while at < end {
        let size = word(header, at)? as usize;
        let name = names.get(half(header, at + 0x24)? as usize).ok_or("an import without a library")?;
        // A long list goes on in another entry, even in the middle of an import.
        if all.last().is_none_or(|l| l.name != *name) {
            all.push(Library { name: name.clone(), imports: Vec::new() });
        }
        let imports = &mut all.last_mut().unwrap().imports;
        for i in 0..half(header, at + 0x26)? as usize {
            let place = word(header, at + 0x28 + 4 * i)?;
            let value = word(image, place.wrapping_sub(base) as usize)?;
            match (value >> 24, imports.last_mut()) {
                (0, _) => imports.push(Import { ordinal: value as u16, slot: place, thunk: None }),
                // A function's instructions come right after its address.
                (1, Some(last)) if last.ordinal == value as u16 => last.thunk = Some(place),
                _ => return Err(format!("an import of unknown kind ({value:#x})")),
            }
        }
        at += size.max(0x28);
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_tells_its_version() {
        let words = |w: &[u32]| w.iter().flat_map(|w| w.to_be_bytes()).collect::<Vec<u8>>();
        let mut file = words(&[0, 0, 0, 0, 0, 2, header::ENTRY, 0x20, header::EXECUTION, 0x28, 0, 0x1234_5678]);
        assert_eq!(version(&file), Ok(0x1234_5678));
        file.truncate(0x2C);
        assert!(version(&file).is_err());
        assert!(version(&words(&[0, 0, 0, 0, 0, 0])).is_err());
    }

    #[test]
    fn programs_of_discs_and_of_developers_are_decrypted_and_no_others() {
        const FORMAT: usize = 0x20;
        let mut header = vec![0; KEY + 16];
        let words = [0, 0, 0, 0, 0, 1, header::FILE_FORMAT, FORMAT as u32, 8, 1 << 16];
        header.as_chunks_mut::<4>().0.iter_mut().zip(words).for_each(|(h, w)| *h = w.to_be_bytes());
        let sealed = [7; 16];
        header[KEY..].copy_from_slice(&sealed);
        let plain = *b"MZ and some more";
        let open = |key| {
            let mut data = plain.into();
            aes::cipher::BlockCipherEncrypt::encrypt_block(&Aes128::new(&own_key(sealed, key).into()), &mut data);
            decrypt(&header, 0, &data).map(Cow::into_owned)
        };
        assert_eq!(open(&DISCS).unwrap(), plain);
        assert_eq!(open(&DEVELOPERS).unwrap(), plain);
        assert!(open(&[1; 16]).is_err());
    }

    #[test]
    fn a_function_is_found_by_its_name() {
        const DIRECTORY: u32 = 0x10;
        let mut image = vec![0; DIRECTORY as usize];
        // Two functions, and two names in the other order.
        for w in [0, 0, 0, 0, 1, 2, 2, 0x28, 0x30, 0x38, 0x1000, 0x2000, 0x3C, 0x42] {
            image.extend(u32::to_le_bytes(w));
        }
        image.extend([1, 0, 0, 0]);
        image.extend(b"First\0Second\0");
        let header = [0, 0, 0, 0, 0, 1, header::EXPORTS_BY_NAME, 0x20, DIRECTORY, 0x46];
        let header = header.iter().flat_map(|w: &u32| w.to_be_bytes()).collect();
        let mut xex = Xex { header, image, base: 0x9000_0000, ..Default::default() };
        assert_eq!(xex.export_named("First"), Some(0x9000_2000));
        assert_eq!(xex.export_named("Second"), Some(0x9000_1000));
        assert_eq!(xex.export_named("Fir"), None);
        xex.image.truncate(0x40);
        assert_eq!(xex.export_named("First"), None);
        xex.header.clear();
        assert_eq!(xex.export_named("First"), None);
    }
}
