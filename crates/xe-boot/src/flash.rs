//! What a console with a NAND dump writes to its flash, such as its settings,
//! kept for its next start in a file of our own: a dump is never written to.
//!
//! A system update that the console installs does not last. It burns fuses, and
//! those are not kept.

use std::path::{Path, PathBuf};
use std::{fs, io};

use xe_crypto::sha1;
use xe_machine::Soc;
use xe_nand::header::NandHeader;
use xe_nand::image::{NandImage, PAGE, SPARE, SpareLayout, edc_ok, fix_edc};

use crate::swap_in;

const MAGIC: &[u8; 8] = b"xeosnand";
/// A page in the file: its number, data and spare bytes.
const KEPT: usize = 4 + PAGE + SPARE;

pub(crate) struct Kept {
    dump: NandImage,
    /// Where the programs that start the console end.
    system: usize,
    /// Where changes go, if they are to last.
    file: Option<PathBuf>,
}

impl Kept {
    /// Put what is kept beside `file`, for this dump alone, into a machine that
    /// has the dump. `keep` what changes there.
    pub fn start(
        dump: NandImage,
        header: &NandHeader,
        file: Option<&Path>,
        keep: bool,
        soc: &mut Soc,
        notes: &mut Vec<String>,
    ) -> Result<Kept, String> {
        // Updates to those programs come last. Older images leave out the size.
        let size = if header.patch_slot_size == 0 { 0x1_0000 } else { header.patch_slot_size as usize };
        let updates = size.saturating_mul(header.patch_slots.max(1) as usize);
        let system = updates.saturating_add(header.cf1_offset as usize).min(dump.data.len());
        let mut now = Pages { data: std::mem::take(&mut soc.nand), spare: std::mem::take(&mut soc.nand_spare) };
        let file = file.map(|f| beside(&dump, f));
        if let Some(damaged) = restore(&dump, file.as_deref(), &mut now)? {
            notes.push(format!("{damaged}: starting with what is in the dump"));
        }
        (soc.nand, soc.nand_spare) = (now.data, now.spare);
        Ok(Kept { dump, system, file: file.filter(|_| keep) })
    }

    pub fn save(&self, soc: &Soc) -> Result<(), String> {
        let Some(file) = &self.file else { return Ok(()) };
        if soc.nand.get(..self.system) != self.dump.data.get(..self.system) {
            return Ok(());
        }
        save(&self.dump, &soc.nand, &soc.nand_spare, file)
    }
}

/// The console's settings in its flash, while it is off.
pub(crate) struct Record {
    dump: NandImage,
    now: Pages,
    file: PathBuf,
    /// Where they are.
    at: usize,
}

impl Record {
    pub const SIZE: usize = 0x800;

    /// `file` as for [`Kept::start`].
    pub fn open(dump: NandImage, file: &Path) -> Result<Record, String> {
        let mut now = Pages { data: dump.data.clone(), spare: dump.spare.clone().unwrap_or_default() };
        let file = beside(&dump, file);
        if let Some(damaged) = restore(&dump, Some(&file), &mut now)? {
            return Err(format!("{damaged}. Delete it to go back to the settings in your NAND backup."));
        }
        let at = settings(dump.layout, &now).filter(|at| at + Self::SIZE <= now.data.len());
        let at = at.ok_or("There are no settings in your NAND backup.")?;
        let pages = now.data[at..at + Self::SIZE].as_chunks::<PAGE>().0.iter();
        // On eMMC there is nothing to check them by.
        if pages.zip(now.spare.iter().skip(at / PAGE)).any(|(page, spare)| !edc_ok(page, spare)) {
            return Err("The settings of this console are damaged.".into());
        }
        Ok(Record { dump, now, file, at })
    }

    pub fn bytes(&self) -> &[u8] {
        &self.now.data[self.at..self.at + Self::SIZE]
    }

    /// `at` counts from their start.
    pub fn put(&mut self, at: usize, value: &[u8]) {
        self.now.put(self.at + at, value);
    }

    pub fn save(&self) -> Result<(), String> {
        save(&self.dump, &self.now.data, &self.now.spare, &self.file)
    }
}

/// What is in the flash.
struct Pages {
    data: Vec<u8>,
    spare: Vec<[u8; SPARE]>,
}

impl Pages {
    /// Change something that is in one page.
    fn put(&mut self, at: usize, value: &[u8]) {
        self.data[at..at + value.len()].copy_from_slice(value);
        let page = at / PAGE;
        if let Some(spare) = self.spare.get_mut(page) {
            fix_edc(&self.data[page * PAGE..(page + 1) * PAGE], spare);
        }
    }
}

/// The file for this dump, named after `file`.
fn beside(dump: &NandImage, file: &Path) -> PathBuf {
    let id: String = sha1(&[&dump.data])[..8].iter().map(|b| format!("{b:02x}")).collect();
    let name = file.file_stem().unwrap_or_default().to_string_lossy();
    file.with_file_name(format!("{name}-{id}.bin"))
}

/// Keep what is not as in the dump.
fn save(dump: &NandImage, data: &[u8], spares: &[[u8; SPARE]], file: &Path) -> Result<(), String> {
    let spare = |s: &[[u8; SPARE]], p: usize| s.get(p).copied().unwrap_or([0xFF; SPARE]);
    let old = dump.spare.as_deref().unwrap_or_default();
    let mut out = MAGIC.to_vec();
    let (was, is) = (dump.data.as_chunks::<PAGE>().0, data.as_chunks::<PAGE>().0);
    for (p, (was, is)) in was.iter().zip(is).enumerate() {
        let now = spare(spares, p);
        if was != is || spare(old, p) != now {
            out.extend((p as u32).to_be_bytes());
            out.extend(is);
            out.extend(now);
        }
    }
    swap_in(file, &out)
}

/// Have the flash as the console left it, or, without a good file, as it is at
/// the first start. Tells if the file is damaged.
fn restore(dump: &NandImage, file: Option<&Path>, now: &mut Pages) -> Result<Option<String>, String> {
    let mut damaged = None;
    if let Some(file) = file {
        match fs::read(file) {
            Ok(pages) if put_back(&pages, now) => return Ok(None),
            Ok(_) => damaged = Some(format!("{} is damaged", file.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", file.display())),
        }
    }
    choose_hd(dump.layout, now);
    Ok(damaged)
}

/// Put the pages of a file in their places; false, and nothing changed, if it
/// is damaged.
fn put_back(kept: &[u8], now: &mut Pages) -> bool {
    let Some(pages) = kept.strip_prefix(MAGIC) else { return false };
    let (pages, rest) = pages.as_chunks::<KEPT>();
    let at = |p: &[u8; KEPT]| u32::from_be_bytes([p[0], p[1], p[2], p[3]]) as usize;
    if !rest.is_empty() || pages.iter().any(|p| at(p) >= now.data.len() / PAGE) {
        return false;
    }
    for p in pages {
        now.data[at(p) * PAGE..][..PAGE].copy_from_slice(&p[4..4 + PAGE]);
        if let Some(spare) = now.spare.get_mut(at(p)) {
            spare.copy_from_slice(&p[4 + PAGE..]);
        }
    }
    true
}

/// Where the newest copy of the console's settings is, 0x800 bytes. It adds one
/// at each change (observed with kernels 17511 and 17559).
fn settings(layout: Option<SpareLayout>, now: &Pages) -> Option<usize> {
    const TYPE: u8 = 0x31;
    if !now.spare.is_empty() {
        // The names are free60's: FsSequence, from its lowest byte.
        let first = if layout? == SpareLayout::SmallBlock { 2 } else { 0 };
        let sequence = |s: &[u8; SPARE]| [6, 4, 3, first].map(|i| s[i]);
        let copies = now.spare.iter().enumerate().step_by(0x800 / PAGE).filter(|(_, s)| s[0xC] & 0x3F == TYPE);
        return copies.max_by_key(|&(p, s)| (sequence(s), p)).map(|(p, _)| p * PAGE);
    }
    // On eMMC one of two tables tells, by turns: a SHA-1 of the rest of it, a
    // version at 0x18, then block and size of what raw NAND calls type 0x30,
    // 0x31 and so on.
    let tables = [0x2FE_8000, 0x2FE_C000].into_iter().filter_map(|t| now.data.get(t..t + PAGE));
    let word = |t: &[u8], at: usize| u32::from_be_bytes(t[at..at + 4].try_into().unwrap());
    let newest = tables.filter(|t| sha1(&[&t[0x14..]]) == t[..0x14]).max_by_key(|t| word(t, 0x18))?;
    let block = word(newest, 0x1C + 4 * (TYPE as usize - 0x30)) >> 16;
    (block != 0).then_some(block as usize * 0x4000)
}

/// Width and height of the picture on a VGA screen in the settings, 16 bits
/// each (observed).
pub(crate) const VGA_SIZE: usize = 0x164;
/// What a console has there that was never on such a screen.
const NEVER_CHOSEN: [u32; 2] = [0, 640 << 16 | 480];
const HD: u32 = 1280 << 16 | 720;

/// The console has a VGA screen, for want of the chip that HDMI takes, and
/// starts with the smallest picture on one that is new to it. Choose 1280x720
/// there, unless its user has chosen another size. A damaged page stays one that
/// can be told.
fn choose_hd(layout: Option<SpareLayout>, now: &mut Pages) {
    let Some(at) = settings(layout, now).map(|s| s + VGA_SIZE) else { return };
    let page = at / PAGE;
    let whole = |data: &[u8]| now.spare.get(page).is_none_or(|spare| edc_ok(data, spare));
    if now.data.get(page * PAGE..(page + 1) * PAGE).is_some_and(whole)
        && NEVER_CHOSEN.iter().any(|n| n.to_be_bytes() == now.data[at..at + 4])
    {
        now.put(at, &HD.to_be_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xe_nand::{Keys, Nand};

    /// Pages in a block.
    const BLOCK: usize = 0x20;
    /// Where the programs end that start the console.
    const SYSTEM: usize = 0x3_0000 / PAGE;
    const SETTINGS: usize = SYSTEM + BLOCK;

    fn page(kind: u8, sequence: u8) -> [u8; SPARE] {
        let mut s = [0; SPARE];
        (s[2], s[5], s[0xC]) = (sequence, 0xFF, kind);
        s
    }

    fn nand(size: usize) -> Nand {
        let mut data = vec![0; size];
        data[..2].copy_from_slice(&[0xFF, 0x4F]);
        let mut put = |at: usize, v: u32| data[at..at + 4].copy_from_slice(&v.to_be_bytes());
        put(0x8, 0x8000);
        put(0xC, 0x1_0000);
        put(0x68, 2 << 16);
        put(0x70, 0x1_0000);
        Nand::open(data, &Keys::default()).unwrap()
    }

    /// With two blocks of settings, of which the first is newer and has two
    /// copies.
    fn raw() -> Nand {
        let mut n = nand(0x8_0000);
        let mut spare = vec![[0xFF; SPARE]; 0x8_0000 / PAGE];
        spare[SETTINGS..][..8].fill(page(0x31, 3));
        spare[SETTINGS + BLOCK..][..BLOCK].fill(page(0x31, 2));
        spare[SETTINGS..][..2 * BLOCK].iter_mut().for_each(|s| fix_edc(&[0; PAGE], s));
        (n.image.spare, n.image.layout) = (Some(spare), Some(SpareLayout::SmallBlock));
        n
    }

    fn emmc() -> Nand {
        let mut n = nand(48 << 20);
        for (at, version, block) in [(0x2FE_8000, 1, 0x310), (0x2FE_C000, 2, 0x311)] {
            let t = &mut n.image.data[at..at + PAGE];
            t[0x1B] = version;
            t[0x20..0x22].copy_from_slice(&u16::to_be_bytes(block));
            let sum = sha1(&[&t[0x14..]]);
            t[..0x14].copy_from_slice(&sum);
        }
        n
    }

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("xeos-flash-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn start(nand: Nand, dir: &Path, keep: bool) -> (Kept, Soc, Vec<String>) {
        let (mut soc, mut notes) = (Soc::new(nand.image.data.clone(), [0; 12]), Vec::new());
        soc.nand_spare = nand.image.spare.clone().unwrap_or_default();
        let kept = Kept::start(nand.image, &nand.header, Some(&dir.join("settings.bin")), keep, &mut soc, &mut notes).unwrap();
        (kept, soc, notes)
    }

    fn size(soc: &Soc, settings: usize) -> u32 {
        u32::from_be_bytes(soc.nand[settings + VGA_SIZE..][..4].try_into().unwrap())
    }

    #[test]
    fn what_a_console_writes_is_there_at_its_next_start() {
        let dir = folder("next");
        let (kept, mut soc, _) = start(raw(), &dir, true);
        soc.nand[(SETTINGS + 8) * PAGE] = 7;
        soc.nand_spare[SETTINGS + 9] = page(0x31, 3);
        kept.save(&soc).unwrap();
        let (_, again, notes) = start(raw(), &dir, true);
        assert!(again.nand == soc.nand && again.nand_spare == soc.nand_spare && notes.is_empty());

        // What one console wrote is not for another.
        let mut other = raw();
        other.image.data[0x100] = 2;
        assert_eq!(start(other, &dir, true).1.nand[(SETTINGS + 8) * PAGE], 0);

        let (kept, mut soc, _) = start(emmc(), &dir, true);
        soc.nand[0x312 * 0x4000] = 8;
        kept.save(&soc).unwrap();
        assert!(start(emmc(), &dir, true).1.nand == soc.nand);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_console_starts_in_hd_until_a_size_is_chosen() {
        let dir = folder("hd");
        let newest = (SETTINGS + 4) * PAGE;
        let (kept, mut soc, _) = start(raw(), &dir, true);
        assert_eq!([newest, SETTINGS * PAGE, (SETTINGS + BLOCK) * PAGE].map(|s| size(&soc, s)), [HD, 0, 0]);
        assert!(xe_nand::image::edc_ok(&soc.nand[newest..][..PAGE], &soc.nand_spare[SETTINGS + 4]));
        assert_eq!(size(&start(emmc(), &dir, true).1, 0x311 * 0x4000), HD);

        let small = NEVER_CHOSEN[1];
        soc.nand[newest + VGA_SIZE..][..4].copy_from_slice(&small.to_be_bytes());
        kept.save(&soc).unwrap();
        assert_eq!(size(&start(raw(), &dir, true).1, newest), small);

        let (full, mut chosen) = (1920 << 16 | 1080, raw());
        chosen.image.data[newest + VGA_SIZE..][..4].copy_from_slice(&u32::to_be_bytes(full));
        assert_eq!(size(&start(chosen, &dir, true).1, newest), full);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_console_starts_with_what_was_changed_while_it_was_off() {
        let dir = folder("off");
        let file = dir.join("settings.bin");
        for (nand, at) in [(raw as fn() -> Nand, (SETTINGS + 4) * PAGE), (emmc, 0x311 * 0x4000)] {
            let mut r = Record::open(nand().image, &file).unwrap();
            r.put(0x2C, &[0, 0, 0, 3]);
            r.save().unwrap();
            let (_, soc, _) = start(nand(), &dir, true);
            assert_eq!((soc.nand[at + 0x2F], size(&soc, at)), (3, HD), "with the size of a first start");
            // Nothing else is another.
            let other = soc.nand.iter().zip(&nand().image.data).filter(|(a, b)| a != b).count();
            assert_eq!(other, 1 + HD.to_be_bytes().iter().filter(|b| **b != 0).count());
            let page = at / PAGE;
            assert!(soc.nand_spare.get(page).is_none_or(|s| edc_ok(&soc.nand[at..at + PAGE], s)));
        }

        let kept = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect::<Vec<_>>();
        for file in &kept {
            fs::write(file, b"damaged").unwrap();
        }
        assert!(Record::open(raw().image, &file).is_err_and(|e| e.contains("damaged")));
        let mut without = nand(0x8_0000);
        without.image.data[0x100] = 1;
        assert!(Record::open(without.image, &file).is_err_and(|e| e.contains("no settings")));
        for page in [SETTINGS + 4, SETTINGS + 5] {
            let mut torn = raw();
            torn.image.data[page * PAGE] = 1;
            assert!(Record::open(torn.image, &file).is_err_and(|e| e.contains("damaged")));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn nothing_is_kept_of_a_system_update_or_without_being_asked() {
        let dir = folder("not");
        let (kept, soc, _) = start(raw(), &dir, false);
        kept.save(&soc).unwrap();
        let (kept, mut soc, _) = start(raw(), &dir, true);
        soc.nand[SYSTEM * PAGE - 1] = 1;
        kept.save(&soc).unwrap();
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_file_is_left_out() {
        let dir = folder("damaged");
        let (kept, soc, _) = start(raw(), &dir, true);
        kept.save(&soc).unwrap();
        let file = kept.file.unwrap();
        let mut far = fs::read(&file).unwrap();
        far[8] = 0xFF;
        for bad in [&b"xeosnand and too little"[..], b"", &far] {
            fs::write(&file, bad).unwrap();
            let (_, again, notes) = start(raw(), &dir, true);
            assert!(notes[0].contains("damaged") && again.nand == soc.nand);
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
