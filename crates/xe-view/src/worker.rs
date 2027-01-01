//! The emulator thread: owns the machine, runs it in slices, and publishes
//! a snapshot of everything the window shows after each slice.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::input::Controls;
use crate::perf::{Made, Meter, Ran, SoundState};
use crate::sound::Queue;
use xe_boot::{BootConfig, console::Console, versions::Used};
use xe_gpu::host::Card;
use xe_machine::{Machine, Soc, Stage, Stop, disc::Disc, disk_image::DiskImage, menu, smc::Power, tray, usb::DISKS};
use xe_probe::Track;

pub enum Cmd {
    Run,
    Pause,
    Step(u64),
    Reset,
    Save(PathBuf),
    Load(PathBuf),
    /// Plug the controller in or pull it out.
    Plug(bool),
    Controls(Controls),
    /// Press the eject button.
    Eject,
    /// Change what is in the tray.
    Disc(Option<Box<Disc>>),
    /// Plug a USB drive in. The sender goes once that is done, here and below.
    PlugDrive(Box<DiskImage>, Sender<()>),
    PullDrive(PathBuf, Sender<()>),
    /// Tell the name and the picture of the title with this number, if it is
    /// running.
    Name(u32, Sender<(String, Vec<u8>)>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RunState {
    Starting,
    Running,
    Paused,
    Halted,
}

#[derive(Clone)]
pub struct Access {
    pub write: bool,
    pub addr: u64,
    pub size: usize,
    pub value: u64,
}

/// What the console is sending to the television.
pub struct Screen {
    pub width: u32,
    pub height: u32,
    pub picture: Picture,
}

pub enum Picture {
    Rgba(Vec<u8>),
    /// On the graphics card that also draws the window.
    Card(wgpu::TextureView),
}

/// Everything the UI draws, copied out of the machine.
#[derive(Clone)]
pub struct Snapshot {
    pub state: RunState,
    pub error: Option<String>,
    pub stop: Option<String>,
    /// What the console did with its own power.
    pub power: Option<Power>,
    pub chain: String,
    pub notes: Vec<String>,
    pub icount: u64,
    pub mips: f64,
    pub mips_history: Vec<f32>,
    pub stage: Stage,
    pub stages: Vec<(u64, Stage)>,
    pub post: Vec<(u8, u64, Stage)>,
    pub smc: Vec<String>,
    pub smc_total: usize,
    pub hle: Vec<(u64, String)>,
    pub accesses: Vec<Access>,
    pub hot_pages: Vec<(u64, u64, u64)>,
    pub pc: u64,
    pub msr: u64,
    pub gpr: [u64; 32],
    pub lr: u64,
    pub ctr: u64,
    pub cr: u32,
    pub srr0: u64,
    pub srr1: u64,
    pub hrmor: u64,
    pub tlb_len: usize,
    pub slb_len: usize,
    /// (address, word, text) around the pc.
    pub code: Vec<(u64, u32, String)>,
    /// Most recent instructions executed, oldest first.
    pub flow: Vec<(u64, u32, String)>,
    /// Frames the console has put on the screen each second.
    pub fps: f32,
    /// The console's time over real time.
    pub speed: f32,
    /// The outcome of the last save or load. Each is an `Arc` of its own, which
    /// tells two with the same text apart.
    pub message: Arc<str>,
    pub threads: Vec<ThreadView>,
    pub uart: String,
    pub plugged: bool,
    pub drives: Drives,
}

/// The console's drives.
#[derive(Clone, Default)]
pub struct Drives {
    pub tray_open: bool,
    pub disc: Option<String>,
    pub disc_read: u64,
    /// Bytes read and written, when a hard drive is attached.
    pub hdd: Option<[u64; 2]>,
    pub usb: Vec<[u64; 2]>,
    pub trouble: Vec<String>,
}

#[derive(Clone)]
pub struct ThreadView {
    pub running: bool,
    pub pc: u64,
    pub stage: Stage,
    pub icount: u64,
}

impl Default for Snapshot {
    fn default() -> Self {
        Snapshot {
            state: RunState::Starting,
            error: None,
            stop: None,
            power: None,
            chain: String::new(),
            notes: Vec::new(),
            icount: 0,
            mips: 0.0,
            mips_history: Vec::new(),
            stage: Stage::Other,
            stages: Vec::new(),
            post: Vec::new(),
            smc: Vec::new(),
            smc_total: 0,
            hle: Vec::new(),
            accesses: Vec::new(),
            hot_pages: Vec::new(),
            pc: 0,
            msr: 0,
            gpr: [0; 32],
            lr: 0,
            ctr: 0,
            cr: 0,
            srr0: 0,
            srr1: 0,
            hrmor: 0,
            tlb_len: 0,
            slb_len: 0,
            code: Vec::new(),
            flow: Vec::new(),
            fps: 0.0,
            speed: 0.0,
            message: Arc::default(),
            threads: Vec::new(),
            uart: String::new(),
            plugged: false,
            drives: Drives::default(),
        }
    }
}

/// How to start a machine.
pub struct Config {
    pub boot: BootConfig,
    /// The graphics card to draw with, none to draw in software, or why there is no card.
    pub card: Result<Option<Card>, String>,
    /// Run the CPU threads at the same time.
    pub parallel: bool,
    /// Controls to move by themselves: seconds of the console's time from
    /// the start, name and position.
    pub script: Vec<(f64, String, i32)>,
    pub menu: Option<menu::Shown>,
    /// What the user has to know at a start. It is told only once, so a restart must
    /// not lose it, as it does the snapshot.
    pub warn: Sender<String>,
}

impl Config {
    fn warn(&self, warnings: Vec<String>) {
        for w in warnings {
            let _ = self.warn.send(w);
        }
    }
}

pub struct Worker {
    pub tx: Sender<Cmd>,
    pub snap: Arc<Mutex<Snapshot>>,
    pub shown: Arc<Shown>,
    /// Ends some time after `tx` is dropped, and with it the hold on the
    /// drives' files.
    pub thread: JoinHandle<()>,
    pub meter: Arc<Mutex<Meter>>,
}

/// The console's swaps and draws up to a picture. Two with the same are one
/// frame, looked at twice.
pub type Drawn = (u64, u64);

/// The newest picture that is complete.
pub struct Shown {
    screen: Mutex<Option<(Arc<Screen>, Drawn)>>,
    /// Have the window drawn again.
    repaint: Box<dyn Fn() + Send + Sync>,
}

impl Shown {
    fn set(&self, s: Option<(Arc<Screen>, Drawn)>) {
        *self.screen.lock().unwrap() = s;
        (self.repaint)();
    }

    pub fn get(&self) -> Option<(Arc<Screen>, Drawn)> {
        self.screen.lock().unwrap().clone()
    }
}

pub fn spawn(
    cfg: Config,
    resume: Option<PathBuf>,
    autorun: bool,
    sound: Arc<Mutex<Queue>>,
    repaint: impl Fn() + Send + Sync + 'static,
) -> Worker {
    let (tx, rx) = channel();
    let shown = Arc::new(Shown { screen: Mutex::new(None), repaint: Box::new(repaint) });
    let its = shown.clone();
    let snap = Arc::new(Mutex::new(Snapshot::default()));
    let shared = snap.clone();
    let meter = Arc::new(Mutex::new(Meter::new(cfg.card.iter().flatten().next().map(|c| c.timings.clone()))));
    let measured = meter.clone();
    let thread = std::thread::Builder::new()
        .name("emulator".into())
        .spawn(move || run(cfg, resume, autorun, rx, shared, sound, its, measured))
        .expect("spawn emulator thread");
    Worker { tx, snap, shown, thread, meter }
}

struct Session {
    m: Console,
    chain: String,
    notes: Vec<String>,
    post_seen: Vec<(u8, u64, Stage)>,
    stop: Option<String>,
    mips_history: Vec<f32>,
    /// Pictures on the graphics card. Nobody else has those that are free.
    pictures: Vec<Arc<Screen>>,
    /// At the last [`Session::picture`].
    drawn: Drawn,
    fps: f32,
    speed: f32,
    message: Arc<str>,
    used: Used,
}

fn start(cfg: &Config) -> Result<Session, String> {
    let card = cfg.card.clone()?;
    let mut p = xe_boot::prepare(&cfg.boot)?;
    cfg.warn(p.warnings);
    p.machine.soc.plug_pad(true);
    p.machine.parallel = cfg.parallel;
    p.machine.real_time = true;
    p.machine.soc.gpu.menu = cfg.menu.clone().map(menu::Watch::new);
    if let Some(c) = card {
        p.machine.soc.gpu.renderer.use_card(c);
        p.machine.soc.gpu.renderer.remember(cfg.boot.cache.as_deref());
        p.machine.soc.gpu.renderer.hasty(true);
    }
    Ok(Session {
        m: p.machine,
        chain: p.chain,
        notes: p.notes,
        post_seen: Vec::new(),
        stop: None,
        mips_history: Vec::new(),
        pictures: Vec::new(),
        drawn: (0, 0),
        fps: 0.0,
        speed: 0.0,
        message: Arc::default(),
        used: p.used,
    })
}

impl Session {
    /// Show the front buffer, without a trip through memory if there is a
    /// card. It can change without a swap or a draw: XeLL writes its text
    /// straight into it.
    fn picture(&mut self, shown: &Arc<Shown>) {
        let soc = &mut self.m.soc;
        let Some(f) = &soc.gpu.front() else { return };
        let drawn = (soc.gpu.swaps, soc.gpu.draws);
        self.drawn = drawn;
        let Some(card) = soc.gpu.renderer.card() else {
            let picture = Picture::Rgba(f.read(&soc.ram));
            return shown.set(Some((Arc::new(Screen { width: f.width, height: f.height, picture }), drawn)));
        };
        self.pictures.retain(|s| (s.width, s.height) == (f.width, f.height));
        let free = self.pictures.iter().find(|s| Arc::strong_count(s) == 1).cloned();
        let next = free.unwrap_or_else(|| {
            let texture = card.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("screen"),
                size: wgpu::Extent3d { width: f.width, height: f.height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::STORAGE_BINDING | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let new =
                Arc::new(Screen { width: f.width, height: f.height, picture: Picture::Card(texture.create_view(&Default::default())) });
            self.pictures.push(new.clone());
            new
        });
        let (done, shown) = (next.clone(), shown.clone());
        if let Picture::Card(view) = &next.picture {
            soc.gpu.renderer.show(f, &soc.ram, view, move || shown.set(Some((done, drawn))));
        }
    }
}

/// Move the drives and the disc from one machine to another.
fn swap_drives(a: &mut Session, b: &mut Session) {
    std::mem::swap(&mut a.m.soc.hdd.unit.image, &mut b.m.soc.hdd.unit.image);
    for (a, b) in a.m.soc.usb.disks.iter_mut().zip(&mut b.m.soc.usb.disks) {
        std::mem::swap(&mut a.image, &mut b.image);
    }
    std::mem::swap(&mut a.m.soc.dvd.unit.disc, &mut b.m.soc.dvd.unit.disc);
}

fn drives(soc: &mut Soc) -> impl Iterator<Item = &mut DiskImage> {
    soc.usb.disks.iter_mut().map(|d| &mut d.image).chain([&mut soc.hdd.unit.image]).flatten()
}

/// Which USB drive is in each port.
fn usb_paths(soc: &Soc) -> [Option<PathBuf>; DISKS] {
    soc.usb.disks.each_ref().map(|d| d.image.as_ref().map(|i| i.path.clone()))
}

/// Replace the session's machine with a saved one. The drives stay: `cfg`
/// must not name them, since the old machine still holds their files.
fn resume_from(s: &mut Session, cfg: &Config, path: &Path) -> Result<(), String> {
    let mut new = start(cfg)?;
    swap_drives(s, &mut new);
    let mut scratch: Vec<_> = drives(&mut new.m.soc).map(|_| Default::default()).collect();
    drives(&mut new.m.soc).zip(&mut scratch).for_each(|(d, kept)| d.swap_scratch(kept));
    let ports = usb_paths(&new.m.soc);
    if let Err(e) = new.m.load_file(path) {
        // It may have moved the drives to other ports already.
        if usb_paths(&new.m.soc) != ports {
            let [a, b] = &mut new.m.soc.usb.disks;
            std::mem::swap(&mut a.image, &mut b.image);
        }
        drives(&mut new.m.soc).zip(&mut scratch).for_each(|(d, kept)| d.swap_scratch(kept));
        let unit = &mut new.m.soc.dvd.unit;
        if let Some(Some(disc)) = unit.next.take() {
            unit.disc = Some(disc);
        }
        swap_drives(s, &mut new);
        return Err(format!("{}: {e}", path.display()));
    }
    new.message = format!("resumed {}", path.display()).into();
    // Codes from before the save have no arrival time.
    new.post_seen = new.m.soc.post.iter().map(|&c| (c, 0, Stage::Other)).collect();
    *s = new;
    Ok(())
}

/// Start a session. On failure show why and try again at each restart
/// request; None when the window has closed.
fn start_or_wait(cfg: &Config, rx: &Receiver<Cmd>, shared: &Mutex<Snapshot>, shown: &Shown) -> Option<Session> {
    loop {
        match start(cfg) {
            Ok(s) => return Some(s),
            Err(e) => {
                shared.lock().unwrap().error = Some(e);
                (shown.repaint)();
                while !matches!(rx.recv().ok()?, Cmd::Reset) {}
            }
        }
    }
}

fn run(
    cfg: Config,
    resume: Option<PathBuf>,
    autorun: bool,
    rx: Receiver<Cmd>,
    shared: Arc<Mutex<Snapshot>>,
    sound: Arc<Mutex<Queue>>,
    shown: Arc<Shown>,
    meter: Arc<Mutex<Meter>>,
) {
    let Some(mut s) = start_or_wait(&cfg, &rx, &shared, &shown) else { return };
    let mut script = cfg.script.clone().into_iter().peekable();
    let cfg = Config { boot: BootConfig { hdd: None, usb: Vec::new(), disc: None, ..cfg.boot }, ..cfg };
    if let Some(p) = resume
        && let Err(e) = resume_from(&mut s, &cfg, &p)
    {
        s.message = e.into();
    }
    let began = s.m.cpus[0].tb;
    let mut running = autorun;
    let mut frames = (Instant::now(), s.m.soc.gpu.swaps, s.m.cpus[0].tb);
    let mut mips = 0.0;
    let mut window = (Instant::now(), 0u64);
    let mut swapped = Instant::now();
    let mut last_publish = Instant::now() - Duration::from_secs(1);
    let mut dirty = true;

    loop {
        // Commands: block while idle, poll while running.
        let now = s.m.cpus[0].tb;
        let ahead = if running && s.stop.is_none() { time_ahead(&mut s.m) } else { Duration::ZERO };
        let cmd = if ahead > Duration::from_micros(200) {
            let t = Instant::now();
            std::thread::sleep(ahead.min(Duration::from_millis(4)));
            let now = Instant::now();
            xe_probe::record(Track::Console, "Waits for the clock", t, now);
            meter.lock().unwrap().waited(now - t);
            rx.try_recv().ok()
        } else if running && s.stop.is_none() {
            match rx.try_recv() {
                Ok(c) => Some(c),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(_) => return,
            }
        } else {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(c) => Some(c),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => None,
                Err(_) => return,
            }
        };
        if let Some(c) = cmd {
            dirty = true;
            match c {
                Cmd::Run => {
                    if !running {
                        meter.lock().unwrap().resumed();
                    }
                    running = true;
                }
                Cmd::Pause => running = false,
                Cmd::Step(n) => {
                    running = false;
                    if s.stop.is_none() {
                        // Keeping a trace rules out recompiled code.
                        s.m.trace_len = 32;
                        let stop = s.m.run(n, &[]);
                        s.m.trace_len = 0;
                        note_stop(&mut s, stop);
                    }
                }
                Cmd::Reset => {
                    s.m.leave();
                    let Some(mut new) = start_or_wait(&cfg, &rx, &shared, &shown) else { return };
                    swap_drives(&mut s, &mut new);
                    shown.set(None);
                    new.m.soc.dvd.unit.next = s.m.soc.dvd.unit.next.take();
                    s = new;
                    sound.lock().unwrap().clear();
                    running = autorun;
                    window = (Instant::now(), 0);
                    frames = (Instant::now(), 0, 0);
                    mips = 0.0;
                }
                Cmd::Save(p) => {
                    s.message = match s.m.save_file(&p) {
                        Ok(()) => format!("saved {}", p.display()),
                        Err(e) => format!("{}: {e}", p.display()),
                    }
                    .into();
                }
                Cmd::Load(p) => {
                    if let Err(e) = resume_from(&mut s, &cfg, &p) {
                        s.message = e.into();
                    } else {
                        sound.lock().unwrap().clear();
                    }
                    frames = (Instant::now(), s.m.soc.gpu.swaps, s.m.cpus[0].tb);
                }
                Cmd::Plug(on) => s.m.soc.plug_pad(on),
                Cmd::Eject => s.m.soc.press_eject(),
                Cmd::Disc(None) => s.m.soc.change_disc(None),
                Cmd::Disc(Some(d)) => {
                    s.message = format!("inserted {}", d.path.display()).into();
                    s.m.soc.change_disc(Some(*d));
                }
                // The window has made sure that there is a free port.
                Cmd::PlugDrive(d, _done) => {
                    cfg.warn(xe_boot::plugged(&cfg.boot, s.used, &d.path, &mut s.notes));
                    drop(s.m.soc.plug_drive(*d));
                }
                Cmd::PullDrive(p, _done) => drop(s.m.soc.pull_drive(&p)),
                Cmd::Name(id, tell) => {
                    if let Some(found) = xe_boot::games::find_resource(&s.m.soc.ram, id) {
                        let _ = tell.send(found);
                    }
                }
                Cmd::Controls(c) => s.m.soc.usb.pad.set(c.buttons, c.triggers, c.sticks),
            }
        }

        if running && s.stop.is_none() && time_ahead(&mut s.m) <= Duration::from_micros(200) {
            while let Some((_, name, to)) = script.next_if(|e| now.saturating_sub(began) as f64 / 50e6 >= e.0) {
                s.m.soc.usb.pad.hold(&name, to);
            }
            let t0 = Instant::now();
            let before = s.m.icount;
            let counted = counts(&s.m);
            s.m.soc.gpu.flips.get_or_insert_default();
            s.m.soc.audio.out.get_or_insert_default();
            s.m.until = s.m.ticks + STEP;
            let stop = s.m.run(MOST, &[]);
            s.m.until = u64::MAX;
            let heard = {
                let mut q = sound.lock().unwrap();
                q.push(&s.m.soc.audio.out.take().unwrap_or_default());
                SoundState { delay: q.delay(), gaps: q.gaps }
            };
            {
                let mut m = meter.lock().unwrap();
                let now = counts(&s.m);
                let [compiled, read_bytes, damaged] = std::array::from_fn(|i| now[i] - counted[i]);
                let Soc { hdd, dvd, usb, .. } = &mut s.m.soc;
                let mut files = std::mem::take(&mut hdd.host_nanos) + std::mem::take(&mut dvd.host_nanos);
                let mut longest = std::mem::take(&mut hdd.host_longest).max(std::mem::take(&mut dvd.host_longest));
                for d in &mut usb.disks {
                    files += std::mem::take(&mut d.host_nanos);
                    longest = longest.max(std::mem::take(&mut d.host_longest));
                }
                let ended = Instant::now();
                xe_probe::record(Track::Console, "Runs", t0, ended);
                m.ran(Ran {
                    took: ended - t0,
                    load: std::mem::take(&mut s.m.load),
                    files: Duration::from_nanos(files),
                    longest_file: Duration::from_nanos(longest),
                    read_bytes,
                    compiled,
                    damaged,
                });
                m.code = s.m.jit.as_ref().map_or(0, |j| j.code_bytes());
                m.sound(heard);
                for (at, console) in s.m.soc.gpu.flips.take().unwrap_or_default() {
                    m.made(Made { at, console });
                }
            }
            let ran = s.m.icount - before;
            window.1 += ran;
            if window.0.elapsed() >= Duration::from_millis(500) {
                mips = window.1 as f64 / window.0.elapsed().as_secs_f64() / 1e6;
                s.mips_history.push(mips as f32);
                if s.mips_history.len() > 120 {
                    s.mips_history.remove(0);
                }
                window = (Instant::now(), 0);
            }
            if frames.0.elapsed() >= Duration::from_secs(1) {
                let (swaps, time, passed) = (s.m.soc.gpu.swaps, s.m.cpus[0].tb, frames.0.elapsed().as_secs_f32());
                s.fps = swaps.saturating_sub(frames.1) as f32 / passed;
                s.speed = time.saturating_sub(frames.2) as f32 / 50e6 / passed;
                frames = (Instant::now(), swaps, time);
            }
            note_stop(&mut s, stop);
            if s.stop.is_some() || s.m.soc.smc.power().is_some() {
                running = false;
            }
            if s.m.soc.gpu.swaps != s.drawn.0 {
                s.picture(&shown);
                swapped = Instant::now();
            }
            dirty = true;
        }
        // New POST codes get stamped with the slice they appeared in.
        while s.post_seen.len() < s.m.soc.post.len() {
            let c = s.m.soc.post[s.post_seen.len()];
            let t = s.m.cur;
            s.m.note_stage(t);
            s.post_seen.push((c, s.m.icount, s.m.stage));
        }

        // While pictures come, the window is drawn again for those alone: a
        // display in step with it would have to show the extra ones too.
        let pictures = running && swapped.elapsed() < Duration::from_millis(100);
        let between = pictures && swapped < last_publish;
        if dirty && !between && last_publish.elapsed() >= Duration::from_millis(33) {
            let state = if s.stop.is_some() {
                RunState::Halted
            } else if running {
                RunState::Running
            } else {
                RunState::Paused
            };
            if !pictures {
                s.picture(&shown);
            }
            let snap = capture(&mut s, state, if running { mips } else { 0.0 });
            *shared.lock().unwrap() = snap;
            last_publish = Instant::now();
            dirty = false;
            if !pictures {
                (shown.repaint)();
            }
        }
    }
}

/// How far the console is ahead of real time.
fn time_ahead(m: &mut Machine) -> Duration {
    m.pace.ahead(Instant::now(), m.ticks)
}

/// Time base ticks to run at a time: 1 ms. The controls and new pictures wait
/// for the end of it.
const STEP: u64 = 50_000;
/// Instructions to run at most, if the console's time stands still.
const MOST: u64 = 5_000_000;

/// Pieces of code recompiled, bytes read from the drives, and damaged pieces
/// of sound so far.
fn counts(m: &Machine) -> [u64; 3] {
    let compiled = m.jit.as_ref().map_or(0, |j| j.stats.compiled);
    let usb: u64 = m.soc.usb.disks.iter().map(|d| d.read_bytes).sum();
    [compiled, m.soc.hdd.read_bytes + m.soc.dvd.read_bytes + usb, m.soc.xma.damaged]
}

fn note_stop(s: &mut Session, stop: Stop) {
    let t = s.m.cur;
    s.m.note_stage(t);
    s.stop = match stop {
        Stop::Halt(h) => Some(format!("thread {t}: {h}")),
        Stop::Breakpoint(a) => Some(format!("breakpoint {a:#x}")),
        Stop::AllSuspended => Some("every thread suspended".into()),
        Stop::Limit | Stop::Power(_) => None,
    };
}

fn insn_at(m: &Machine, t: usize, ea: u64) -> Option<u32> {
    m.soc.peek_u32(m.ifetch_phys(t, ea))
}

fn capture(s: &mut Session, state: RunState, mips: f64) -> Snapshot {
    let m = &s.m;
    let c = m.cpu();
    let mut code = Vec::new();
    let base = c.pc.wrapping_sub(10 * 4);
    for i in 0..26u64 {
        let ea = base.wrapping_add(i * 4);
        let (w, text) = match insn_at(m, m.cur, ea) {
            Some(w) => (w, xe_cpu::disasm::disasm(ea, w)),
            None => (0, "(no memory)".to_string()),
        };
        code.push((ea, w, text));
    }
    let flow = m.trace.iter().rev().take(18).rev().map(|&(_, pc, w)| (pc, w, xe_cpu::disasm::disasm(pc, w))).collect();
    let mut hot: Vec<(u64, u64, u64)> = m.soc.mmio_counts.iter().map(|(&p, &(r, w))| (p, r, w)).collect();
    hot.sort_by_key(|&(_, r, w)| std::cmp::Reverse(r + w));
    hot.truncate(8);
    let smc_log = &m.soc.smc.log;
    Snapshot {
        state,
        error: None,
        stop: s.stop.clone(),
        power: m.soc.smc.power(),
        chain: s.chain.clone(),
        notes: s.notes.clone(),
        icount: m.icount,
        mips,
        mips_history: s.mips_history.clone(),
        stage: m.stage,
        stages: m.stages.clone(),
        post: s.post_seen.clone(),
        smc: smc_log.iter().rev().take(40).map(|x| x.describe()).collect(),
        smc_total: smc_log.len(),
        hle: m.hle_log.iter().rev().take(20).cloned().collect(),
        accesses: m
            .soc
            .mmio_log
            .iter()
            .rev()
            .take(60)
            .map(|a| Access { write: a.write, addr: a.addr, size: a.size, value: a.value })
            .collect(),
        hot_pages: hot,
        pc: c.pc,
        msr: c.msr,
        gpr: c.gpr,
        lr: c.lr,
        ctr: c.ctr,
        cr: c.cr,
        srr0: c.sprs[26],
        srr1: c.sprs[27],
        hrmor: c.sprs[313],
        tlb_len: c.tlb.len(),
        slb_len: c.slb.len(),
        code,
        flow,
        fps: s.fps,
        speed: s.speed,
        message: s.message.clone(),
        threads: m
            .cpus
            .iter()
            .enumerate()
            .map(|(t, c)| ThreadView {
                running: c.running,
                pc: c.pc,
                stage: Stage::of(c.pc, m.ifetch_phys(t, c.pc), c.msr),
                icount: c.icount,
            })
            .collect(),
        uart: String::from_utf8_lossy(&m.soc.uart_out[m.soc.uart_out.len().saturating_sub(2000)..]).into_owned(),
        plugged: m.soc.usb.plugged(),
        drives: Drives {
            tray_open: m.soc.smc.tray.state != tray::state::CLOSED,
            disc: m.soc.dvd.unit.disc.as_ref().map(|d| d.path.file_name().unwrap_or_default().to_string_lossy().into_owned()),
            disc_read: m.soc.dvd.read_bytes,
            hdd: m.soc.hdd.unit.image.is_some().then_some([m.soc.hdd.read_bytes, m.soc.hdd.written_bytes]),
            usb: m.soc.usb.disks.iter().filter(|d| d.image.is_some()).map(|d| [d.read_bytes, d.written_bytes]).collect(),
            trouble: {
                let usb = m.soc.usb.disks.iter().flat_map(|d| &d.trouble);
                m.soc.hdd.unit.trouble.iter().chain(&m.soc.dvd.unit.trouble).chain(usb).cloned().collect()
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_a_graphics_card_the_console_does_not_start() {
        let boot = BootConfig::in_folder("no console".as_ref());
        let cfg = Config { boot, card: Err("no card".into()), menu: None, parallel: false, script: Vec::new(), warn: channel().0 };
        assert_eq!(start(&cfg).err().as_deref(), Some("no card"));
    }
}
