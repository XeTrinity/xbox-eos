//! Bootloaders stored in the NAND (CB/CD/CE/CF/CG on retail consoles) and
//! the chain of keys that decrypts them.
//!
//! Each loader starts with a 0x20-byte header; everything after it is RC4
//! encrypted with a key derived by HMAC-SHA1 from a parent key and the salt
//! in the header. Which parent key (and whether the CPU key is mixed in)
//! varies by loader and console generation, so instead of hard-coding one
//! scheme we try the known candidates and keep the one whose output is
//! plausibly PowerPC code at the loader's entry point.

use xe_crypto::{hmac_sha1, rc4};

use crate::image::NandImage;

pub const HEADER_LEN: usize = 0x20;

/// Where a decrypted CF has the number of its update. The console starts the
/// update whose number is that of the update fuses burned (observed: all three
/// dumps tried hold two, and the kernel that runs is that one).
pub const CF_UPDATE_COUNT: usize = 0x21F;
/// Where a decrypted CB has the digits of fuse row 2 it accepts, the highest bit
/// for the last digit: the last one burned has to be among them (observed: six
/// builds, 9188 to 13181).
const CB_ACCEPTS: std::ops::Range<usize> = 0x3B2..0x3B4;
/// CF keeps its salt after the header, and is encrypted from after that.
const CF_SALT: std::ops::Range<usize> = 0x20..0x30;

#[derive(Debug, Clone)]
pub struct LoaderHeader {
    pub name: [u8; 2],
    pub build: u16,
    pub pairing: u16,
    pub flags: u16,
    pub entry: u32,
    pub size: u32,
    pub salt: [u8; 16],
}

impl LoaderHeader {
    pub fn parse(b: &[u8]) -> Option<Self> {
        if b.len() < HEADER_LEN {
            return None;
        }
        let h = LoaderHeader {
            name: [b[0], b[1]],
            build: u16::from_be_bytes([b[2], b[3]]),
            pairing: u16::from_be_bytes([b[4], b[5]]),
            flags: u16::from_be_bytes([b[6], b[7]]),
            entry: u32::from_be_bytes(b[8..12].try_into().unwrap()),
            size: u32::from_be_bytes(b[12..16].try_into().unwrap()),
            salt: b[16..32].try_into().unwrap(),
        };
        let name_ok = h.name.iter().all(|c| c.is_ascii_uppercase());
        let size_ok = (h.size as usize) > HEADER_LEN && h.size < 0x0100_0000;
        let entry_ok = (h.entry as usize) >= HEADER_LEN && h.entry < h.size;
        (name_ok && size_ok && entry_ok).then_some(h)
    }

    pub fn name(&self) -> String {
        String::from_utf8_lossy(&self.name).into_owned()
    }
}

/// Where a decryption key came from, for reporting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    /// HMAC(parent, salt)
    Salt { parent: String },
    /// HMAC(parent, salt || cpu_key)
    SaltCpu { parent: String },
    /// HMAC(parent, salt || cpu_key || first 16 bytes of the parent
    /// loader's header with its flags zeroed). Used by CB_A for CB_B
    /// (observed in CB_A 13181).
    SaltCpuHeader { parent: String },
}

impl std::fmt::Display for KeySource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeySource::Salt { parent } => write!(f, "HMAC-SHA1({parent}, salt)"),
            KeySource::SaltCpu { parent } => write!(f, "HMAC-SHA1({parent}, salt || CPU key)"),
            KeySource::SaltCpuHeader { parent } => {
                write!(f, "HMAC-SHA1({parent}, salt || CPU key || parent header)")
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct Loader {
    /// Offset of the loader in the logical image.
    pub offset: usize,
    pub header: LoaderHeader,
    /// Raw (encrypted) bytes, header included.
    pub raw: Vec<u8>,
    /// Decrypted bytes (header left as-is) when a key worked.
    pub decrypted: Option<Vec<u8>>,
    pub key: Option<[u8; 16]>,
    pub key_source: Option<KeySource>,
    /// Code plausibility of the decrypted entry point, 0..=1.
    pub score: f64,
    /// Which update slot it is in. None for the main chain.
    pub slot: Option<usize>,
}

/// A named key a loader might be derived from.
#[derive(Clone)]
pub struct ParentKey {
    pub name: String,
    pub key: [u8; 16],
    /// First 16 bytes of the loader this key decrypted (flags zeroed),
    /// when the key came from a loader.
    pub header: Option<[u8; 16]>,
}

/// The header context a loader mixes into its child's key: the first 16
/// bytes of its own header with the flags field (bytes 6-7) cleared.
pub fn header_context(raw: &[u8]) -> [u8; 16] {
    let mut h: [u8; 16] = raw[..16].try_into().unwrap();
    h[6] = 0;
    h[7] = 0;
    h
}

pub fn decrypt_with(raw: &[u8], key: &[u8; 16]) -> Vec<u8> {
    let mut out = raw.to_vec();
    rc4(key, &mut out[HEADER_LEN..]);
    out
}

pub fn derive(parent: &[u8; 16], salt: &[u8; 16], cpu_key: Option<&[u8; 16]>) -> [u8; 16] {
    let mac = match cpu_key {
        Some(c) => hmac_sha1(parent, &[salt, c]),
        None => hmac_sha1(parent, &[salt]),
    };
    mac[..16].try_into().unwrap()
}

/// How much the bytes at `off` look like PowerPC code: the fraction of
/// instructions (over a short window) the disassembler recognizes as
/// common, valid encodings. Real code scores near 1.0, random bytes ~0.3.
pub fn code_score(buf: &[u8], off: usize) -> f64 {
    let words: Vec<u32> =
        buf.get(off..).unwrap_or(&[]).chunks_exact(4).take(48).map(|c| u32::from_be_bytes(c.try_into().unwrap())).collect();
    if words.is_empty() {
        return 0.0;
    }
    let good = words.iter().filter(|&&w| plausible_insn(w)).count();
    good as f64 / words.len() as f64
}

fn plausible_insn(w: u32) -> bool {
    let text = xe_cpu::disasm::disasm(0, w);
    if text.starts_with(".long") || text.starts_with('<') {
        return false;
    }
    // Opcodes common in boot code; rare ones (tdi, mulli...) count against.
    matches!(
        w >> 26,
        10 | 11 | 14 | 15 | 16 | 18 | 19 | 20 | 21 | 24 | 25 | 28 | 29 | 30 | 31 | 32 | 33 | 34 | 36 | 37 | 38 | 40 | 44 | 58 | 62
    )
}

/// Accept a decryption if its entry point scores at least this.
pub const PLAUSIBLE: f64 = 0.75;

/// Try every candidate key for `raw` and keep the best plausible result.
pub fn try_decrypt(
    raw: &[u8],
    header: &LoaderHeader,
    parents: &[ParentKey],
    cpu_key: Option<&[u8; 16]>,
) -> Option<([u8; 16], KeySource, Vec<u8>, f64)> {
    let mut best: Option<([u8; 16], KeySource, Vec<u8>, f64)> = None;
    for p in parents {
        let mut variants = vec![(derive(&p.key, &header.salt, None), KeySource::Salt { parent: p.name.clone() })];
        if let Some(c) = cpu_key {
            variants.push((derive(&p.key, &header.salt, Some(c)), KeySource::SaltCpu { parent: p.name.clone() }));
            if let Some(h) = &p.header {
                let mac = hmac_sha1(&p.key, &[&header.salt, c, h]);
                variants.push((mac[..16].try_into().unwrap(), KeySource::SaltCpuHeader { parent: p.name.clone() }));
            }
        }
        for (key, src) in variants {
            let dec = decrypt_with(raw, &key);
            let score = code_score(&dec, header.entry as usize);
            if score >= PLAUSIBLE && best.as_ref().is_none_or(|b| score > b.3) {
                best = Some((key, src, dec, score));
            }
        }
    }
    best
}

fn decrypt_cf(raw: &[u8], header: &LoaderHeader, onebl: &[u8; 16]) -> Option<([u8; 16], KeySource, Vec<u8>, f64)> {
    let key = derive(onebl, raw.get(CF_SALT)?.try_into().ok()?, None);
    let mut dec = raw.to_vec();
    rc4(&key, &mut dec[CF_SALT.end..]);
    let score = code_score(&dec, header.entry as usize);
    (score >= PLAUSIBLE).then(|| (key, KeySource::Salt { parent: "1BL key".into() }, dec, score))
}

/// Read the loader whose header is at `off`.
pub fn read_loader(img: &NandImage, off: usize) -> Option<Loader> {
    let header = LoaderHeader::parse(img.data.get(off..off + HEADER_LEN)?)?;
    let raw = img.data.get(off..off + header.size as usize)?.to_vec();
    Some(Loader { offset: off, header, raw, decrypted: None, key: None, key_source: None, score: 0.0, slot: None })
}

/// Walk and decrypt the boot chain.
///
/// The main chain (CB, optional second CB, CD, CE) is stored back to back
/// from `cb_offset`. Each of the `patch_offsets` has an update (CF, CG).
pub struct Chain {
    pub loaders: Vec<Loader>,
    pub notes: Vec<String>,
}

impl Chain {
    /// The number and the slot of the newest update.
    fn newest(&self) -> Option<(u8, Option<usize>)> {
        let cfs = self.loaders.iter().filter(|l| &l.header.name == b"CF");
        cfs.filter_map(|l| Some((*l.decrypted.as_ref()?.get(CF_UPDATE_COUNT)?, l.slot))).max_by_key(|u| u.0)
    }

    /// The loaders that a console uses whose fuses are burned for the newest
    /// update here. If none could be decrypted, that is all of them.
    pub fn in_use(&self) -> Vec<&Loader> {
        let slot = self.newest().and_then(|n| n.1);
        self.loaders.iter().filter(|l| slot.is_none() || l.slot.is_none() || l.slot == slot).collect()
    }

    /// The number of the newest update here; 0 without one.
    pub fn newest_update(&self) -> u8 {
        self.newest().map_or(0, |n| n.0)
    }

    /// The last digit of fuse row 2, counted from 1, that the CB here accepts.
    /// None if none could be decrypted that looks.
    pub fn newest_accepted(&self) -> Option<u8> {
        let cbs = self.loaders.iter().filter(|l| &l.header.name == b"CB");
        let mut masks = cbs.filter_map(|l| l.decrypted.as_ref()?.get(CB_ACCEPTS)).map(|m| u16::from_be_bytes([m[0], m[1]]));
        masks.rfind(|&m| m != 0).map(|m| 16 - m.leading_zeros() as u8)
    }
}

pub fn walk_chain(
    img: &NandImage,
    cb_offset: usize,
    patch_offsets: &[usize],
    onebl: Option<&[u8; 16]>,
    cpu_key: Option<&[u8; 16]>,
) -> Chain {
    let mut loaders = Vec::new();
    let mut notes = Vec::new();

    let mut off = cb_offset;
    while let Some(l) = read_loader(img, off) {
        off = align16(off + l.header.size as usize);
        loaders.push(l);
        if loaders.len() >= 8 {
            break;
        }
    }
    if loaders.is_empty() {
        notes.push(format!("no bootloader header at CB offset {cb_offset:#x}"));
    }
    for (slot, &p) in patch_offsets.iter().enumerate() {
        let before = loaders.len();
        let mut off = p;
        while let Some(l) = read_loader(img, off) {
            off = align16(off + l.header.size as usize);
            loaders.push(Loader { slot: Some(slot), ..l });
            if loaders.len() - before >= 4 {
                break;
            }
        }
    }

    // Decrypt in order; every decrypted loader's key becomes a candidate
    // parent for the ones after it.
    let mut parents: Vec<ParentKey> = Vec::new();
    match onebl {
        Some(k) => parents.push(ParentKey { name: "1BL key".into(), key: *k, header: None }),
        None => notes.push("no 1BL key: the boot chain cannot be decrypted (see docs/KEYS.md)".into()),
    }
    if let Some(c) = cpu_key {
        parents.push(ParentKey { name: "CPU key".into(), key: *c, header: None });
    }
    for (i, l) in loaders.iter_mut().enumerate() {
        if parents.is_empty() {
            break;
        }
        let found = match onebl {
            Some(k) if &l.header.name == b"CF" => decrypt_cf(&l.raw, &l.header, k),
            _ => try_decrypt(&l.raw, &l.header, &parents, cpu_key),
        };
        match found {
            Some((key, src, dec, score)) => {
                l.key = Some(key);
                l.key_source = Some(src);
                l.decrypted = Some(dec);
                l.score = score;
                parents.push(ParentKey { name: format!("{}#{i} key", l.header.name()), key, header: Some(header_context(&l.raw)) });
            }
            None => notes.push(format!("{} at {:#x}: no candidate key produced plausible code", l.header.name(), l.offset)),
        }
    }
    Chain { loaders, notes }
}

fn align16(v: usize) -> usize {
    (v + 15) & !15
}
