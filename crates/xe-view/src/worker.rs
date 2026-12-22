//! The emulator thread: owns the machine, runs it in slices, and publishes
//! a snapshot of everything the window shows after each slice.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use xe_boot::BootConfig;
use xe_machine::{Machine, Stage, Stop};

pub enum Cmd {
    Run,
    Pause,
    Step(u64),
    Reset,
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

/// Everything the UI draws, copied out of the machine.
#[derive(Clone)]
pub struct Snapshot {
    pub state: RunState,
    pub error: Option<String>,
    pub stop: Option<String>,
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
}

impl Default for Snapshot {
    fn default() -> Self {
        Snapshot {
            state: RunState::Starting,
            error: None,
            stop: None,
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
        }
    }
}

pub struct Worker {
    pub tx: Sender<Cmd>,
    pub snap: Arc<Mutex<Snapshot>>,
}

pub fn spawn(cfg: BootConfig, autorun: bool, repaint: impl Fn() + Send + 'static) -> Worker {
    let (tx, rx) = channel();
    let snap = Arc::new(Mutex::new(Snapshot::default()));
    let shared = snap.clone();
    std::thread::Builder::new()
        .name("emulator".into())
        .spawn(move || run(cfg, autorun, rx, shared, repaint))
        .expect("spawn emulator thread");
    Worker { tx, snap }
}

struct Session {
    m: Machine,
    chain: String,
    notes: Vec<String>,
    post_seen: Vec<(u8, u64, Stage)>,
    stop: Option<String>,
    mips_history: Vec<f32>,
}

fn start(cfg: &BootConfig) -> Result<Session, String> {
    let p = xe_boot::prepare(cfg)?;
    Ok(Session { m: p.machine, chain: p.chain, notes: p.notes, post_seen: Vec::new(), stop: None, mips_history: Vec::new() })
}

/// Start a session. On failure show why and try again at each restart
/// request; None when the window has closed.
fn start_or_wait(
    cfg: &BootConfig,
    rx: &Receiver<Cmd>,
    shared: &Mutex<Snapshot>,
    repaint: &impl Fn(),
) -> Option<Session> {
    loop {
        match start(cfg) {
            Ok(s) => return Some(s),
            Err(e) => {
                shared.lock().unwrap().error = Some(e);
                repaint();
                while !matches!(rx.recv().ok()?, Cmd::Reset) {}
            }
        }
    }
}

fn run(cfg: BootConfig, autorun: bool, rx: Receiver<Cmd>, shared: Arc<Mutex<Snapshot>>, repaint: impl Fn()) {
    let Some(mut s) = start_or_wait(&cfg, &rx, &shared, &repaint) else { return };
    let mut running = autorun;
    // Instructions per slice, tuned to keep each slice near 25 ms.
    let mut slice: u64 = 200_000;
    let mut mips = 0.0;
    let mut window = (Instant::now(), 0u64);
    let mut last_publish = Instant::now() - Duration::from_secs(1);
    let mut dirty = true;

    loop {
        // Commands: block while idle, poll while running.
        let cmd = if running && s.stop.is_none() {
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
                Cmd::Run => running = true,
                Cmd::Pause => running = false,
                Cmd::Step(n) => {
                    running = false;
                    if s.stop.is_none() {
                        let stop = s.m.run(n, &[]);
                        note_stop(&mut s, stop);
                    }
                }
                Cmd::Reset => {
                    let Some(new) = start_or_wait(&cfg, &rx, &shared, &repaint) else { return };
                    s = new;
                    running = autorun;
                    window = (Instant::now(), 0);
                    mips = 0.0;
                }
            }
        }

        if running && s.stop.is_none() {
            let t0 = Instant::now();
            let before = s.m.icount;
            let stop = s.m.run(slice, &[]);
            let ran = s.m.icount - before;
            let dt = t0.elapsed().as_secs_f64().max(1e-6);
            slice = ((slice as f64) * (0.025 / dt)).clamp(10_000.0, 5_000_000.0) as u64;
            window.1 += ran;
            if window.0.elapsed() >= Duration::from_millis(500) {
                mips = window.1 as f64 / window.0.elapsed().as_secs_f64() / 1e6;
                s.mips_history.push(mips as f32);
                if s.mips_history.len() > 120 {
                    s.mips_history.remove(0);
                }
                window = (Instant::now(), 0);
            }
            note_stop(&mut s, stop);
            if s.stop.is_some() {
                running = false;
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

        if dirty && last_publish.elapsed() >= Duration::from_millis(33) {
            let state = if s.stop.is_some() {
                RunState::Halted
            } else if running {
                RunState::Running
            } else {
                RunState::Paused
            };
            let snap = capture(&mut s, state, if running { mips } else { 0.0 });
            *shared.lock().unwrap() = snap;
            last_publish = Instant::now();
            dirty = false;
            repaint();
        }
    }
}

fn note_stop(s: &mut Session, stop: Stop) {
    let t = s.m.cur;
    s.m.note_stage(t);
    s.stop = match stop {
        Stop::Halt(h) => Some(format!("thread {t}: {h}")),
        Stop::Breakpoint(a) => Some(format!("breakpoint {a:#x}")),
        Stop::AllSuspended => Some("every thread suspended".into()),
        Stop::Limit => None,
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
    let flow = m
        .trace
        .iter()
        .rev()
        .take(18)
        .rev()
        .map(|&(_, pc, w)| (pc, w, xe_cpu::disasm::disasm(pc, w)))
        .collect();
    let mut hot: Vec<(u64, u64, u64)> = m.soc.mmio_counts.iter().map(|(&p, &(r, w))| (p, r, w)).collect();
    hot.sort_by_key(|&(_, r, w)| std::cmp::Reverse(r + w));
    hot.truncate(8);
    let smc_log = &m.soc.smc.log;
    Snapshot {
        state,
        error: None,
        stop: s.stop.clone(),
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
    }
}
