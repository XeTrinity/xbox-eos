//! What a console with a NAND dump writes to its flash, such as its settings and
//! system updates, kept for its next start in a file of our own: a dump is never
//! written to.

use std::mem::take;
use std::path::{Path, PathBuf};
use std::{fs, io};

use xe_crypto::sha1;
use xe_machine::Soc;
use xe_nand::files::{BLOCK, Files};
use xe_nand::image::{PAGE, SPARE, edc_ok};
use xe_nand::{Keys, Nand, NandHeader, NandImage};

use crate::options::StartDisc;
use crate::setup::{opens_keyvault, put_aside};
use crate::{BootConfig, consoles, swap_in};

/// Followed by the SHA-1 of the rest, which is the pages.
const MAGIC: &[u8; 8] = b"xeosnan2";
/// Files from before updates were kept: only pages, and none of the programs that
/// start the console.
const OLD_MAGIC: &[u8; 8] = b"xeosnand";
/// A page in the file: its number, data and spare bytes.
const KEPT: usize = 4 + PAGE + SPARE;

/// A console with a NAND dump as it is at its next start.
pub(crate) struct Opened {
    pub nand: Nand,
    pub keys: Keys,
    pub kept: Kept,
    /// It would not start with what is kept: this is the console in the dump.
    pub damaged: bool,
}

pub(crate) fn open(cfg: &BootConfig) -> Result<Opened, String> {
    let mut keys = cfg.console_keys()?;
    let raw = fs::read(&cfg.nand).map_err(|e| format!("{}: {e}", cfg.nand.display()))?;
    let dump = NandImage::from_bytes(raw)?;
    let opens = |k: &[u8; 16]| NandHeader::parse(&dump).is_ok_and(|h| opens_keyvault(&dump, &h, k));
    if keys.cpu.is_some_and(|k| !opens(&k))
        && let Ok(Some(listed)) = cfg.listed_cpu_key()
        && opens(&listed)
    {
        keys.cpu = Some(listed);
    }
    let kept = Kept::of(dump, cfg.settings.as_deref());
    let flash = kept.flash()?;
    let there = flash.is_some();
    if let Some(nand) = flash.flatten().and_then(|f| Nand::of(f, &keys).ok()).filter(starts) {
        return Ok(Opened { nand, keys, kept, damaged: false });
    }
    let nand = Nand::of(kept.first(), &keys)?;
    // If the dump does not start either, it is the keys that are wrong.
    let damaged = there && starts(&nand);
    Ok(Opened { nand, keys, kept, damaged })
}

/// Whether the keys open its first loader.
fn starts(n: &Nand) -> bool {
    n.chain.loaders.first().is_some_and(|l| l.slot.is_none() && l.decrypted.is_some())
}

/// Have the console start as in its NAND dump again, without the updates it has
/// installed and the settings it has changed.
pub fn forget(cfg: &BootConfig) -> Result<(), String> {
    let raw = fs::read(&cfg.nand).map_err(|e| format!("{}: {e}", cfg.nand.display()))?;
    Kept::of(NandImage::from_bytes(raw)?, cfg.settings.as_deref()).forget()
}

pub(crate) struct Kept {
    dump: NandImage,
    file: Option<PathBuf>,
}

impl Kept {
    /// What is kept beside `file` is for this dump alone.
    pub fn of(dump: NandImage, file: Option<&Path>) -> Kept {
        let file = file.map(|f| {
            let id = consoles::id(&dump);
            f.with_file_name(format!("{}-{id}.bin", f.file_stem().unwrap_or_default().to_string_lossy()))
        });
        Kept { dump, file }
    }

    /// The flash at the console's first start.
    fn first(&self) -> NandImage {
        let mut flash = self.dump.clone();
        choose_hd(&mut flash);
        flash
    }

    /// The flash as the console left it, or None if it has not changed it yet. If
    /// there is one and it is damaged, that is None inside.
    pub fn flash(&self) -> Result<Option<Option<NandImage>>, String> {
        let Some(file) = &self.file else { return Ok(None) };
        match fs::read(file) {
            Ok(kept) => Ok(Some(restore(&kept, &self.dump))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", file.display())),
        }
    }

    /// Leave the file as it is from now on.
    pub fn stop(&mut self) {
        self.file = None;
    }

    /// Give a file that is of no use another name, so that nothing is lost.
    pub fn put_aside(&self) -> Result<(), String> {
        let Some(file) = &self.file else { return Ok(()) };
        let stem = file.file_stem().unwrap_or_default().to_string_lossy();
        put_aside(file, &stem).map_err(|e| format!("{}: {e}", file.display()))
    }

    /// Whether the console starts although it was in the middle of what it has written:
    /// that is only settings then, and no part of an update.
    pub fn only_settings(&self, soc: &mut Soc) -> bool {
        let spare = Some(take(&mut soc.nand_spare)).filter(|s| !s.is_empty());
        let flash = NandImage { data: take(&mut soc.nand), spare, layout: self.dump.layout, raw_len: self.dump.raw_len };
        let free = |files: Files| soc.nand_changed.iter().all(|&p| files.is_free(&flash, p as usize * PAGE / BLOCK));
        let only = Files::of(&flash).is_ok_and(free);
        (soc.nand, soc.nand_spare) = (flash.data, flash.spare.unwrap_or_default());
        only
    }

    pub fn save(&self, soc: &Soc) -> Result<(), String> {
        let Some(chosen) = soc.chosen_start else { return self.keep(&soc.nand, &soc.nand_spare) };
        let spare = Some(soc.nand_spare.clone()).filter(|s| !s.is_empty());
        let mut flash = NandImage { data: soc.nand.clone(), spare, layout: self.dump.layout, raw_len: self.dump.raw_len };
        StartDisc { chosen }.of_flash(&mut flash);
        self.keep(&flash.data, flash.spare.as_deref().unwrap_or_default())
    }

    /// Have the console start with this flash from now on.
    pub fn keep(&self, data: &[u8], spares: &[[u8; SPARE]]) -> Result<(), String> {
        let Some(file) = &self.file else { return Ok(()) };
        let spare = |s: &[[u8; SPARE]], p: usize| s.get(p).copied().unwrap_or([0xFF; SPARE]);
        let old = self.dump.spare.as_deref().unwrap_or_default();
        let mut pages = Vec::new();
        let (was, is) = (self.dump.data.as_chunks::<PAGE>().0, data.as_chunks::<PAGE>().0);
        for (p, (was, is)) in was.iter().zip(is).enumerate() {
            let now = spare(spares, p);
            if was != is || spare(old, p) != now {
                pages.extend((p as u32).to_be_bytes());
                pages.extend(is);
                pages.extend(now);
            }
        }
        swap_in(file, &[&MAGIC[..], &sha1(&[&pages]), &pages].concat())
    }

    /// Have the console as in the dump at its next start.
    fn forget(&self) -> Result<(), String> {
        let Some(file) = &self.file else { return Ok(()) };
        match fs::remove_file(file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(format!("{}: {e}", file.display())),
            _ => Ok(()),
        }
    }
}

/// The dump with the pages of a file in their places; None if that is damaged.
fn restore(kept: &[u8], dump: &NandImage) -> Option<NandImage> {
    let pages = match kept.strip_prefix(MAGIC) {
        Some(rest) => rest.split_first_chunk().filter(|(sum, pages)| sha1(&[pages]) == **sum)?.1,
        None => kept.strip_prefix(OLD_MAGIC)?,
    };
    let (pages, rest) = pages.as_chunks::<KEPT>();
    let at = |p: &[u8; KEPT]| u32::from_be_bytes([p[0], p[1], p[2], p[3]]) as usize;
    if !rest.is_empty() || pages.iter().any(|p| at(p) >= dump.page_count()) {
        return None;
    }
    let mut flash = dump.clone();
    for p in pages {
        flash.data[at(p) * PAGE..][..PAGE].copy_from_slice(&p[4..4 + PAGE]);
        if let Some(spare) = flash.spare.as_mut().and_then(|s| s.get_mut(at(p))) {
            spare.copy_from_slice(&p[4 + PAGE..]);
        }
    }
    Some(flash)
}

/// The console's settings, 0x800 bytes. It adds a copy at each change (observed
/// with kernels 17511 and 17559).
const SETTINGS_KIND: u8 = 0x31;

/// The settings in the console's flash, while it is off.
pub(crate) struct Record {
    kept: Kept,
    flash: NandImage,
    /// Where they are.
    at: usize,
}

impl Record {
    pub const SIZE: usize = 0x800;

    pub fn open(cfg: &BootConfig) -> Result<Record, String> {
        let Opened { nand, kept, damaged, .. } = open(cfg)?;
        if damaged {
            return Err("What your console has saved is damaged. It will start as in your NAND backup.".into());
        }
        if !starts(&nand) {
            return Err("The keys in keys.toml do not open your NAND backup.".into());
        }
        Record::of(kept, nand.image)
    }

    fn of(kept: Kept, flash: NandImage) -> Result<Record, String> {
        let at = flash.newest(SETTINGS_KIND).filter(|at| at + Self::SIZE <= flash.data.len());
        let at = at.ok_or("There are no settings in your NAND backup.")?;
        if !(at / PAGE..(at + Self::SIZE) / PAGE).all(|page| whole(&flash, page)) {
            return Err("The settings of this console are damaged.".into());
        }
        Ok(Record { kept, flash, at })
    }

    pub fn bytes(&self) -> &[u8] {
        &self.flash.data[self.at..self.at + Self::SIZE]
    }

    /// `at` counts from their start.
    pub fn put(&mut self, at: usize, value: &[u8]) {
        put(&mut self.flash, self.at + at, value);
    }

    pub fn save(&self) -> Result<(), String> {
        self.kept.keep(&self.flash.data, self.flash.spare.as_deref().unwrap_or_default())
    }
}

/// Whether a page is there and not damaged. On eMMC there is nothing to check it by.
fn whole(flash: &NandImage, page: usize) -> bool {
    let spare = flash.spare.as_ref().and_then(|s| s.get(page));
    let data = flash.data.get(page * PAGE..(page + 1) * PAGE);
    data.is_some_and(|data| spare.is_none_or(|spare| edc_ok(data, spare)))
}

/// Change something that is in one page.
fn put(flash: &mut NandImage, at: usize, value: &[u8]) {
    let mut page = [0; PAGE];
    page.copy_from_slice(&flash.data[at / PAGE * PAGE..][..PAGE]);
    page[at % PAGE..][..value.len()].copy_from_slice(value);
    flash.write_page(at / PAGE, &page);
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
fn choose_hd(flash: &mut NandImage) {
    if setting(flash, VGA_SIZE).is_some_and(|size| NEVER_CHOSEN.contains(&size)) {
        set(flash, VGA_SIZE, HD);
    }
}

/// One of the settings by where it is among them. None if it is damaged or there are none.
pub(crate) fn setting(flash: &NandImage, at: usize) -> Option<u32> {
    let at = flash.newest(SETTINGS_KIND)? + at;
    whole(flash, at / PAGE).then(|| flash.u32_at(at))
}

pub(crate) fn set(flash: &mut NandImage, at: usize, value: u32) {
    if let Some(settings) = flash.newest(SETTINGS_KIND) {
        put(flash, settings + at, &value.to_be_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xe_nand::image::{SpareLayout, fix_edc};

    /// Pages in a block.
    const BLOCK: usize = 0x20;
    const SETTINGS: usize = 0x4_0000 / PAGE;

    fn page(kind: u8, sequence: u8) -> [u8; SPARE] {
        let mut s = [0; SPARE];
        (s[2], s[5], s[0xC]) = (sequence, 0xFF, kind);
        s
    }

    fn image(size: usize) -> NandImage {
        let mut data = vec![0; size];
        data[..2].copy_from_slice(&[0xFF, 0x4F]);
        NandImage::from_bytes(data).unwrap()
    }

    /// With two blocks of settings, of which the first is newer and has two
    /// copies.
    fn raw() -> NandImage {
        let mut n = image(0x8_0000);
        let mut spare = vec![[0xFF; SPARE]; 0x8_0000 / PAGE];
        spare[SETTINGS..][..8].fill(page(0x31, 3));
        spare[SETTINGS + BLOCK..][..BLOCK].fill(page(0x31, 2));
        spare[SETTINGS..][..2 * BLOCK].iter_mut().for_each(|s| fix_edc(&[0; PAGE], s));
        (n.spare, n.layout) = (Some(spare), Some(SpareLayout::SmallBlock));
        n
    }

    fn emmc() -> NandImage {
        let mut n = image(48 << 20);
        for (at, version, block) in [(0x2FE_8000, 1, 0x310), (0x2FE_C000, 2, 0x311)] {
            let t = &mut n.data[at..at + PAGE];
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

    fn start(dump: NandImage, dir: &Path) -> (Kept, Soc) {
        let kept = Kept::of(dump, Some(&dir.join("settings.bin")));
        let flash = kept.flash().unwrap().map_or_else(|| kept.first(), |f| f.expect("not damaged"));
        let mut soc = Soc::new(flash.data, [0; 12]);
        soc.nand_spare = flash.spare.unwrap_or_default();
        (kept, soc)
    }

    fn size(soc: &Soc, settings: usize) -> u32 {
        u32::from_be_bytes(soc.nand[settings + VGA_SIZE..][..4].try_into().unwrap())
    }

    #[test]
    fn what_a_console_writes_is_there_at_its_next_start() {
        let dir = folder("next");
        let (kept, mut soc) = start(raw(), &dir);
        soc.nand[0x8000] = 6;
        soc.nand[(SETTINGS + 8) * PAGE] = 7;
        soc.nand_spare[SETTINGS + 9] = page(0x31, 3);
        kept.save(&soc).unwrap();
        let (again, now) = start(raw(), &dir);
        assert!(now.nand == soc.nand && now.nand_spare == soc.nand_spare);

        // What one console wrote is not for another.
        let mut other = raw();
        other.data[0x100] = 2;
        assert_eq!(start(other, &dir).1.nand[(SETTINGS + 8) * PAGE], 0);

        assert_eq!([again.forget(), again.forget()], [Ok(()), Ok(())]);
        assert!(start(raw(), &dir).1.nand == again.first().data, "as in the dump again");

        let (kept, mut soc) = start(emmc(), &dir);
        soc.nand[0x312 * 0x4000] = 8;
        kept.save(&soc).unwrap();
        assert!(start(emmc(), &dir).1.nand == soc.nand);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_console_starts_in_hd_until_a_size_is_chosen() {
        let dir = folder("hd");
        let newest = (SETTINGS + 4) * PAGE;
        let (kept, mut soc) = start(raw(), &dir);
        assert_eq!([newest, SETTINGS * PAGE, (SETTINGS + BLOCK) * PAGE].map(|s| size(&soc, s)), [HD, 0, 0]);
        assert!(edc_ok(&soc.nand[newest..][..PAGE], &soc.nand_spare[SETTINGS + 4]));
        assert_eq!(size(&start(emmc(), &dir).1, 0x311 * 0x4000), HD);

        let small = NEVER_CHOSEN[1];
        soc.nand[newest + VGA_SIZE..][..4].copy_from_slice(&small.to_be_bytes());
        kept.save(&soc).unwrap();
        assert_eq!(size(&start(raw(), &dir).1, newest), small);

        let (full, mut chosen) = (1920 << 16 | 1080, raw());
        put(&mut chosen, newest + VGA_SIZE, &u32::to_be_bytes(full));
        assert_eq!(size(&start(chosen, &dir).1, newest), full);

        let mut torn = raw();
        torn.data[newest] = 1;
        assert!(start(torn.clone(), &dir).1.nand == torn.data, "a damaged page can still be told");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_console_starts_with_what_was_changed_while_it_was_off() {
        let dir = folder("off");
        let open = |dump: NandImage| {
            let kept = Kept::of(dump, Some(&dir.join("settings.bin")));
            let flash = kept.flash().unwrap().map_or_else(|| kept.first(), |f| f.expect("not damaged"));
            Record::of(kept, flash)
        };
        for (dump, at) in [(raw(), (SETTINGS + 4) * PAGE), (emmc(), 0x311 * 0x4000)] {
            let mut r = open(dump.clone()).unwrap();
            r.put(0x2C, &[0, 0, 0, 3]);
            r.save().unwrap();
            assert_eq!(open(dump.clone()).unwrap().bytes()[0x2C..0x30], [0, 0, 0, 3]);
            let soc = start(dump.clone(), &dir).1;
            assert_eq!((soc.nand[at + 0x2F], size(&soc, at)), (3, HD), "with the size of a first start");
            let other = soc.nand.iter().zip(&dump.data).filter(|(a, b)| a != b).count();
            assert_eq!(other, 1 + HD.to_be_bytes().iter().filter(|b| **b != 0).count(), "and nothing else");
            assert!(soc.nand_spare.get(at / PAGE).is_none_or(|s| edc_ok(&soc.nand[at..at + PAGE], s)));
        }

        assert!(open(image(0x8_0000)).is_err_and(|e| e.contains("no settings")));
        for page in [SETTINGS + 4, SETTINGS + 5] {
            let mut torn = raw();
            torn.data[page * PAGE] = 1;
            assert!(open(torn).is_err_and(|e| e.contains("damaged")));
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_console_that_starts_the_disc_once_keeps_what_was_chosen() {
        const FLAGS: usize = 0x38;
        let dir = folder("once");
        for (dump, settings) in [(raw(), (SETTINGS + 4) * PAGE), (emmc(), 0x311 * 0x4000)] {
            let kept = Kept::of(dump.clone(), Some(&dir.join("settings.bin")));
            let mut flash = kept.first();
            let chosen = StartDisc::in_flash(&mut flash).map(|s| s.chosen);
            let mut soc = Soc::new(flash.data, [0; 12]);
            soc.chosen_start = chosen;
            soc.nand_spare = flash.spare.unwrap_or_default();
            assert_eq!(soc.nand[settings + FLAGS..][..4], [0, 0, 0x20, 0]);
            assert!(soc.nand_spare.get(settings / PAGE).is_none_or(|s| edc_ok(&soc.nand[settings..][..PAGE], s)));
            kept.save(&soc).unwrap();
            let (_, next) = start(dump.clone(), &dir);
            let first = Kept::of(dump, None).first();
            assert!(next.nand == first.data && next.nand_spare == first.spare.unwrap_or_default());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_file_is_not_used() {
        let dir = folder("damaged");
        let (kept, mut soc) = start(raw(), &dir);
        soc.nand[0x8000] = 6;
        kept.save(&soc).unwrap();
        let file = kept.file.clone().unwrap();
        let good = fs::read(&file).unwrap();
        let mut flipped = good.clone();
        *flipped.last_mut().unwrap() ^= 1;
        let far = [&OLD_MAGIC[..], &[0xFF; KEPT]].concat();
        // Cut off after a whole number of pages, too.
        for bad in [&b"xeosnan2 and too little"[..], b"", &flipped, &good[..MAGIC.len() + 20], &far] {
            fs::write(&file, bad).unwrap();
            assert!(matches!(kept.flash(), Ok(Some(None))));
        }
        let old = [&OLD_MAGIC[..], &good[MAGIC.len() + 20..]].concat();
        fs::write(&file, old).unwrap();
        assert!(start(raw(), &dir).1.nand == soc.nand, "a file from before there was a sum");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_computer_that_goes_off_while_it_writes_leaves_the_flash_from_before() {
        let dir = folder("cut");
        let (kept, mut soc) = start(raw(), &dir);
        soc.nand[0x8000] = 6;
        kept.save(&soc).unwrap();
        let file = kept.file.clone().unwrap();
        fs::write(file.with_extension("new"), &fs::read(&file).unwrap()[..100]).unwrap();
        let (kept, mut now) = start(raw(), &dir);
        assert!(now.nand == soc.nand);
        now.nand[0x8000] = 7;
        kept.save(&now).unwrap();
        assert!(start(raw(), &dir).1.nand == now.nand);
        fs::remove_dir_all(dir).unwrap();
    }
}
