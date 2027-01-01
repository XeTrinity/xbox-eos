//! Works out what the files and typed keys a user brings are, whether they
//! belong together, and what is still missing to start their console.

use std::cmp::Reverse;
use std::path::{Path, PathBuf};

use xe_crypto::parse_hex;
use xe_machine::fuses;
use xe_nand::{Keys, Nand, NandImage, boot};

use crate::about::About;
use crate::settings::Settings;
use crate::{BootConfig, consoles};

type Key = [u8; 16];

const SMALLEST_NAND: u64 = 1 << 20;
const LARGEST_NAND: u64 = 600 << 20;
const LARGEST_TEXT: u64 = 1 << 20;
/// How many files of a folder are looked at.
const MOST_FILES: usize = 20_000;

/// A NAND backup by its own merits: nothing here depends on the keys.
pub struct Backup {
    pub path: PathBuf,
    /// The size of the chip without spare data, in MB.
    pub megabytes: usize,
    /// Pages whose check bytes are wrong.
    pub damaged: usize,
    /// Shorter or longer than the chips consoles have.
    pub odd_size: bool,
    nand: Nand,
    raw: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Label {
    Cpu,
    OneBl,
    /// Typed, and nothing said what it is.
    Typed,
    /// The same in a file, which may be about something else.
    Stray,
}

/// Everything found so far.
#[derive(Default)]
pub struct Collection {
    backups: Vec<Backup>,
    /// How many of the backups were the console's already, and not brought to replace it.
    settled: usize,
    /// How many of the keys were here already, for this console or another.
    settled_keys: usize,
    keys: Vec<(Label, Key)>,
    security_values: Vec<u64>,
    rom_pubkey: Option<Vec<u8>>,
    /// What each file that was of use is, in the order they came.
    pub found: Vec<(PathBuf, String)>,
    /// Files that look right and are not, with the reason.
    pub refused: Vec<(PathBuf, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Here and checked, with what is known about it.
    Good(String),
    Missing,
    /// Here, but it cannot be used.
    Bad(String),
}

impl State {
    pub fn good(&self) -> bool {
        matches!(self, State::Good(_))
    }
}

/// What a console needs, each checked against the others.
pub struct Verdict {
    pub nand: State,
    pub cpu_key: State,
    pub onebl: State,
    /// Only games need it.
    pub security_value: State,
    /// Things that may go wrong later.
    pub warnings: Vec<String>,
    backup: Option<usize>,
    keys: Keys,
}

impl Verdict {
    /// Whether the console can be started.
    pub fn ready(&self) -> bool {
        self.nand.good() && self.cpu_key.good() && self.onebl.good()
    }
}

/// The key with its last 22 bits, which check the others, worked out anew.
fn with_check_bits(key: &Key) -> Key {
    const COUNTED: usize = 106;
    let (mut out, mut check, mut parity) = (*key, 0u32, 0);
    for n in 0..128 {
        let bit = if n < COUNTED {
            let bit = (key[n / 8] >> (n % 8) & 1) as u32;
            check ^= bit;
            check ^= if check & 1 != 0 { 0x36_0325 } else { 0 };
            bit
        } else if n < 127 {
            check & 1
        } else {
            parity
        };
        parity ^= bit;
        check >>= 1;
        out[n / 8] = out[n / 8] & !(1 << (n % 8)) | (bit as u8) << (n % 8);
    }
    out
}

/// Whether the bits of a CPU key agree with its own check bits, which rules
/// out typing mistakes.
pub fn valid_cpu_key(key: &Key) -> bool {
    let counted = key[..13].iter().map(|b| b.count_ones()).sum::<u32>() + (key[13] & 3).count_ones();
    counted == 53 && with_check_bits(key) == *key
}

fn hex_words(line: &str) -> impl Iterator<Item = (usize, &str)> {
    line.split(|c: char| !c.is_ascii_alphanumeric()).map(move |w| {
        let at = w.as_ptr() as usize - line.as_ptr() as usize;
        let digits = w.strip_prefix("0x").unwrap_or(w);
        (at, if digits.bytes().all(|b| b.is_ascii_hexdigit()) { digits } else { "" })
    })
}

impl Collection {
    /// Take in a file, or every file in a folder and the folders in it.
    pub fn add(&mut self, path: &Path) {
        // In a folder of ours it is the first console, not the others kept in there.
        let ours = ["nand.bin", "settings.toml"].iter().any(|f| path.join(f).exists());
        let others = ours.then(|| consoles::store(path));
        self.walk(path, others.as_deref(), &mut { MOST_FILES }, true);
    }

    fn walk(&mut self, path: &Path, except: Option<&Path>, left: &mut usize, asked_for: bool) {
        if !path.is_dir() {
            return self.file(path, asked_for);
        }
        let Ok(entries) = std::fs::read_dir(path) else {
            return self.refused.push((path.into(), "this folder cannot be opened".into()));
        };
        let mut entries: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        entries.sort_by_key(|p| (p.is_dir(), p.clone()));
        for p in entries {
            if *left == 0 {
                return;
            }
            *left -= 1;
            // A link may lead back to where it is.
            if !p.is_symlink() && !set_aside(&p) && Some(&*p) != except {
                self.walk(&p, except, left, false);
            }
        }
    }

    fn file(&mut self, path: &Path, asked_for: bool) {
        use std::io::Read;
        let mut refuse = |why: String| self.refused.push((path.into(), why));
        let opened = std::fs::File::open(path).and_then(|f| Ok((f.metadata()?.len(), f)));
        let (len, file) = match opened {
            Ok(f) => f,
            Err(e) => {
                return if asked_for {
                    refuse(format!("it cannot be read: {e}"))
                };
            }
        };
        let mut start = Vec::new();
        if (&file).take(0x8000).read_to_end(&mut start).is_err() {
            return;
        }
        if start.starts_with(&[0xFF, 0x4F]) || start.starts_with(&[0x0F, 0x4F]) {
            if len < SMALLEST_NAND * 8 {
                return refuse("only the start of a NAND, as tools make it to install XeLL. The whole backup is needed.".into());
            }
            if len > LARGEST_NAND {
                return refuse("starts like a NAND backup, but is far too large".into());
            }
            return match std::fs::read(path).map_err(|e| e.to_string()).and_then(|raw| self.backup(path, raw)) {
                Ok(()) => {}
                Err(e) => self.refused.push((path.into(), e)),
            };
        }
        if len == 0x8000 && self.boot_rom(&start) {
            return self.found.push((path.into(), "boot ROM, with the 1BL key".into()));
        }
        let text = (len <= LARGEST_TEXT).then(|| std::fs::read(path).ok().filter(|t| !t.contains(&0))).flatten();
        let mut what = Vec::new();
        if let Some(t) = text.map(|t| String::from_utf8_lossy(&t).into_owned()) {
            what = self.text(&t);
            if what.is_empty() {
                what.extend(self.bare(&t, Label::Stray).filter(|w| *w != "key").map(str::to_string));
            }
        }
        if !what.is_empty() {
            self.found.push((path.into(), what.join(", ")));
        } else if asked_for {
            self.refused.push((path.into(), "not a NAND backup, and there is no key or fuse listing in it".into()));
        }
    }

    fn backup(&mut self, path: &Path, raw: Vec<u8>) -> Result<(), String> {
        if self.backups.iter().any(|b| b.raw == raw) {
            self.found.push((path.into(), "the same NAND backup again".into()));
            return Ok(());
        }
        let nand = Nand::open(raw.clone(), &Keys::default())?;
        if nand.chain.loaders.is_empty() {
            return Err("a NAND backup without a bootloader in it: the backup is damaged".into());
        }
        let size = nand.image.data.len();
        let megabytes = size >> 20;
        let damaged = nand.image.check_edc().map_or(0, |r| r.bad_pages.len());
        let odd_size = !matches!(size, 0x100_0000 | 0x300_0000 | 0x400_0000 | 0x1000_0000 | 0x2000_0000);
        self.found.push((path.into(), format!("NAND backup, {megabytes} MB")));
        self.backups.push(Backup { path: path.into(), megabytes, damaged, odd_size, nand, raw });
        Ok(())
    }

    /// Take the key out of a dump of the processor's boot ROM.
    fn boot_rom(&mut self, rom: &[u8]) -> bool {
        let table = u32::from_be_bytes(rom[0xFC..0x100].try_into().unwrap()) as usize;
        let Some(table) = rom.get(table..table + 0x158) else { return false };
        let key: Key = table[0x148..].try_into().unwrap();
        if table[..0x110].iter().filter(|&&b| b == 0).count() > 0x80 || key == [0; 16] {
            return false;
        }
        self.keys.push((Label::OneBl, key));
        self.rom_pubkey = Some(table[..0x110].to_vec());
        true
    }

    /// Take in keys and fuses from text: a file, or what was typed. Tells
    /// what was in it.
    fn text(&mut self, text: &str) -> Vec<String> {
        let mut what = Vec::new();
        if let Ok(rows) = fuses::parse(text) {
            self.keys.push((Label::Cpu, fuses::cpu_key(&rows)));
            what.push("fuses".to_string());
        }
        let mut note = |s: &str| {
            if !what.iter().any(|w| w == s) {
                what.push(s.to_string())
            }
        };
        for line in text.lines() {
            let lower = line.to_ascii_lowercase();
            let mut from = 0;
            for (at, word) in hex_words(line).filter(|w| matches!(w.1.len(), 16 | 32)) {
                let before = &lower[std::mem::replace(&mut from, at + word.len())..at];
                let bytes = parse_hex(word).unwrap();
                if let Ok(eight) = <[u8; 8]>::try_from(&bytes[..]) {
                    if before.contains("security") {
                        self.security_values.push(u64::from_be_bytes(eight));
                        note("security value");
                    }
                    continue;
                }
                let label = if before.contains("1bl") || before.contains("onebl") {
                    Label::OneBl
                } else if before.contains("cpu") {
                    Label::Cpu
                } else {
                    continue;
                };
                self.keys.push((label, bytes.try_into().unwrap()));
                note(if label == Label::Cpu { "CPU key" } else { "1BL key" });
            }
        }
        if let Ok(k) = Keys::parse(text) {
            self.rom_pubkey = k.rom_pubkey.or(self.rom_pubkey.take());
        }
        what
    }

    /// Take in what the user typed or pasted. Tells what it is.
    pub fn typed(&mut self, text: &str) -> Result<String, String> {
        let what = self.text(text);
        if !what.is_empty() {
            return Ok(what.join(", "));
        }
        let written = text.trim().trim_start_matches("0x").chars().filter(|c| !c.is_whitespace());
        if written.clone().any(|c| !c.is_ascii_hexdigit()) {
            return Err("A key has only the digits 0 to 9 and the letters A to F.".into());
        }
        let digits = written.count();
        self.bare(text, Label::Typed)
            .map(str::to_string)
            .ok_or_else(|| format!("That has {digits} digits. The CPU key and the 1BL key have 32, the security value has 16."))
    }

    /// A key with nothing around it to say what it is.
    fn bare(&mut self, text: &str, unknown: Label) -> Option<&'static str> {
        let bytes = parse_hex(text).ok()?;
        if unknown == Label::Typed
            && let Ok(eight) = <[u8; 8]>::try_from(&bytes[..])
        {
            self.security_values.push(u64::from_be_bytes(eight));
            return Some("security value");
        }
        let key: Key = bytes.try_into().ok()?;
        if valid_cpu_key(&key) {
            self.keys.push((Label::Cpu, key));
            return Some("CPU key");
        }
        self.keys.push((unknown, key));
        if self.backups.iter().any(|b| opens_loader(&b.nand, &key)) { Some("1BL key") } else { Some("key") }
    }

    /// The user's own console in use, or what there is of one.
    pub fn of_home(home: &Path) -> Collection {
        let mut c = Collection::for_another(home);
        let folder = consoles::folder(home, &Settings::load(home).0);
        let has = BootConfig::in_folder(&folder);
        if has.complete() {
            [&has.nand, &has.keys, &has.fuses].into_iter().filter(|p| p.exists()).for_each(|p| c.add(p));
            c.settle();
        } else if folder.is_dir() {
            c.walk(&folder, Some(&consoles::store(home)), &mut { MOST_FILES }, true);
        }
        c
    }

    /// The start of one more console: the keys of those that are here, as some are the
    /// same for all.
    pub fn for_another(home: &Path) -> Collection {
        let mut c = Collection::default();
        for has in consoles::all(home) {
            [&has.keys, &has.fuses].into_iter().filter(|p| p.exists()).for_each(|p| c.file(p, false));
        }
        c.settle();
        c
    }

    /// What is here so far is not news.
    pub fn settle(&mut self) {
        self.found.clear();
        (self.settled, self.settled_keys) = (self.backups.len(), self.keys.len());
    }

    pub fn is_empty(&self) -> bool {
        self.backups.is_empty() && self.keys.is_empty() && self.security_values.is_empty()
    }

    pub fn verdict(&self) -> Verdict {
        let cpu_keys: Vec<Key> = self.keys.iter().filter(|k| k.0 == Label::Cpu).map(|k| k.1).collect();
        // Tools name the images they make to be written back; the console's
        // own is preferred.
        let made = |b: &Backup| {
            let name = b.path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            name.contains("updflash") || name.contains("glitch") || name.contains("freeboot")
        };
        let opens = |b: &Backup| cpu_keys.iter().any(|k| opens_keyvault(&b.nand.image, &b.nand.header, k));
        let backup = (0..self.backups.len()).min_by_key(|&i| {
            let b = &self.backups[i];
            (!opens(b), b.odd_size, i < self.settled, made(b), b.damaged, Reverse(i))
        });
        let b = backup.map(|i| &self.backups[i]);
        let cpu = b.and_then(|b| cpu_keys.iter().find(|k| opens_keyvault(&b.nand.image, &b.nand.header, k)));
        let onebl = b.and_then(|b| self.keys.iter().map(|k| k.1).find(|k| opens_loader(&b.nand, k)));
        let mut warnings = Vec::new();

        let nand = match b {
            None => match self.refused.iter().find(|r| r.1.contains("NAND") && !r.1.starts_with("not")) {
                Some((path, why)) => State::Bad(format!("{}: {why}", path.file_name().unwrap_or_default().to_string_lossy())),
                None => State::Missing,
            },
            Some(b) => {
                if b.damaged > 0 {
                    warnings.push(format!(
                        "{} of the backup's pages were read wrongly. If the console does not start, read the NAND again.",
                        b.damaged
                    ));
                }
                if b.odd_size {
                    warnings.push(format!(
                        "The backup has {} MB, which is not the size of any console's NAND. It may be cut off.",
                        b.megabytes
                    ));
                }
                State::Good(format!("{} MB", b.megabytes))
            }
        };
        // That the key of another console does not fit is no fault.
        let brought = self.keys[self.settled_keys..].iter().any(|k| k.0 == Label::Cpu);
        let in_use = backup.is_some_and(|i| i < self.settled);
        let cpu_key = match (b, cpu) {
            (Some(_), Some(_)) => State::Good("It opens the NAND.".into()),
            _ if cpu_keys.is_empty() || !brought && !in_use => State::Missing,
            (None, _) => State::Good("Not checked yet: that takes the NAND backup.".into()),
            (Some(_), None) => {
                State::Bad("The CPU key does not open this NAND. They are from two different consoles, or a digit is wrong.".into())
            }
        };
        let claimed = self.keys.iter().any(|k| matches!(k.0, Label::OneBl | Label::Typed));
        let onebl_state = match (b, onebl) {
            (Some(_), Some(_)) => State::Good("It opens the first bootloader.".into()),
            (None, _) if claimed => State::Good("Not checked yet: that takes the NAND backup.".into()),
            (Some(_), None) if claimed => {
                State::Bad("The key given does not open the first bootloader. Check it for a wrong digit.".into())
            }
            _ => State::Missing,
        };
        let security = self.security_values.last().copied();
        Verdict {
            nand,
            cpu_key,
            onebl: onebl_state,
            security_value: security
                .map_or(State::Missing, |_| State::Good("It is only put to use when a game starts, so it cannot be checked here.".into())),
            warnings,
            backup,
            keys: Keys { cpu: cpu.copied(), dvd: None, onebl, rom_pubkey: self.rom_pubkey.clone(), security_value: security },
        }
    }

    pub fn about(&self, v: &Verdict) -> Option<About> {
        let nand = Nand::open(self.backups[v.backup?].raw.clone(), &v.keys).ok()?;
        Some(About::of(&nand))
    }

    /// The id of a console that is whole.
    pub(crate) fn id(&self, v: &Verdict) -> Option<String> {
        v.backup.filter(|_| v.ready()).map(|i| consoles::id(&self.backups[i].nand.image))
    }

    /// Keep a copy of what the console needs in `dir`, under the names
    /// [`crate::BootConfig::in_folder`] looks for. Returns whether that was any news.
    pub fn store(&self, v: &Verdict, dir: &Path) -> Result<bool, String> {
        let (Some(b), true) = (v.backup.map(|i| &self.backups[i]), v.ready()) else {
            return Err("something is still missing".into());
        };
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let nand = keep(dir, "nand", "bin", &b.raw)?;
        Ok(keep(dir, "keys", "toml", v.keys.write().as_bytes())? || nand)
    }
}

pub fn unlink(home: &Path) -> Result<(), String> {
    let has = BootConfig::in_folder(home);
    let away = |(p, stem): (&PathBuf, &str)| put_aside(p, stem).map_err(|e| format!("{}: {e}", p.display()));
    [(&has.nand, "nand"), (&has.fuses, "fuses"), (&has.keys, "keys")].into_iter().filter(|f| f.0.exists()).try_for_each(away)
}

/// Give a file a name that is free.
pub(crate) fn put_aside(path: &Path, stem: &str) -> std::io::Result<()> {
    let ending = path.extension().unwrap_or_default().to_string_lossy();
    let data = std::fs::read(path)?;
    let free = |p: &PathBuf| !p.exists() || std::fs::read(p).is_ok_and(|old| old == data);
    let old = (1..).map(|n| path.with_file_name(format!("{stem}-old-{n}.{ending}"))).find(free).unwrap();
    std::fs::rename(path, old)
}

pub(crate) fn set_aside(path: &Path) -> bool {
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    let number = ["nand", "keys", "fuses"].iter().find_map(|stem| name.strip_prefix(stem)?.strip_prefix("-old-"));
    number.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Write a file whole or not at all. One of that name with something else in
/// it stays, under another name. Returns whether it was not there yet.
fn keep(dir: &Path, stem: &str, ending: &str, data: &[u8]) -> Result<bool, String> {
    let (to, part) = (dir.join(format!("{stem}.{ending}")), dir.join(format!("{stem}.{ending}.part")));
    let write = || {
        if to.exists() {
            if std::fs::read(&to)? == data {
                return Ok(false);
            }
            std::fs::write(&part, data)?;
            put_aside(&to, stem)?;
        } else {
            std::fs::write(&part, data)?;
        }
        std::fs::rename(&part, &to).map(|()| true)
    };
    write().map_err(|e: std::io::Error| format!("{}: {e}", to.display()))
}

fn opens_loader(nand: &Nand, key: &Key) -> bool {
    let Some(l) = nand.chain.loaders.first() else { return false };
    let derived = boot::derive(key, &l.header.salt, None);
    boot::code_score(&boot::decrypt_with(&l.raw, &derived), l.header.entry as usize) >= boot::PLAUSIBLE
}

pub(crate) fn opens_backup(path: &Path, cpu_key: &Key) -> bool {
    let nand = std::fs::read(path).ok().and_then(|raw| Nand::open(raw, &Keys::default()).ok());
    nand.is_some_and(|n| opens_keyvault(&n.image, &n.header, cpu_key))
}

pub(crate) fn opens_keyvault(image: &NandImage, header: &xe_nand::NandHeader, cpu_key: &Key) -> bool {
    let Ok(sealed) = image.slice(header.kv_offset as usize, 0x4000) else { return false };
    // Under a wrong key it is noise, with a zero in 256 bytes.
    xe_nand::Keyvault::open(sealed, cpu_key, None).zero_fraction() > 0.05
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    const ONEBL: Key = [0x77; 16];

    #[test]
    fn one_wrong_digit_in_a_cpu_key_is_noticed() {
        let key = with_check_bits(&std::array::from_fn(|i| if i < 13 { 0x3C } else { 1 }));
        assert!(valid_cpu_key(&key));
        for digit in 0..32 {
            for change in 1..16 {
                let mut typo = key;
                typo[digit / 2] ^= change << (4 * (digit % 2));
                assert!(!valid_cpu_key(&typo), "digit {digit} changed by {change:#x}");
            }
        }
    }

    #[test]
    fn keys_are_found_by_the_names_tools_give_them() {
        let mut c = Collection::default();
        let hex = "00112233445566778899AABBCCDDEEFF";
        assert_eq!(c.text(&format!("Cpu Key: {hex}\r\nDVD Key: {hex}\r\n")), ["CPU key"]);
        assert_eq!(c.text(&format!("[options]\n1blkey = {hex}\n")), ["1BL key"]);
        assert_eq!(c.text(&format!("1BL Key set to  : 0x{hex} sum: 0x983\nxex Key set to  : 0x{hex}")), ["1BL key"]);
        assert_eq!(c.text(&format!("{hex} *nanddump1.bin")), [""; 0]);
        assert_eq!(c.text(&format!("cpu_key = \"{hex}\"\nonebl_key = \"{hex}\"\nsecurity_value = \"0011223344556677\"")).len(), 3);
        assert_eq!(c.text(&format!("Your DVD key : {hex} Your 1BL key : {hex}")), ["1BL key"]);
        assert!(c.typed("0011").is_err());
        assert!(c.typed(&"1".repeat(31)).unwrap_err().contains("31 digits"), "a digit was missed");
        assert!(c.typed("not a key").is_err());
        let mut fresh = Collection::default();
        fresh.typed(hex).unwrap();
        assert!(fresh.verdict().onebl.good(), "a key typed before there is a NAND is not lost");
        assert_eq!(c.typed("00 11 22 33 44 55 66 77").unwrap(), "security value");
    }

    /// A backup with nothing in it but what tells one console from another.
    pub fn backup(cpu: &Key, made: u8) -> Vec<u8> {
        let mut img = vec![0; 0x4_0000];
        img[..4].copy_from_slice(&[0xFF, 0x4F, 7, made]);
        img[8..12].copy_from_slice(&0x8000u32.to_be_bytes());
        for at in [0x60, 0x6C] {
            img[at..at + 4].copy_from_slice(&0x4000u32.to_be_bytes());
        }
        img[0x4000..0x8000].copy_from_slice(&xe_nand::kv::encrypt(&[0; 0x4000], cpu));
        img[0x8000..0x8004].copy_from_slice(b"CB\x04\xD2");
        img[0x8008..0x800C].copy_from_slice(&0x40u32.to_be_bytes());
        img[0x800C..0x8010].copy_from_slice(&0x400u32.to_be_bytes());
        // Instructions that do nothing.
        img[0x8020..0x8400].copy_from_slice(&[0x60, 0, 0, 0].repeat(0x3E0 / 4));
        // The cipher is its own inverse.
        let sealed = boot::decrypt_with(&img[0x8000..0x8400], &boot::derive(&ONEBL, &[0; 16], None));
        img[0x8000..0x8400].copy_from_slice(&sealed);
        img
    }

    /// The backup and keys of one console.
    pub fn bring(c: &mut Collection, cpu: &Key, made: u8) {
        bring_nand(c, cpu, made);
        c.keys.extend([(Label::Cpu, *cpu), (Label::OneBl, ONEBL)]);
    }

    pub fn bring_nand(c: &mut Collection, cpu: &Key, made: u8) {
        c.backup(Path::new("nand.bin"), backup(cpu, made)).unwrap();
    }

    #[test]
    fn another_console_takes_the_place_of_the_one_in_use() {
        let (old, new) = ([0x11; 16], [0x22; 16]);
        let mut c = Collection::default();
        bring(&mut c, &old, 1);
        c.security_values.push(5);
        c.settle();

        bring(&mut c, &old, 2);
        assert_eq!(c.verdict().keys.cpu, Some(old), "the same console, read again");
        bring(&mut c, &new, 1);
        let v = c.verdict();
        assert_eq!((v.keys.cpu, v.keys.security_value), (Some(new), Some(5)), "all consoles have the same value");
    }

    #[test]
    fn an_image_a_tool_made_takes_the_place_of_the_console_in_use() {
        let cpu = [0x11; 16];
        let mut c = Collection::default();
        c.keys.push((Label::Cpu, cpu));
        c.backup(Path::new("nand.bin"), backup(&cpu, 1)).unwrap();
        c.settle();
        c.backup(Path::new("updflash.bin"), backup(&cpu, 2)).unwrap();
        assert_eq!(c.verdict().backup, Some(1));
        c.backup(Path::new("nanddump1.bin"), backup(&cpu, 3)).unwrap();
        assert_eq!(c.verdict().backup, Some(2), "of those brought, the console's own");
    }

    #[test]
    fn the_backup_the_keys_open_is_the_one_in_use() {
        let dir = std::env::temp_dir().join(format!("xe-boot-several-{}", std::process::id()));
        for (name, cpu) in [("a", [0x11; 16]), ("b", [0x22; 16]), ("c", [0x33; 16])] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            std::fs::write(dir.join(name).join("nanddump1.bin"), backup(&cpu, 1)).unwrap();
        }
        std::fs::write(dir.join("keys.toml"), format!("cpu_key = \"{}\"", "22".repeat(16))).unwrap();
        let found = crate::find_default_nand(&dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, Some(dir.join("b").join("nanddump1.bin")));
    }

    #[test]
    fn the_cpu_key_is_enough_without_the_fuses() {
        let (cpu, onebl) = ([0x11; 16], [0x22; 16]);
        let mut c = Collection::default();
        assert_eq!(c.verdict().cpu_key, State::Missing);
        c.backup(Path::new("nand.bin"), backup(&cpu, 1)).unwrap();
        c.keys.push((Label::Cpu, [0x33; 16]));
        assert!(matches!(c.verdict().cpu_key, State::Bad(_)), "another console's");
        c.typed(&fuses::make(&cpu, 1, 0).iter().enumerate().map(|(i, r)| format!("fuseset {i:02}: {r:016X}\n")).collect::<String>())
            .unwrap();
        assert!(c.verdict().cpu_key.good(), "in a listing of the fuses");

        let home = std::env::temp_dir().join(format!("xe-boot-key-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("nand.bin"), backup(&cpu, 1)).unwrap();
        let has = BootConfig::in_folder(&home);
        let (listing, key) = (fuses::make(&cpu, 1, 0), |name: &str, k: Key| format!("{name} = \"{}\"\n", xe_crypto::hex(&k)));
        std::fs::write(&has.keys, key("onebl_key", onebl)).unwrap();
        assert!(!has.complete());
        std::fs::write(&has.fuses, listing.iter().enumerate().map(|(i, r)| format!("fuseset {i:02}: {r:016X}\n")).collect::<String>())
            .unwrap();
        assert_eq!(has.console_keys().unwrap().cpu, Some(cpu));
        assert!(has.complete());
        std::fs::write(&has.keys, key("onebl_key", onebl) + &key("cpu_key", [0x44; 16])).unwrap();
        std::fs::write(&has.fuses, "not a listing").unwrap();
        assert_eq!(has.console_keys().unwrap().cpu, Some([0x44; 16]), "the listing is not looked at");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn an_unlinked_console_is_gone_but_its_files_are_not() {
        let home = std::env::temp_dir().join(format!("xe-boot-unlink-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let fill = || {
            std::fs::write(home.join("nand.bin"), backup(&[0x11; 16], 1)).unwrap();
            std::fs::write(home.join("fuses.txt"), "fuseset").unwrap();
            let keys = Keys { cpu: Some([0x11; 16]), onebl: Some([0x22; 16]), ..Keys::default() };
            std::fs::write(home.join("keys.toml"), keys.write()).unwrap();
        };
        for _ in 0..2 {
            fill();
            assert!(BootConfig::in_folder(&home).complete());
            unlink(&home).unwrap();
            assert!(matches!(Collection::of_home(&home).verdict().nand, State::Missing));
            let mut left: Vec<_> = std::fs::read_dir(&home).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            left.sort();
            assert_eq!(left, ["fuses-old-1.txt", "keys-old-1.toml", "nand-old-1.bin"]);
        }
        assert_eq!(std::fs::read(home.join("nand-old-1.bin")).unwrap(), backup(&[0x11; 16], 1));
        unlink(&home).unwrap();
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_file_that_was_there_before_is_kept_under_another_name() {
        let dir = std::env::temp_dir().join(format!("xe-boot-keep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (text, news) in [("one", true), ("one", false), ("two", true), ("three", true)] {
            assert_eq!(keep(&dir, "keys", "toml", text.as_bytes()), Ok(news));
        }
        let mut all: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).collect();
        all.sort();
        let all: Vec<_> = all.iter().map(|p| (p.file_name().unwrap().to_str().unwrap(), std::fs::read_to_string(p).unwrap())).collect();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(all, [("keys-old-1.toml", "one".into()), ("keys-old-2.toml", "two".into()), ("keys.toml", "three".into())]);
    }
}
