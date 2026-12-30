//! Turn the user's own console files into a machine ready to boot.
//!
//! Shared by the command line (`xeos boot`) and the viewer (`xe-view`), so
//! both start from exactly the same state.

pub mod about;
pub mod cache;
pub mod controls;
pub mod drives;
pub mod games;
pub mod settings;
pub mod setup;
pub mod shelf;

use std::path::{Path, PathBuf};

use xe_machine::disk_image::{DiskImage, Kind};
use xe_machine::{Machine, Soc, disc::Disc, fuses, usb::DISKS};
use xe_nand::{Keys, Nand};

/// Where the user's files are. Defaults match the repo's gitignored
/// `user/` folder.
#[derive(Debug, Clone)]
pub struct BootConfig {
    pub nand: PathBuf,
    pub keys: PathBuf,
    pub fuses: PathBuf,
    /// Stop on accesses to devices that are not modeled (off: log them
    /// and read zero).
    pub strict: bool,
    /// Device register overrides: (physical address, value a read returns).
    pub stub_regs: Vec<(u64, u64)>,
    /// How many recent instructions the machine remembers.
    pub trace_len: usize,
    /// A hard drive made by [`DiskImage::create`].
    pub hdd: Option<PathBuf>,
    /// USB drives made by [`DiskImage::create_usb`], up to [`DISKS`].
    pub usb: Vec<PathBuf>,
    /// Keep the drives' files as they are; writes last as long as the machine.
    pub hdd_scratch: bool,
    /// The disc in the drive: a file of 2048 byte blocks, only ever read.
    pub disc: Option<PathBuf>,
    /// Have the disc and the hard drive answer sooner than real ones do.
    pub fast_drives: bool,
    /// A folder where recompiled code and shaders are kept for the next run.
    /// They are made from the console's own programs, so they are as private
    /// as those.
    pub cache: Option<PathBuf>,
    /// The clock at power-on in Unix milliseconds; the host's time if not set.
    /// The same time gives the same run.
    pub rtc: Option<u64>,
    /// What turns the console on, if not the power button. Images for a glitch
    /// chip start XeLL with [`xe_machine::smc::EJECT_BUTTON`].
    pub cause: Option<u8>,
}

impl Default for BootConfig {
    fn default() -> Self {
        BootConfig {
            nand: PathBuf::from("user/nand.bin"),
            keys: PathBuf::from("user/keys.toml"),
            fuses: PathBuf::from("user/fuses.txt"),
            strict: true,
            stub_regs: Vec::new(),
            trace_len: 48,
            hdd: None,
            usb: Vec::new(),
            hdd_scratch: false,
            disc: None,
            fast_drives: false,
            cache: None,
            rtc: None,
            cause: None,
        }
    }
}

impl BootConfig {
    pub fn complete(&self) -> bool {
        self.nand.exists() && self.fuses.exists() && load_keys(&self.keys).is_ok_and(|k| k.onebl.is_some())
    }

    /// The console whose files are in `dir`.
    pub fn in_folder(dir: &Path) -> Self {
        BootConfig {
            nand: find_default_nand(dir).unwrap_or_else(|| dir.join("nand.bin")),
            keys: dir.join("keys.toml"),
            fuses: dir.join("fuses.txt"),
            ..Default::default()
        }
    }
}

/// A machine positioned at the first instruction of CB, plus what the
/// setup did, in words a person can read.
pub struct Prepared {
    pub machine: Machine,
    pub notes: Vec<String>,
    /// e.g. "CB 13181 / CB 13181 / CD 13181 / CF 17511".
    pub chain: String,
}

/// `user/nand.bin` if present, else a `nanddump*.bin` (or other 16 MB+
/// `.bin`) found under `user/`. Of several dumps it is the one that the CPU key
/// in `user/keys.toml` opens.
pub fn find_default_nand(user: &Path) -> Option<PathBuf> {
    let direct = user.join("nand.bin");
    if direct.exists() {
        return Some(direct);
    }
    let mut stack = vec![user.to_path_buf()];
    let (mut dumps, mut fallback) = (Vec::new(), None);
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        let mut entries: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if p.is_dir() {
                stack.push(p);
                continue;
            }
            let name = p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            if !name.ends_with(".bin") || setup::set_aside(&p) {
                continue;
            }
            if name.starts_with("nanddump") {
                dumps.push(p);
                continue;
            }
            let big = p.metadata().map(|m| m.len() >= 16 * 1024 * 1024).unwrap_or(false);
            if big && fallback.is_none() && !name.contains("updflash") {
                fallback = Some(p);
            }
        }
    }
    if dumps.len() > 1
        && let Some(cpu) = load_keys(&user.join("keys.toml")).ok().and_then(|k| k.cpu)
        && let Some(ours) = dumps.iter().find(|p| setup::opens_backup(p, &cpu))
    {
        return Some(ours.clone());
    }
    dumps.into_iter().next().or(fallback)
}

pub fn load_keys(path: &Path) -> Result<Keys, String> {
    let t = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Keys::parse(&t)
}

pub fn prepare(cfg: &BootConfig) -> Result<Prepared, String> {
    let keys = load_keys(&cfg.keys)?;
    let raw = std::fs::read(&cfg.nand).map_err(|e| format!("{}: {e}", cfg.nand.display()))?;
    let n = Nand::open(raw, &keys)?;
    let rows = fuses::parse(&std::fs::read_to_string(&cfg.fuses).map_err(|e| format!("{}: {e}", cfg.fuses.display()))?)?;
    let mut notes = Vec::new();
    if let Some(cpu) = keys.cpu
        && fuses::cpu_key(&rows) != cpu
    {
        notes.push("warning: the CPU key in the fuses does not match keys.toml".into());
    }
    let cb = n.chain.loaders.first().ok_or("no CB in this NAND")?;
    let dec = cb.decrypted.as_ref().ok_or("CB is not decrypted (need onebl_key in keys.toml)")?;
    let chain = n
        .chain
        .in_use(fuses::updates(&rows))
        .iter()
        .map(|l| format!("{} {}", l.header.name(), l.header.build))
        .collect::<Vec<_>>()
        .join(" / ");

    let mut soc = Soc::new(n.image.data.clone(), rows);
    soc.strict = cfg.strict;
    if n.image.is_emmc() {
        soc.fit_emmc();
        notes.push("flash: eMMC".into());
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    soc.smc.set_clock(cfg.rtc.unwrap_or(now));
    soc.smc.cause = cfg.cause;
    if let Some(sp) = &n.image.spare {
        soc.nand_spare = sp.clone();
    }
    match keys.security_value {
        Some(v) => soc.security_value = v,
        None => notes.push("no security_value in keys.toml: games cannot be decrypted (see docs/KEYS.md)".into()),
    }
    for &(a, v) in &cfg.stub_regs {
        soc.stub_regs.insert(a | 0x200_0000_0000, v);
    }
    if let Some(Ok(kv)) = &n.keyvault {
        use xe_nand::kv::{DEVICE_KEYS, DVD_KEY, WIRED_CONTROLLER_KEYS};
        if let Some(i) = kv.drive_inquiry() {
            soc.dvd.unit.inquiry = i;
        }
        soc.dvd.unit.key = kv.key(DVD_KEY);
        soc.dvd.unit.answers = keys.cpu.and_then(|k| xe_machine::dvd_auth::find_answers(&n.image.data, &k)).unwrap_or_default();
        let pair = |at: [usize; 2]| Some([kv.key(at[0])?, kv.key(at[1])?]);
        soc.usb.pad.security.keys =
            pair(DEVICE_KEYS).zip(pair(WIRED_CONTROLLER_KEYS)).map(|(shared, wired)| xe_machine::xsm3::Keys { shared, wired });
    }
    let mut open = |kind: Kind, p: &Path| {
        let image = DiskImage::open(p, cfg.hdd_scratch).map_err(|e| format!("{}: {e}", p.display()))?;
        let name = |k| if k == Kind::Hard { "hard drive" } else { "USB drive" };
        if image.kind != kind {
            return Err(format!("{} is a {}, not a {}", p.display(), name(image.kind), name(kind)));
        }
        notes.push(format!("{}: {} ({} GB)", name(kind), p.display(), image.sectors * 512 / 1_000_000_000));
        Ok(Some(image))
    };
    if let Some(p) = &cfg.hdd {
        soc.hdd.unit.image = open(Kind::Hard, p)?;
    }
    if cfg.usb.len() > DISKS {
        return Err(format!("the console takes no more than {DISKS} USB drives"));
    }
    for (port, p) in soc.usb.disks.iter_mut().zip(&cfg.usb) {
        port.image = open(Kind::Usb, p)?;
    }
    if let Some(p) = &cfg.disc {
        soc.dvd.unit.disc = Some(Disc::open(p).map_err(|e| format!("{}: {e}", p.display()))?);
    }
    (soc.hdd.unit.fast, soc.dvd.unit.fast, soc.usb.fast) = (cfg.fast_drives, cfg.fast_drives, cfg.fast_drives);
    let mut m = Machine::new(soc);
    m.trace_len = cfg.trace_len;
    m.code_cache = cfg.cache.clone();
    let next = (cb.offset as u64 + cb.header.size as u64 + 15) & !15;
    let key = cb.key.ok_or("CB has no key")?;
    let onebl = keys.onebl.ok_or("need onebl_key in keys.toml")?;
    xe_machine::hle_rom(&mut m.soc, &onebl, keys.rom_pubkey.as_deref());
    xe_machine::hle::glitch_cb_b_check(&mut m, dec);
    xe_machine::hle_1bl(&mut m, dec, &key, cb.header.entry, next)?;
    notes.push(format!("1BL (HLE): {} {} placed in SRAM, entry {:#x}", cb.header.name(), cb.header.build, m.cpus[0].pc));
    Ok(Prepared { machine: m, notes, chain })
}
