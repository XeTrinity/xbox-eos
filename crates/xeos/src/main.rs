//! `xeos`: the xbox-eos command line.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use xe_machine::{disk_image::DiskImage, fatx};
use xe_nand::{Keys, Nand};

const USAGE: &str = "\
xeos: Xbox 360 low-level emulator tools

USAGE:
  xeos setup PATH...  [--to DIR]
                      tell what files are and whether they make a console;
                      with --to, keep copies of what is needed in DIR
  xeos nand [info]    [--nand FILE] [--keys FILE]   inspect a NAND dump
  xeos nand extract   [--nand FILE] [--keys FILE] [--out DIR]
                      write decrypted keyvault and bootloaders
  xeos disasm FILE    [--offset N] [--count N] [--base ADDR]
                      disassemble big-endian PowerPC code
  xeos boot           [--nand FILE] [--keys FILE] [--fuses FILE]
                      [--steps N] [--break ADDR,...] [--trace N] [--lax]
                      [--interpret] [--parallel] [--speed N]
                      [--dump-sram FILE] [--dump-ram FILE] [--peek PHYS]...
                      [--log-pc ADDR,... --log-regs 16,17] [--reg ADDR=VALUE]...
                      [--frame FILE.png] [--wav FILE.wav] [--draws FILE.txt [--draw-images DIR]]
                      [--renderer gpu|software] [--compare DIR [--stray]]
                      [--blind FROM-TO] [--pad COUNT:EVENT,...]
                      [--save FILE.state] [--load FILE.state]
                      [--watch PHYS[:LEN]] [--watch-bytes HEX] [--watch-len N]
                      [--hdd FILE] [--usb FILE]... [--hdd-scratch]
                      [--disc FILE.iso [--play]] [--fast-drives]
                      [--rtc YYYY-MM-DD[THH:MM[:SS]]] [--cache DIR] [--eject]
                      [--frames DIR [--every N]] [--settings FILE]
                      [--calls N] [--trace-skip FROM-TO,...] [--break-thread N]
                      [--dis ADDR[:COUNT],...] [--show-mmu] [--show-pci]
                      [--show-latches]
                      run the NAND boot chain from CB until it stops
  xeos boot --update FILE.zip [--region NAME] ...
                      start with our own kernel from Microsoft's system update
                      for USB sticks. Needs no NAND dump, keys or fuses, but
                      uses the fonts of a dump. It starts games of any region
                      (free, the default) or only those for north-america,
                      europe, australia, japan or korea
  xeos disk create FILE [--gb N]
                      make an empty hard drive, by default 20 GB, formatted as
                      the console does it; the file only takes the space that
                      is used
  xeos disk create-usb FILE [--gb N]
                      make an empty USB drive, which the console formats in its
                      storage settings
  xeos disk grow FILE --gb N
                      make a hard drive larger and keep what is on it
  xeos disk list FILE list the files on a drive
  xeos disk install FILE PACKAGE
                      copy a signed package (a game, demo or add-on from a
                      console's drive, or an .xcp) to a drive
  xeos disk copy FILE PATH
                      copy any file or folder to the root of a drive

--rtc sets the console's clock (UTC) at power-on, by default to the computer's
time. Runs from power-on only repeat exactly with the same --rtc.
--eject turns the console on with the eject button instead of the power button.
--usb plugs in a USB drive, twice for two.
--hdd-scratch leaves the files of the drives and of --settings as they are: what
the console writes lasts until the end of the run (and goes into --save states).
What it wrote to a USB drive is gone once that is disconnected.
--play starts the disc at once, whatever the console's own setting says.
--fast-drives makes the disc and the drives quicker than real ones.
--settings keeps the console's settings, such as its language, for the next run.
With a NAND dump they go into a file beside FILE that is for that dump alone, and
so do system updates.
--fuses is only read for the CPU key, if FILE of --keys has none.
Defaults: --nand user/nand.bin  --keys user/keys.toml  --out user/out
          --fuses user/fuses.txt  --steps 10000000
--trace, --calls, --watch and --interpret run every instruction in the
interpreter; otherwise code that runs a lot is recompiled. Results are the same.
--trace-skip leaves code at these addresses, such as an idle loop, out of --trace.
--calls lists the last N function calls at the end of the run.
--break-thread makes --break and --log-pc count on one CPU thread only; not with
--update.
At the end of the run, for the CPU thread that ran last, --dis disassembles at the
addresses it sees and --show-mmu lists how it maps memory. --show-pci lists where
the PCI devices are, and --show-latches the values of registers that only store
what is written to them.
--parallel runs the CPU threads side by side on several host threads. That is
faster when many are busy, but does not repeat exactly.
--cache keeps recompiled code and shaders in a folder for the next run.
--speed N tells how long every N instructions took.
--frames writes what is on screen every N instructions, by default 500 million,
to DIR as 001.png and so on. Runs with another N are not quite the same: where
one is interrupted moves its timing a little, for --speed too.
A --pad EVENT is plug, pull, eject, connect=FILE or disconnect=FILE for a USB
drive, or a control to hold: NAME[=TO][/LENGTH].
Names are a b x y up down left right start back guide lb rb ls rs, the triggers
lt rt (TO 0 to 100) and the sticks lx ly rx ry (-100 to 100).
--renderer software (the default) is the reference; gpu draws on the graphics
card. --compare plays the draws of the run back through both, and writes the
last frame of each to DIR; --stray also names every draw after which EDRAM
differs. Numbers accept 0x hex.";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Opts {
    positional: Vec<String>,
    flags: Vec<(String, String)>,
}

impl Opts {
    fn parse(args: &[String]) -> Result<Self, String> {
        let mut positional = Vec::new();
        let mut flags = Vec::new();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            if matches!(
                a.as_str(),
                "--lax"
                    | "--interpret"
                    | "--parallel"
                    | "--hdd-scratch"
                    | "--fast-drives"
                    | "--play"
                    | "--stray"
                    | "--eject"
                    | "--show-mmu"
                    | "--show-pci"
                    | "--show-latches"
            ) {
                flags.push((a[2..].into(), "1".into()));
            } else if let Some(name) = a.strip_prefix("--") {
                let v = it.next().ok_or_else(|| format!("--{name} needs a value"))?;
                flags.push((name.to_string(), v.clone()));
            } else {
                positional.push(a.clone());
            }
        }
        Ok(Opts { positional, flags })
    }
    fn get(&self, name: &str) -> Option<&str> {
        self.flags.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }
    fn path(&self, name: &str, default: &str) -> PathBuf {
        PathBuf::from(self.get(name).unwrap_or(default))
    }
    fn num(&self, name: &str, default: u64) -> Result<u64, String> {
        self.get(name).map_or(Ok(default), parse_num)
    }
}

fn parse_num(s: &str) -> Result<u64, String> {
    let r = match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u64::from_str_radix(&h.replace('_', ""), 16),
        None => s.replace('_', "").parse(),
    };
    r.map_err(|e| format!("bad number `{s}`: {e}"))
}

fn run(args: &[String]) -> Result<(), String> {
    let o = Opts::parse(args)?;
    let pos: Vec<&str> = o.positional.iter().map(String::as_str).collect();
    match pos.as_slice() {
        ["nand"] | ["nand", "info"] => nand_info(&o),
        ["nand", "extract"] => nand_extract(&o),
        ["disasm", file] => disasm(&o, file),
        ["boot"] => boot(&o),
        ["setup", paths @ ..] if !paths.is_empty() => setup(&o, paths),
        ["disk", "create", file] => disk_create(&o, file, false),
        ["disk", "create-usb", file] => disk_create(&o, file, true),
        ["disk", "grow", file] => disk_grow(&o, file),
        ["disk", "list", file] => disk_list(file),
        ["disk", "install", file, game] => disk_install(file, game),
        ["disk", "copy", file, path] => xe_boot::drives::copy_in(Path::new(file), Path::new(path)),
        [] | ["help"] => {
            println!("{USAGE}");
            Ok(())
        }
        _ => Err(format!("unknown command\n\n{USAGE}")),
    }
}

fn setup(o: &Opts, paths: &[&str]) -> Result<(), String> {
    use xe_boot::setup::{Collection, State};
    let mut c = Collection::default();
    paths.iter().for_each(|p| c.add(Path::new(p)));
    for (path, what) in c.found.iter().chain(&c.refused) {
        println!("{}: {what}", path.display());
    }
    let v = c.verdict();
    println!();
    for (name, state) in
        [("NAND backup", &v.nand), ("CPU key", &v.cpu_key), ("1BL key", &v.onebl), ("Security value (for games)", &v.security_value)]
    {
        match state {
            State::Good(what) => println!("{name}: ok. {what}"),
            State::Missing => println!("{name}: missing"),
            State::Bad(why) => println!("{name}: {why}"),
        }
    }
    v.warnings.iter().for_each(|w| println!("warning: {w}"));
    match o.get("to") {
        Some(dir) => c.store(&v, Path::new(dir)).map(drop),
        None => Ok(()),
    }
}

fn load_keys(o: &Opts) -> Result<Keys, String> {
    let p = o.path("keys", "user/keys.toml");
    match std::fs::read_to_string(&p) {
        Ok(t) => Keys::parse(&t),
        Err(_) if o.get("keys").is_none() => {
            eprintln!("note: no {} (continuing without keys)", p.display());
            Ok(Keys::default())
        }
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}

fn open_nand(o: &Opts) -> Result<Nand, String> {
    let p = o.path("nand", "user/nand.bin");
    let raw = std::fs::read(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    Nand::open(raw, &load_keys(o)?)
}

fn nand_info(o: &Opts) -> Result<(), String> {
    let n = open_nand(o)?;
    let img = &n.image;
    let h = &n.header;

    println!("== Image");
    println!("raw size        {:#x} ({} bytes)", img.raw_len, img.raw_len);
    println!("logical size    {:#x}", img.data.len());
    match (&img.spare, img.layout) {
        (Some(_), layout) => {
            println!("spare data      yes, layout {}", layout.map_or("unknown".into(), |l| format!("{l:?}")));
            if let Some(r) = img.check_edc() {
                println!(
                    "EDC             {} good, {} erased, {} bad{}",
                    r.good,
                    r.erased,
                    r.bad_pages.len(),
                    if r.bad_pages.is_empty() { String::new() } else { format!(" (first: page {:#x})", r.bad_pages[0]) }
                );
            }
            let bad = img.bad_blocks();
            if !bad.is_empty() {
                println!("bad blocks      {bad:x?}");
            }
        }
        (None, _) => println!("spare data      none (already stripped, or an eMMC image)"),
    }

    println!("\n== Header");
    println!("magic           {:#06x} ({})", h.magic, if h.is_devkit() { "devkit" } else { "retail" });
    println!("build           {}.{} flags {:#06x}", h.build, h.qfe, h.flags);
    println!("copyright       {}", h.copyright);
    println!("CB offset       {:#x}", h.cb_offset);
    println!("CF1 offset      {:#x}", h.cf1_offset);
    println!("sysupdate       {:#x}  patch slots {}  slot size {:#x}", h.sysupdate_offset, h.patch_slots, h.patch_slot_size);
    println!("keyvault        {:#x} len {:#x} (version {})", h.kv_offset, h.kv_length, h.kv_version);
    println!("SMC             {:#x} len {:#x}  config {:#x}", h.smc_offset, h.smc_length, h.smc_config_offset);

    println!("\n== Keyvault");
    match &n.keyvault {
        None => println!("skipped: no cpu_key in keys.toml"),
        Some(Err(e)) => println!("error: {e}"),
        Some(Ok(kv)) => {
            match kv.dvd_key_at {
                Some(at) => println!("decrypted OK: your DVD key is at KV+{at:#x}, so the CPU key is right"),
                None => println!(
                    "DVD key not found after decrypting; either the CPU key is wrong or no dvd_key was given \
                     (zero bytes: {:.1}%, real keyvaults are mostly zero)",
                    kv.zero_fraction() * 100.0
                ),
            }
            if let Some((at, s)) = kv.serial() {
                println!("console serial  {s} (KV+{at:#x})");
            }
        }
    }

    println!("\n== Boot chain");
    for l in &n.chain.loaders {
        let hd = &l.header;
        print!(
            "{} {:>5}  at {:#08x}  size {:#07x}  entry {:#06x}  flags {:#06x}  ",
            hd.name(),
            hd.build,
            l.offset,
            hd.size,
            hd.entry,
            hd.flags
        );
        match &l.key_source {
            Some(src) => println!("decrypted via {src} (code score {:.2})", l.score),
            None => println!("encrypted"),
        }
    }
    for note in &n.chain.notes {
        println!("note: {note}");
    }
    Ok(())
}

fn nand_extract(o: &Opts) -> Result<(), String> {
    let n = open_nand(o)?;
    let out = o.path("out", "user/out");
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let write = |name: &str, data: &[u8]| -> Result<(), String> {
        let p = out.join(name);
        std::fs::write(&p, data).map_err(|e| format!("{}: {e}", p.display()))?;
        println!("wrote {} ({:#x} bytes)", p.display(), data.len());
        Ok(())
    };
    write("nand_logical.bin", &n.image.data)?;
    if let Some(Ok(kv)) = &n.keyvault {
        write("kv_dec.bin", &kv.data)?;
    }
    for (i, l) in n.chain.loaders.iter().enumerate() {
        let base = format!("{i:02}_{}_{}", l.header.name(), l.header.build);
        match &l.decrypted {
            Some(d) => {
                write(&format!("{base}_dec.bin"), d)?;
            }
            None => write(&format!("{base}_enc.bin"), &l.raw)?,
        }
    }
    Ok(())
}

fn disasm(o: &Opts, file: &str) -> Result<(), String> {
    let data = std::fs::read(Path::new(file)).map_err(|e| format!("{file}: {e}"))?;
    let off = o.num("offset", 0)? as usize;
    let count = o.num("count", 64)? as usize;
    let base = o.num("base", 0)?;
    for i in 0..count {
        let at = off + 4 * i;
        let Some(b) = data.get(at..at + 4) else { break };
        let w = u32::from_be_bytes(b.try_into().unwrap());
        let pc = base + at as u64;
        println!("{pc:08x}:  {w:08x}  {}", xe_cpu::disasm::disasm(pc, w));
    }
    Ok(())
}

fn disk_create(o: &Opts, file: &str, usb: bool) -> Result<(), String> {
    let gb = o.num("gb", 20)?;
    xe_boot::drives::check_size(gb, usb)?;
    let path = Path::new(file);
    if usb {
        DiskImage::create_usb(path, gb * 1_000_000_000 / 512)
    } else {
        DiskImage::create(path, gb * 1_000_000_000 / 512).and_then(|()| fatx::format(&mut DiskImage::open(path, false)?))
    }
    .map_err(|e| format!("{file}: {e}"))?;
    println!("made {file}, an empty {gb} GB {} drive", if usb { "USB" } else { "hard" });
    Ok(())
}

fn disk_grow(o: &Opts, file: &str) -> Result<(), String> {
    let gb = o.get("gb").ok_or("--gb wants the new size")?;
    let mut told = 0;
    xe_boot::drives::grow(Path::new(file), parse_num(gb)?, |done, all| {
        let percent = done * 100 / all;
        if percent != told {
            told = percent;
            eprint!("\r{percent}%{}", if done == all { "\n" } else { "" });
        }
    })?;
    println!("{file} has {gb} GB now");
    Ok(())
}

fn disk_list(file: &str) -> Result<(), String> {
    fn show(v: &mut fatx::Volume, items: &[fatx::Item], depth: usize) -> std::io::Result<()> {
        for i in items {
            if i.directory {
                println!("{:12}{:depth$}{}/", "", "", i.name);
                let inside = v.list(i)?;
                show(v, &inside, depth + 2)?;
            } else {
                println!("{:10}  {:depth$}{}", i.size, "", i.name);
            }
        }
        Ok(())
    }
    let list = || {
        let mut disk = DiskImage::open(Path::new(file), true)?;
        let mut v = fatx::Volume::open(&mut disk)?;
        let root = v.root()?;
        show(&mut v, &root, 0)?;
        println!("{} MB free of {}", v.free_bytes() / 1_000_000, v.bytes() / 1_000_000);
        Ok(())
    };
    list().map_err(|e: std::io::Error| format!("{file}: {e}"))
}

fn disk_install(file: &str, game: &str) -> Result<(), String> {
    let mut disk = DiskImage::open(Path::new(file), false).map_err(|e| format!("{file}: {e}"))?;
    let package = xe_machine::package::Package::open(Path::new(game)).map_err(|e| format!("{game}: {e}"))?;
    println!("{} ({:08X})", package.name, package.title);
    if !package.licensed() {
        println!("note: the package holds no license for any console or profile, so the console will not play it");
    }
    package
        .install(&mut disk, |done, all| eprint!("\r{done} of {all} pieces{}", if done == all { "\n" } else { "" }))
        .map_err(|e| format!("{game}: {e}"))?;
    println!("installed on {file}");
    Ok(())
}

/// Unix milliseconds of a UTC time written as YYYY-MM-DD[THH:MM[:SS]].
fn parse_time(s: &str) -> Result<u64, String> {
    let parse = || {
        let (date, time) = s.split_once('T').unwrap_or((s, "0:0"));
        let numbers = |s: &str, sep| s.split(sep).map(|n| n.parse::<u64>().ok()).collect::<Option<Vec<_>>>();
        let (date, time) = (numbers(date, '-')?, numbers(time, ':')?);
        let ([y, m, d], [h, min, sec]) = (
            date[..].try_into().ok()?,
            match time[..] {
                [h, min] => [h, min, 0],
                [h, min, sec] => [h, min, sec],
                _ => return None,
            },
        );
        let leap = |y: u64| y.is_multiple_of(4) && (!y.is_multiple_of(100) || y.is_multiple_of(400));
        let months = [31, 28 + leap(y) as u64, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        let days = *months.get(m.checked_sub(1)? as usize)?;
        // The clock starts in November 2001 and has room for 34 years.
        if !(2002..2036).contains(&y) || !(1..=days).contains(&d) || h > 23 || min > 59 || sec > 59 {
            return None;
        }
        let days = (1970..y).map(|y| 365 + leap(y) as u64).sum::<u64>() + months[..m as usize - 1].iter().sum::<u64>() + d - 1;
        Some((((days * 24 + h) * 60 + min) * 60 + sec) * 1000)
    };
    parse().ok_or_else(|| format!("--rtc wants a UTC time like 2010-11-04T12:00, from 2002 to 2035, not {s}"))
}

fn boot(o: &Opts) -> Result<(), String> {
    use xe_machine::{Stop, Watch, smc::Power};

    if o.get("region").is_some() && o.get("update").is_none() {
        return Err(xe_boot::region::NEEDS_UPDATE.into());
    }
    let mut cfg = xe_boot::BootConfig {
        nand: match o.get("nand") {
            Some(p) => p.into(),
            None => xe_boot::find_default_nand(std::path::Path::new("user")).unwrap_or_else(|| "user/nand.bin".into()),
        },
        keys: o.path("keys", "user/keys.toml"),
        fuses: o.path("fuses", "user/fuses.txt"),
        update: o.get("update").map(Into::into),
        region: o.get("region").map(str::parse).transpose()?.unwrap_or_default(),
        settings: o.get("settings").map(Into::into),
        home: Some(xe_boot::settings::home()),
        strict: o.get("lax").is_none(),
        trace_len: o.num("trace", 0)? as usize,
        hdd: o.get("hdd").map(Into::into),
        disc: o.get("disc").map(Into::into),
        play: o.get("play").is_some(),
        cache: o.get("cache").map(Into::into),
        hdd_scratch: o.get("hdd-scratch").is_some(),
        fast_drives: o.get("fast-drives").is_some(),
        rtc: o.get("rtc").map(parse_time).transpose()?,
        cause: o.get("eject").map(|_| xe_machine::smc::EJECT_BUTTON),
        ..Default::default()
    };
    for (name, v) in &o.flags {
        if name == "reg" {
            let (a, val) = v.split_once('=').ok_or("--reg wants ADDR=VALUE")?;
            // Values are what a little-endian (PCI-style) read returns.
            cfg.stub_regs.push((parse_num(a)?, parse_num(val)?));
        } else if name == "usb" {
            cfg.usb.push(v.into());
        }
    }
    let prepared = xe_boot::prepare(&cfg)?;
    for note in &prepared.notes {
        println!("{note}");
    }
    for warning in &prepared.warnings {
        println!("warning: {warning}");
    }
    let used = prepared.used;
    let mut m = prepared.machine;
    if let Some(list) = o.get("trace-skip") {
        for r in list.split(',') {
            let (lo, hi) = r.split_once('-').ok_or("--trace-skip wants LO-HI[,LO-HI...]")?;
            m.trace_skip.push((parse_num(lo)?, parse_num(hi)?));
        }
    }
    m.calls_len = o.num("calls", 0)? as usize;
    m.recompile = o.get("interpret").is_none();
    m.parallel = o.get("parallel").is_some();
    if o.get("draws").is_some() {
        m.soc.gpu.capture = Some(Vec::new());
        m.soc.gpu.capture_images = o.get("draw-images").is_some();
    }
    match o.get("renderer") {
        None | Some("software") => {}
        Some("gpu") => m.soc.gpu.renderer.use_card(xe_gpu::host::Card::open()?),
        Some(r) => return Err(format!("--renderer {r}: gpu or software")),
    }
    m.soc.gpu.renderer.remember(cfg.cache.as_deref());
    if o.get("compare").is_some() {
        m.soc.gpu.renderer.trace = Some(Default::default());
    }
    if o.get("wav").is_some() {
        m.soc.audio.out = Some(Vec::new());
    }
    if let Some(w) = o.get("watch") {
        let (a, n) = w.split_once(':').unwrap_or((w, "4"));
        let a = parse_num(a)?;
        m.soc.watch = Some(Watch::Range(a, a + parse_num(n)?));
    }
    if let Some(h) = o.get("watch-bytes") {
        let b: Option<Vec<u8>> = (0..h.len()).step_by(2).map(|i| u8::from_str_radix(h.get(i..i + 2)?, 16).ok()).collect();
        m.soc.watch = Some(Watch::Bytes(b.filter(|b| !b.is_empty()).ok_or("--watch-bytes wants hex bytes")?));
    }
    m.bp_thread = o.get("break-thread").map(parse_num).transpose()?.map(|t| t as usize);
    if m.bp_thread.is_some() && cfg.update.is_some() {
        return Err("--break-thread cannot be used with --update: our kernel needs breakpoints on every thread".into());
    }

    if let Some(p) = o.get("load") {
        if cfg.rtc.is_some() {
            return Err("--rtc only works from power-on: a saved state has its own clock".into());
        }
        m.load_file(p.as_ref()).map_err(|e| format!("{p}: {e}"))?;
        println!("resumed {p} at instruction {}", m.icount);
    }
    let resumed_at = m.icount;
    let clock = m.cpus[0].tb;

    let steps = o.num("steps", 10_000_000)?;
    let list = |name: &str| o.get(name).map_or(Ok(Vec::new()), |v| v.split(',').map(parse_num).collect::<Result<Vec<u64>, _>>());
    let mut bps = list("break")?;
    let logged = list("log-pc")?;
    bps.extend(&logged);
    let regs: Vec<usize> = o
        .get("log-regs")
        .unwrap_or("3,4,5")
        .split(',')
        .map(|r| r.trim().parse().ok().filter(|&r| r < 32).ok_or(format!("bad --log-regs: {r}")))
        .collect::<Result<_, String>>()?;
    let t0 = std::time::Instant::now();
    let mut last = String::new();
    let mut repeats = 0u64;
    let mut advance = |m: &mut xe_boot::console::Console, to: u64| {
        while m.icount < to {
            match m.run(to - m.icount, &bps) {
                Stop::Breakpoint(a) if logged.contains(&a) => {
                    let line: String = regs.iter().map(|&r| format!(" r{r}={:x}", m.cpu().gpr[r])).collect();
                    let line = format!("t{} {a:#x} lr={:x}{line}", m.cur, m.cpu().lr);
                    if line == last {
                        repeats += 1;
                    } else {
                        if repeats > 0 {
                            println!("    (x{repeats} more)");
                        }
                        println!("  @{:>10} {line}", m.icount);
                        last = line;
                        repeats = 0;
                    }
                    let t = m.cur;
                    if let Err(h) = m.step_thread(t) {
                        return Stop::Halt(h);
                    }
                }
                Stop::Limit => {}
                stop => return stop,
            }
        }
        Stop::Limit
    };
    let every = o.num("speed", 0)?;
    let each = |every: u64| (1..).map(move |n| resumed_at + n * every).take_while(move |&at| every > 0 && at < steps);
    let frames = o.get("frames");
    if let Some(dir) = frames {
        std::fs::create_dir_all(dir).map_err(|e| format!("{dir}: {e}"))?;
    }
    let pictures = if frames.is_some() { o.num("every", 500_000_000)? } else { 0 };
    let mut taken = 0;
    let mut lap = (t0, clock);
    let mut stop = Stop::Limit;
    for (at, event) in timeline(o, each(every), each(pictures))? {
        stop = advance(&mut m, at.min(steps));
        if !matches!(stop, Stop::Limit) || at > steps {
            break;
        }
        match event {
            Do::Blind(on) => m.soc.gpu.blind = on,
            Do::Plug(on) => m.soc.plug_pad(on),
            Do::Eject => m.soc.press_eject(),
            Do::Connect(drive) => {
                let inside: Vec<_> = m.soc.usb.disks.iter().flat_map(|d| &d.image).map(|i| i.path.clone()).collect();
                let image = xe_boot::drives::plug(&drive, &inside, cfg.hdd_scratch, None, || used.dashboard).map_err(|r| r.why)?;
                m.soc.plug_drive(image).map_err(|_| "there is no free USB port")?;
                println!("  @{} connected {}", m.icount, drive.display());
                let mut notes = Vec::new();
                for warning in xe_boot::plugged(&cfg, used, &drive, &mut notes) {
                    println!("warning: {warning}");
                }
                for note in notes {
                    println!("{note}");
                }
            }
            Do::Disconnect(drive) => {
                m.soc.pull_drive(&drive).ok_or_else(|| format!("{} is not connected", drive.display()))?;
                println!("  @{} disconnected {}", m.icount, drive.display());
            }
            Do::Hold(name, to) => {
                m.soc.usb.pad.hold(&name, to);
            }
            Do::Lap => {
                let now = (std::time::Instant::now(), m.cpus[0].tb);
                println!("  @{} {:.2?} for {:.2} s of the console", m.icount, now.0 - lap.0, (now.1 - lap.1) as f64 / 50e6);
                lap = now;
            }
            Do::Picture => {
                taken += 1;
                m.soc.sync();
                if let (Some(dir), Some(f)) = (frames, m.soc.gpu.front()) {
                    write_png(&format!("{dir}/{taken:03}.png"), f.width, f.height, &f.read(&m.soc.ram))?;
                }
            }
        }
    }
    if matches!(stop, Stop::Limit) {
        stop = advance(&mut m, steps);
    }
    let dt = t0.elapsed();
    let ran = m.icount - resumed_at;
    println!(
        "ran {ran} instructions in {:.2?} ({:.1} MIPS), {:.2} s for the console",
        dt,
        ran as f64 / dt.as_secs_f64().max(1e-9) / 1e6,
        m.cpus[0].tb.saturating_sub(clock) as f64 / 50e6
    );
    if let Some(j) = &m.jit {
        let s = &j.stats;
        println!(
            "recompiled {} blocks ({} kept from earlier): {} instructions into {} KB in {:.0} ms, {} dropped; entered {} times",
            s.compiled,
            s.kept,
            s.insns,
            s.host_bytes / 1024,
            s.nanos as f64 / 1e6,
            s.dropped,
            m.entered
        );
    }
    match &stop {
        Stop::Halt(h) => println!("STOPPED: {h}"),
        Stop::Limit => println!("STOPPED: step limit"),
        Stop::Breakpoint(a) => println!("STOPPED: breakpoint {a:#x} on thread {}", m.cur),
        Stop::AllSuspended => println!("STOPPED: every thread suspended, nothing set to wake one"),
        Stop::Power(Power::Off) => println!("STOPPED: the console turned itself off"),
        Stop::Power(Power::Restart(cause)) => println!("STOPPED: the console restarts, reason {cause:#x}"),
    }
    if !m.soc.post.is_empty() {
        println!("\n-- POST codes");
        for c in &m.soc.post {
            println!("  {c:02X}  {}", xe_machine::post_name(*c));
        }
    }
    if !m.stages.is_empty() {
        println!("\n-- boot stages");
        for (at, st) in &m.stages {
            println!("  @{at:>11}  {}", st.name());
        }
    }
    if !m.soc.smc.log.is_empty() {
        println!("\n-- SMC messages");
        for msg in &m.soc.smc.log {
            println!("  {}", msg.describe());
        }
    }
    if !m.soc.uart_out.is_empty() {
        println!("\n-- serial port output ({} bytes)", m.soc.uart_out.len());
        let text = String::from_utf8_lossy(&m.soc.uart_out);
        for line in text.lines() {
            println!("  | {}", line.trim_end_matches('\r'));
        }
    }
    if !m.soc.usb.pad.log.is_empty() {
        println!("\n-- controller requests");
        for (r, ok) in &m.soc.usb.pad.log {
            println!("  {}{}", r.map(|b| format!("{b:02x} ")).concat(), if *ok { "" } else { " refused" });
        }
    }
    if m.soc.sfcx.commands > 0 {
        println!("\n-- flash controller: {} commands, {} bytes by DMA", m.soc.sfcx.commands, m.soc.sfcx.dma_bytes);
        for (c, a) in m.soc.sfcx.log.iter().take(8) {
            println!("  cmd {c:#04x} at {a:#x}");
        }
    }
    if let Some(e) = &m.soc.emmc {
        println!("\n-- eMMC: {} commands, {} bytes read, {} written", e.commands, e.read_bytes, e.written_bytes);
        for (c, a) in &e.failed {
            println!("  command {c} at {a:#x} failed");
        }
    }
    let (hdd, dvd) = (&m.soc.hdd, &m.soc.dvd);
    if hdd.commands > 0 {
        println!("\n-- hard drive: {} commands, {} bytes read, {} written", hdd.commands, hdd.read_bytes, hdd.written_bytes);
        for t in &hdd.unit.trouble {
            println!("  {t}");
        }
    }
    for d in m.soc.usb.disks.iter().filter(|d| d.commands > 0) {
        println!("\n-- USB drive: {} commands, {} bytes read, {} written", d.commands, d.read_bytes, d.written_bytes);
        for t in &d.trouble {
            println!("  {t}");
        }
    }
    if dvd.commands > 0 {
        let trust = if dvd.unit.trusted() { "recognised by the console" } else { "not recognised by the console" };
        println!("\n-- DVD drive: {} commands, {} bytes read, {trust}", dvd.commands, dvd.read_bytes);
        for t in &dvd.unit.trouble {
            println!("  {t}");
        }
        for (cdb, sense) in &dvd.unit.log {
            println!(
                "  {} {}",
                cdb.map(|b| format!("{b:02x}")).join(" "),
                if *sense == 0 { String::new() } else { format!("sense {sense}") }
            );
        }
    }
    let g = &m.soc.gpu;
    if !g.reg_writes.is_empty() || !g.reg_reads.is_empty() {
        println!(
            "\n-- GPU: {} draws, {} display address writes, command processor {}",
            g.draws,
            g.swaps,
            if g.stalled { "parked on a wait" } else { "idle" }
        );
        for (o, n) in &g.packet_counts {
            println!("  PM4 {:<22} x{n}", xe_machine::gpu::op::name(*o));
        }
        for l in &g.log {
            println!("  {l}");
        }
        for l in g.register_report() {
            println!("{l}");
        }
        for d in &g.last_draws {
            println!("  draw prim {} count {} {}", d.prim, d.count, if d.indexed { "indexed" } else { "auto" });
        }
    }
    if !m.hle_log.is_empty() {
        println!("\n-- emulator stand-ins");
        for (at, what) in &m.hle_log {
            println!("  @{at:>10}  {what}");
        }
    }
    if !m.said().is_empty() {
        println!("\n-- our kernel says");
        for (at, what) in m.said() {
            println!("  @{at:>10}  {what}");
        }
    }
    println!("\n-- clock interrupts: {}  (IIC raises: {}, idle ticks skipped: {})", m.clock_ticks, m.soc.iic.raised_count, m.skipped_ticks);
    if !m.thread_log.is_empty() {
        println!("\n-- threads");
        for (at, what) in &m.thread_log {
            println!("  @{at:>10}  {what}");
        }
    }
    println!("\n-- thread states");
    for (i, c) in m.cpus.iter().enumerate() {
        println!(
            "  t{i} {} pc={:016x} msr={:016x} lr={:016x} icount={}",
            if c.running { "run " } else { "susp" },
            c.pc,
            c.msr,
            c.lr,
            c.icount
        );
    }
    let c = m.cpu();
    println!("\n-- registers (thread {})\n{}", m.cur, c.reg_summary());
    println!("srr0={:016x} srr1={:016x} hrmor={:016x}", c.sprs[26], c.sprs[27], c.sprs[313]);
    println!("sdr1={:016x} lpcr={:016x} hid6={:016x} rmor={:016x}", c.sprs[25], c.sprs[318], c.sprs[1017], c.sprs[312]);
    if o.get("show-mmu").is_some() {
        for s in &c.slb {
            println!("  slb[{:2}] esid {:#x} -> vsid {:#x} flags {:#05x}", s.index, s.esid, s.vsid, s.flags);
        }
        for t in c.tlb.entries() {
            println!("  tlb va {:#014x} +{:#x} -> {:#014x}", t.ea, t.size, t.pa);
        }
    }
    if let Some(list) = o.get("dis") {
        for item in list.split(',') {
            let (ea, n) = match item.split_once(':') {
                Some((a, n)) => (parse_num(a)?, parse_num(n)?),
                None => (parse_num(item)?, 32),
            };
            println!("\n-- disassembly at {ea:#x} (thread {})", m.cur);
            for k in 0..n {
                let pc = ea + 4 * k;
                match c.fetch_phys(pc).and_then(|pa| m.soc.peek_u32(pa)) {
                    Some(w) => println!("  {pc:016x}: {w:08x}  {}", xe_cpu::disasm::disasm(pc, w)),
                    None => println!("  {pc:016x}: (unmapped)"),
                }
            }
        }
    }
    if o.get("show-pci").is_some() {
        println!("\n-- PCI BARs");
        for f in &m.soc.pci.funcs {
            println!("  {}:{}.{} {:<40} BAR0 {:#010x} BAR1 {:#010x}", f.desc.bus, f.desc.dev, f.desc.func, f.desc.name, f.bar(0), f.bar(1));
        }
    }
    if o.get("show-latches").is_some() {
        println!("\n-- device registers written (last value)");
        for (a, v) in &m.soc.latches {
            println!("  {a:#018x} = {v:#x}");
        }
    }
    if !m.soc.mmio_log.is_empty() {
        println!("\n-- last device accesses");
        for a in m.soc.mmio_log.iter().rev().take(16).rev() {
            println!("  {} {:#018x} ({} bytes) = {:#x}", if a.write { "W" } else { "R" }, a.addr, a.size, a.value);
        }
    }
    if !m.watch_log.is_empty() {
        println!("\n-- watched accesses: {}", m.watch_log.len());
        for (t, at, pc, addr, data) in m.watch_log.iter().take(o.num("watch-len", 200)? as usize) {
            println!("  t{t} @{at:>10} pc {pc:08x} -> {addr:08x} {}", data.iter().map(|b| format!("{b:02x}")).collect::<String>());
        }
    }
    if !m.calls.is_empty() {
        println!("\n-- last calls (thread, count, site -> target, r3 r4 r5)");
        for c in &m.calls {
            println!(
                "  t{} @{:>10} {:08x} -> {:08x}  {:x} {:x} {:x}",
                c.thread, c.icount, c.site, c.target, c.args[0], c.args[1], c.args[2]
            );
        }
    }
    if m.trace_len > 0 {
        println!("\n-- last instructions\n{}", m.trace_dump());
    }
    m.soc.sync();
    for (name, v) in &o.flags {
        if name == "peek" {
            let a = parse_num(v)?;
            println!("\n-- physical {a:#x}");
            for i in 0..12u64 {
                let at = a + 4 * i;
                match m.soc.peek_u32(at) {
                    Some(w) => println!("  {at:016x}: {w:08x}  {}", xe_cpu::disasm::disasm(at, w)),
                    None => println!("  {at:016x}: (no memory)"),
                }
            }
        }
    }
    if let (Some(p), Some(draws)) = (o.get("draws"), &m.soc.gpu.capture) {
        std::fs::write(p, draw_report(draws)).map_err(|e| format!("{p}: {e}"))?;
        println!("wrote {} draws to {p}", draws.len());
        if let Some(dir) = o.get("draw-images") {
            std::fs::create_dir_all(dir).map_err(|e| format!("{dir}: {e}"))?;
            for (n, d) in draws.iter().enumerate() {
                if let Some((w, h, rgba)) = &d.image {
                    let opaque: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2], 255]).collect();
                    write_png(&format!("{dir}/{n:04}.png"), *w, *h, &opaque)?;
                }
            }
        }
    }
    if let (Some(dir), Some(t)) = (o.get("compare"), m.soc.gpu.renderer.trace.take()) {
        compare(dir, &t, o.get("stray").is_some())?;
    }
    if let Some(p) = o.get("frame") {
        match m.soc.gpu.front() {
            Some(f) => {
                write_png(p, f.width, f.height, &f.read(&m.soc.ram))?;
                println!("wrote the {}x{} front buffer at {:#x} to {p}", f.width, f.height, f.base);
            }
            None => println!("no front buffer yet"),
        }
    }
    if let (Some(p), Some(frames)) = (o.get("wav"), &m.soc.audio.out) {
        std::fs::write(p, wav(frames)).map_err(|e| format!("{p}: {e}"))?;
        println!("wrote {:.2} s of sound to {p}", frames.len() as f64 / xe_machine::audio::SAMPLE_RATE as f64);
        println!("decoded {} XMA frames, {} of them damaged", m.soc.xma.frames, m.soc.xma.damaged);
    }
    if let Some(p) = o.get("save") {
        m.save_file(p.as_ref()).map_err(|e| format!("{p}: {e}"))?;
        println!("saved the machine to {p} at instruction {}", m.icount);
    }
    if let Some(p) = o.get("dump-sram") {
        std::fs::write(p, &m.soc.sram).map_err(|e| format!("{p}: {e}"))?;
        println!("wrote SRAM to {p}");
    }
    if let Some(p) = o.get("dump-ram") {
        std::fs::write(p, &m.soc.ram).map_err(|e| format!("{p}: {e}"))?;
        println!("wrote DRAM to {p}");
    }
    Ok(())
}

/// What the two renderers make of the same draws.
fn compare(dir: &str, t: &xe_gpu::trace::Trace, stray: bool) -> Result<(), String> {
    if t.is_empty() {
        println!("nothing was drawn");
        return Ok(());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{dir}: {e}"))?;
    let card = xe_gpu::host::Card::open()?;
    println!("\ncomparing the software renderer with {}", card.name);
    if stray {
        for s in t.stray(card.clone()) {
            println!(
                "  draw {:>5} prim {:>2}: {} EDRAM words differ, most {}; first in tile {} word {}: {:08x} {:08x}",
                s.draw, s.prim, s.words, s.most, s.at.0, s.at.1, s.values.0, s.values.1
            );
        }
    }
    let (found, notes) = t.compare(card.clone(), true);
    for d in &found {
        println!(
            "  draw {:>5} resolves {}x{} format {}: {} pixels differ, {} by more than 1, most {}",
            d.draw, d.width, d.height, d.format, d.any, d.more, d.most
        );
        if let Some(images) = &d.images {
            // Differences are drawn 8 times as strong.
            let [a, b] = images;
            let diff = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b).saturating_mul(8)).collect::<Vec<u8>>();
            let diff: Vec<u8> = diff.chunks(4).flat_map(|p| [p[0], p[1], p[2], 255]).collect();
            for (name, rgba) in [("software", a), ("gpu", b), ("difference", &diff)] {
                write_png(&format!("{dir}/{:05}-{name}.png", d.draw), d.width, d.height, rgba)?;
            }
        }
    }
    for n in notes {
        println!("  note: {n}");
    }
    let s = t.speed(card, 3);
    let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0 / s.frames as f64;
    println!(
        "  {} draws a frame: software {:.2} ms, graphics card {:.2} ms ({:.2} ms of it recording)",
        s.draws / s.frames,
        ms(s.software),
        ms(s.host),
        ms(s.recording)
    );
    Ok(())
}

/// Something to do at a certain instruction count.
enum Do {
    Blind(bool),
    Plug(bool),
    Eject,
    /// Plug a USB drive in.
    Connect(PathBuf),
    Disconnect(PathBuf),
    Hold(String, i32),
    Lap,
    Picture,
}

/// The events of `--blind` and `--pad`, in order. A pad event is
/// `plug`, `pull`, `eject` (the console's button), `connect=FILE` or
/// `disconnect=FILE` for a USB drive, or NAME[=TO][/LENGTH] to hold a control (see
/// [`xe_machine::pad::Pad::hold`]) for that many instructions, twelve million if it does
/// not say.
fn timeline(o: &Opts, laps: impl Iterator<Item = u64>, pictures: impl Iterator<Item = u64>) -> Result<Vec<(u64, Do)>, String> {
    let mut out: Vec<_> = laps.map(|at| (at, Do::Lap)).chain(pictures.map(|at| (at, Do::Picture))).collect();
    if let Some(r) = o.get("blind") {
        let (from, to) = r.split_once('-').ok_or("--blind wants FROM-TO (instruction counts)")?;
        out.push((parse_num(from)?, Do::Blind(true)));
        out.push((parse_num(to)?, Do::Blind(false)));
    }
    for e in o.get("pad").iter().flat_map(|p| p.split(',')) {
        let (at, what) = e.split_once(':').ok_or("--pad wants COUNT:EVENT,...")?;
        let at = parse_num(at)?;
        match what {
            "eject" => out.push((at, Do::Eject)),
            "plug" | "pull" => out.push((at, Do::Plug(what == "plug"))),
            _ if let Some(drive) = what.strip_prefix("connect=") => out.push((at, Do::Connect(drive.into()))),
            _ if let Some(drive) = what.strip_prefix("disconnect=") => out.push((at, Do::Disconnect(drive.into()))),
            _ => {
                let (what, length) = what.split_once('/').map_or(Ok((what, 12_000_000)), |(w, n)| parse_num(n).map(|n| (w, n)))?;
                let (name, to) = what.split_once('=').unwrap_or((what, "100"));
                let to = to.parse().map_err(|_| format!("--pad: {to} is not a number"))?;
                if !xe_machine::pad::Pad::default().hold(name, to) {
                    return Err(format!("--pad: no control {name}"));
                }
                out.push((at, Do::Hold(name.into(), to)));
                out.push((at + length, Do::Hold(name.into(), 0)));
            }
        }
    }
    out.sort_by_key(|e| e.0);
    Ok(out)
}

/// The state of each captured draw as text: what changed in the registers
/// since the draw before, and the shaders when they differ.
fn draw_report(draws: &[xe_machine::gpu::DrawState]) -> String {
    use std::fmt::Write;
    let mut s = String::new();
    let mut last: Option<&xe_machine::gpu::DrawState> = None;
    for (n, d) in draws.iter().enumerate() {
        let _ = writeln!(s, "== draw {n}: prim {} count {} initiator {:#010x}", d.initiator & 0x3F, d.initiator >> 16, d.initiator);
        for (r, &v) in d.regs.iter().enumerate().skip(0x2000) {
            if last.map_or(0, |l| l.regs[r]) != v {
                let _ = writeln!(s, "  {r:04x} = {v:08x}  {}", f32::from_bits(v));
            }
        }
        for (k, name) in ["vertex", "pixel"].iter().enumerate() {
            if last.is_none_or(|l| l.shaders[k] != d.shaders[k]) {
                let _ = writeln!(s, "  {name} shader:");
                for w in d.shaders[k].chunks(3) {
                    let _ = writeln!(s, "    {}", w.iter().map(|x| format!("{x:08x} ")).collect::<String>());
                }
            }
        }
        last = Some(d);
    }
    s
}

/// A 16-bit stereo WAV file.
fn wav(frames: &[[i16; 2]]) -> Vec<u8> {
    let rate = xe_machine::audio::SAMPLE_RATE;
    let bytes = 4 * frames.len() as u32;
    let mut w = Vec::with_capacity(44 + bytes as usize);
    w.extend(b"RIFF");
    w.extend((36 + bytes).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend([1u16, 2].map(u16::to_le_bytes).concat());
    w.extend([rate, 4 * rate].map(u32::to_le_bytes).concat());
    w.extend([4u16, 16].map(u16::to_le_bytes).concat());
    w.extend(b"data");
    w.extend(bytes.to_le_bytes());
    w.extend(frames.iter().flatten().flat_map(|s| s.to_le_bytes()));
    w
}

fn write_png(path: &str, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let file = std::fs::File::create(path).map_err(|e| format!("{path}: {e}"))?;
    let mut e = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    e.set_color(png::ColorType::Rgba);
    e.write_header().and_then(|mut w| w.write_image_data(rgba)).map_err(|e| format!("{path}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::{Opts, boot, parse_time};

    #[test]
    fn a_region_is_refused_without_an_update() {
        let args = ["--region", "japan", "--nand", "none.bin"].map(String::from);
        assert!(boot(&Opts::parse(&args).unwrap()).is_err_and(|e| e.contains("--region")));
    }

    #[test]
    fn what_to_show_at_the_end_takes_no_value() {
        let args = ["--show-mmu", "--show-pci", "--show-latches", "--hdd", "drive.img"].map(String::from);
        let o = Opts::parse(&args).unwrap();
        assert!(["show-mmu", "show-pci", "show-latches"].iter().all(|name| o.get(name).is_some()));
        assert_eq!(o.get("hdd"), Some("drive.img"));
    }

    #[test]
    fn times_are_read_as_utc() {
        assert_eq!(parse_time("2024-02-29T12:34:56"), Ok(1_709_210_096_000));
        assert_eq!(parse_time("2010-11-04"), Ok(1_288_828_800_000));
        for bad in ["2023-02-29", "1999-01-01", "2010-13-01", "2010-11-04T24:00", "today"] {
            assert!(parse_time(bad).is_err(), "{bad}");
        }
    }
}
