//! Turn the user's own console files, or Microsoft's system update, into a
//! machine ready to boot.
//!
//! Shared by the command line (`xeos boot`) and the viewer (`xe-view`), so
//! both start from exactly the same state.

pub mod about;
pub mod cache;
pub mod console;
pub mod consoles;
pub mod controls;
pub mod drives;
pub mod flash;
pub mod games;
pub mod options;
pub mod region;
mod seen;
pub mod settings;
pub mod setup;
pub mod shelf;
pub mod updates;
pub mod versions;
mod zone;

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use xe_kernel::update::Update;
use xe_machine::disk_image::{DiskImage, Kind};
use xe_machine::{Machine, Soc, disc::Disc, fuses, smc::video, usb::DISKS};
use xe_nand::{Keys, NandImage};

use about::About;
use console::{Console, Dumped, Updated};
use versions::Used;

/// Where the user's files are. Defaults match the repo's gitignored
/// `user/` folder.
#[derive(Debug, Clone)]
pub struct BootConfig {
    pub nand: PathBuf,
    pub keys: PathBuf,
    /// A listing of the console's fuses, for the CPU key in it if the keys have
    /// none, or one that is not of this console. The rows a console starts with
    /// come from [`fuses::make`].
    pub fuses: PathBuf,
    /// Microsoft's system update, to start with our own kernel from that. Of
    /// the NAND dump, which can be of any console, only the fonts are used
    /// then. The fuses are not used, nor most of the keys.
    pub update: Option<PathBuf>,
    /// Where a console that starts from an update was sold. One with a NAND dump
    /// keeps its own region, which a stock image has signed with the CPU key.
    pub region: region::Region,
    /// A file that keeps the console's settings. With a NAND dump it is one
    /// beside it, whose name also has an ID of the dump, and system updates that
    /// the console installs are kept there too.
    pub settings: Option<PathBuf>,
    /// The user's folder, where it is kept which dashboard used a drive last.
    pub home: Option<PathBuf>,
    /// Whether a console that starts from an update, and has no settings yet, goes
    /// straight to its dashboard. A real one begins with its first setup.
    pub skip_setup: bool,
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
    /// Keep the files of the drives and the settings as they are; writes last
    /// as long as the machine.
    pub hdd_scratch: bool,
    /// The disc in the drive: a file of 2048 byte blocks, only ever read.
    pub disc: Option<PathBuf>,
    /// Start the disc this once, if there is one, whatever the console's own setting says.
    pub play: bool,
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
            update: None,
            region: Default::default(),
            settings: None,
            home: None,
            skip_setup: false,
            strict: true,
            stub_regs: Vec::new(),
            trace_len: 48,
            hdd: None,
            usb: Vec::new(),
            hdd_scratch: false,
            disc: None,
            play: false,
            fast_drives: false,
            cache: None,
            rtc: None,
            cause: None,
        }
    }
}

impl BootConfig {
    fn starts_disc(&self) -> bool {
        self.play && self.disc.is_some()
    }

    /// Whether all that a console cannot start without is there.
    pub fn complete(&self) -> bool {
        if let Some(update) = &self.update {
            return update.exists();
        }
        self.nand.exists() && self.console_keys().is_ok_and(|k| k.onebl.is_some() && k.cpu.is_some())
    }

    /// The keys for the NAND dump. The fuse listing is only looked at if the
    /// CPU key is not among them.
    pub fn console_keys(&self) -> Result<Keys, String> {
        let mut keys = load_keys(&self.keys)?;
        if keys.cpu.is_none() {
            keys.cpu = self.listed_cpu_key()?;
        }
        Ok(keys)
    }

    /// The CPU key in the fuse listing, if there is one.
    fn listed_cpu_key(&self) -> Result<Option<[u8; 16]>, String> {
        if !self.fuses.exists() {
            return Ok(None);
        }
        let named = |e: String| format!("{}: {e}", self.fuses.display());
        let listing = std::fs::read_to_string(&self.fuses).map_err(|e| named(e.to_string()))?;
        Ok(Some(fuses::cpu_key(&fuses::parse(&listing).map_err(named)?)))
    }

    /// The console the user has chosen to start: one of their own, or one from
    /// a system update.
    pub fn chosen(home: &Path, s: &settings::Settings) -> Self {
        BootConfig {
            update: s.update(home),
            region: s.region,
            settings: Some(home.join("console-settings.bin")),
            home: Some(home.into()),
            skip_setup: true,
            ..Self::in_folder(&consoles::folder(home, s))
        }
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

/// A console that has not run yet, plus what the setup did, in words a person
/// can read.
pub struct Prepared {
    pub machine: Console,
    pub notes: Vec<String>,
    /// What the user has to know although the console starts, such as what the change
    /// from another dashboard does to their drives.
    pub warnings: Vec<String>,
    pub used: Used,
    /// e.g. "CB 13181 / CB 13181 / CD 13181 / CF 17511".
    pub chain: String,
}

/// `user/nand.bin` if present, else a `nanddump*.bin` (or other 16 MB+
/// `.bin`) found under `user/`. Of several dumps it is the one that the CPU key
/// in `user/keys.toml` opens. Those in `user/consoles` are other consoles'.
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
                if p != consoles::store(user) {
                    stack.push(p);
                }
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
    let mut p = match &cfg.update {
        Some(update) => from_update(cfg, update)?,
        None => from_nand(cfg)?,
    };
    for &(a, v) in &cfg.stub_regs {
        p.machine.soc.stub_regs.insert(a | 0x200_0000_0000, v);
    }
    p.machine.soc.smc.cause = cfg.cause;
    p.machine.trace_len = cfg.trace_len;
    p.machine.code_cache = cfg.cache.clone();
    // It cannot look into drives that the console has.
    p.warnings.extend(before_start(cfg, p.used));
    connect(cfg, &mut p.machine.soc, &mut p.notes)?;
    remember(cfg, p.used, &mut p.notes);
    Ok(p)
}

fn before_start(cfg: &BootConfig, to: Used) -> Vec<String> {
    cfg.home.as_ref().map_or_else(Vec::new, |home| versions::before_start(home, cfg, to))
}

fn remember(cfg: &BootConfig, used: Used, notes: &mut Vec<String>) {
    if let Some(home) = &cfg.home
        && !cfg.hdd_scratch
        && let Err(e) = versions::remember(home, cfg, used)
    {
        notes.push(format!("which dashboard used the drives cannot be kept: {e}"));
    }
}

/// The console `cfg`, which is `used`, got another USB drive while it was on. What the
/// user has to know about it, as in [`Prepared::warnings`].
pub fn plugged(cfg: &BootConfig, used: Used, drive: &Path, notes: &mut Vec<String>) -> Vec<String> {
    let cfg = BootConfig { hdd: None, usb: vec![drive.into()], ..cfg.clone() };
    let warnings = before_start(&cfg, used);
    remember(&cfg, used, notes);
    warnings
}

/// Write a file anew. If that fails, the old one stays as it was. It is on the drive
/// before it takes the place of the old one: a computer that loses power has one or the
/// other, whole.
fn swap_in(file: &Path, bytes: &[u8]) -> Result<(), String> {
    let new = file.with_extension("new");
    let write = || {
        let mut f = File::create(&new)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&new, file)
    };
    write().map_err(|e: std::io::Error| format!("{}: {e}", file.display()))
}

/// The time at power-on.
fn power_on(cfg: &BootConfig) -> u64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    cfg.rtc.unwrap_or(now)
}

const FEWER_LETTERS: &str = "some Chinese, Japanese and Korean letters are missing or have another shape";
const LITTLE_TEXT: &str = "most text is missing, because this update is only the package for the flash memory. \
     The whole update for USB sticks has a font for it, and the NAND dump of any console has all";

/// Where the console's letters are from, or what is wrong with them.
fn about_fonts(update: &Update, nand: &Path, dump: Result<&[u8], &String>) -> String {
    let nand = nand.display();
    // Observed: the second font alone has all English text.
    let missing = if update.is_whole() || update.own_fonts[1] { FEWER_LETTERS } else { LITTLE_TEXT };
    match dump {
        Ok(_) if update.own_fonts == [true; 2] => format!("fonts: from {nand}"),
        Ok(_) => format!("{nand} does not have both of the console's fonts whole: {missing}"),
        Err(why) => format!("no NAND dump to take the console's fonts from ({nand}: {why}): {missing}"),
    }
}

/// What is in a NAND dump, without spare data and with its blocks in order.
fn flash_memory(dump: &Path) -> Result<Vec<u8>, String> {
    /// The largest flash memory of a console, with spare data.
    const LARGEST: u64 = 528 << 20;
    let mut raw = Vec::new();
    File::open(dump).and_then(|f| f.take(LARGEST).read_to_end(&mut raw)).map_err(|e| e.to_string())?;
    Ok(NandImage::from_bytes(raw)?.in_order())
}

fn from_update(cfg: &BootConfig, update: &Path) -> Result<Prepared, String> {
    let mut notes = Vec::new();
    let dump = flash_memory(&cfg.nand);
    let update = Update::open(update, dump.as_deref().ok())?;
    notes.push(about_fonts(&update, &cfg.nand, dump.as_deref()));
    let used = Used { dashboard: Some(update.dashboard()), backup: false };
    let mut machine = Updated::new(update, power_on(cfg), cfg.region)?;
    let (settings, damaged) = cfg.settings.as_ref().map_or_else(|| Ok(Default::default()), |file| options::of_update(cfg, file))?;
    notes.extend(damaged.map(|d| format!("{d}: starting with what can be read of it")));
    machine.use_settings(settings, cfg.starts_disc(), cfg.settings.as_deref().filter(|_| !cfg.hdd_scratch));
    let machine = Console::Update(Box::new(machine));
    Ok(Prepared { machine, notes, warnings: Vec::new(), used, chain: "system update".into() })
}

/// A machine positioned at the first instruction of CB.
fn from_nand(cfg: &BootConfig) -> Result<Prepared, String> {
    let flash::Opened { nand: mut n, keys, mut kept, damaged } = flash::open(cfg)?;
    let start = cfg.starts_disc().then(|| options::StartDisc::in_flash(&mut n.image)).flatten();
    let cpu = keys.cpu.ok_or("need cpu_key in keys.toml")?;
    let mut notes = Vec::new();
    if cfg.hdd_scratch {
        kept.stop();
    } else if damaged {
        kept.put_aside()?;
    }
    let cb = n.chain.loaders.first().ok_or("no CB in this NAND")?;
    let dec = cb.decrypted.as_ref().ok_or("CB is not decrypted (need onebl_key in keys.toml)")?;
    let rows = fuses::make(&cpu, n.chain.newest_accepted().unwrap_or(1), n.burned_updates(&cpu));
    let chain = n.chain.in_use().iter().map(|l| format!("{} {}", l.header.name(), l.header.build)).collect::<Vec<_>>().join(" / ");
    let used = Used { dashboard: About::of(&n).dashboard, backup: true };

    let emmc = n.image.is_emmc();
    let mut soc = Soc::new(n.image.data, rows);
    soc.nand_spare = n.image.spare.unwrap_or_default();
    soc.chosen_start = start.map(|s| s.chosen);
    soc.strict = cfg.strict;
    if emmc {
        soc.fit_emmc();
        notes.push("flash: eMMC".into());
    }
    soc.smc.set_clock(power_on(cfg));
    soc.smc.video = match about::board(&n.chain) {
        Some("Trinity") => video::TRINITY,
        Some("Corona") => video::CORONA,
        _ => 0,
    };
    match keys.security_value {
        Some(v) => soc.security_value = v,
        None => notes.push("no security_value in keys.toml: games cannot be decrypted (see docs/KEYS.md)".into()),
    }
    if let Some(Ok(kv)) = &n.keyvault {
        use xe_nand::kv::{DEVICE_KEYS, DVD_KEY, WIRED_CONTROLLER_KEYS};
        if let Some(i) = kv.drive_inquiry() {
            soc.dvd.unit.inquiry = i;
        }
        soc.dvd.unit.key = kv.key(DVD_KEY);
        soc.dvd.unit.answers = xe_machine::dvd_auth::find_answers(&soc.nand, &cpu).unwrap_or_default();
        let pair = |at: [usize; 2]| Some([kv.key(at[0])?, kv.key(at[1])?]);
        soc.usb.pad.security.keys =
            pair(DEVICE_KEYS).zip(pair(WIRED_CONTROLLER_KEYS)).map(|(shared, wired)| xe_machine::xsm3::Keys { shared, wired });
    }
    let mut m = Machine::new(soc);
    let next = (cb.offset as u64 + cb.header.size as u64 + 15) & !15;
    let key = cb.key.ok_or("CB has no key")?;
    let onebl = keys.onebl.ok_or("need onebl_key in keys.toml")?;
    xe_machine::hle_rom(&mut m.soc, &onebl, keys.rom_pubkey.as_deref());
    xe_machine::hle::glitch_cb_b_check(&mut m, dec);
    xe_machine::hle_1bl(&mut m, dec, &key, cb.header.entry, next)?;
    notes.push(format!("1BL (HLE): {} {} placed in SRAM, entry {:#x}", cb.header.name(), cb.header.build, m.cpus[0].pc));
    let mut warnings = Vec::new();
    if damaged {
        warnings.push("What your console has saved is damaged. It started as in your NAND backup.".into());
    }
    Ok(Prepared { machine: Console::Nand(Box::new(Dumped::new(m, kept))), notes, warnings, used, chain })
}

/// Connect the drives and put the disc in.
fn connect(cfg: &BootConfig, soc: &mut Soc, notes: &mut Vec<String>) -> Result<(), String> {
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
    Ok(())
}
