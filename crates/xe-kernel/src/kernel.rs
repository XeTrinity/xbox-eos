//! The kernel itself: how programs get here and back.
//!
//! Most functions that programs import are two instructions long: `sc` and
//! `blr`. `sc` makes the processor go to its system call vector, where the
//! machine stops and [`Kernel::run`] looks up which function was meant. In the
//! same way it handles interrupts and addresses the processor does not know.
//! All processors stand still meanwhile. The functions that programs call most
//! often have code of their own instead (`calls/short.rs`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::ops::Index;
use std::path::Path;

use xe_cpu::state::{TlbEntry, irq, spr, tscr};
use xe_cpu::{Bus, Halt};
use xe_machine::state_file::{self, Kind};
use xe_machine::{CLOCK_IRQ, INSNS_PER_TICK, Machine, Stage, Stop, iic, phys, soc::Soc};
use xe_state::{State, bad};

use crate::calls;
use crate::drive::Drive;
use crate::files::{Disc, Mounted, MountedDisc, PARTS, Pages};
use crate::fonts;
use crate::guest::latin;
use crate::memory::{self, Memory, PAGE};
use crate::modules::{Module, RECORD};
use crate::objects::Object;
use crate::plugs::Plugs;
use crate::region::Region;
use crate::threads::{Cpu, Thread, Timer};
use crate::update::Update;

/// Results of calls, as Windows NT numbers them.
pub mod status {
    pub const SUCCESS: u32 = 0;
    pub const USER_APC: u32 = 0xC0;
    pub const TIMEOUT: u32 = 0x102;
    pub const PENDING: u32 = 0x103;
    pub const OBJECT_NAME_EXISTS: u32 = 0x4000_0000;
    pub const NO_MORE_FILES: u32 = 0x8000_0006;
    pub const NO_MORE_ENTRIES: u32 = 0x8000_001A;
    pub const UNSUCCESSFUL: u32 = 0xC000_0001;
    pub const NOT_IMPLEMENTED: u32 = 0xC000_0002;
    pub const INVALID_HANDLE: u32 = 0xC000_0008;
    pub const INVALID_PARAMETER: u32 = 0xC000_000D;
    pub const NO_SUCH_DEVICE: u32 = 0xC000_000E;
    pub const NO_SUCH_FILE: u32 = 0xC000_000F;
    pub const INVALID_DEVICE_REQUEST: u32 = 0xC000_0010;
    pub const END_OF_FILE: u32 = 0xC000_0011;
    pub const WRONG_VOLUME: u32 = 0xC000_0012;
    pub const NO_MEDIA: u32 = 0xC000_0013;
    pub const UNRECOGNIZED_MEDIA: u32 = 0xC000_0014;
    pub const NO_MEMORY: u32 = 0xC000_0017;
    pub const CONFLICTING_ADDRESSES: u32 = 0xC000_0018;
    pub const ACCESS_DENIED: u32 = 0xC000_0022;
    pub const BUFFER_TOO_SMALL: u32 = 0xC000_0023;
    pub const OBJECT_TYPE_MISMATCH: u32 = 0xC000_0024;
    pub const DISK_CORRUPT: u32 = 0xC000_0032;
    pub const OBJECT_NAME_INVALID: u32 = 0xC000_0033;
    pub const OBJECT_NAME_NOT_FOUND: u32 = 0xC000_0034;
    pub const OBJECT_NAME_COLLISION: u32 = 0xC000_0035;
    pub const OBJECT_PATH_NOT_FOUND: u32 = 0xC000_003A;
    pub const SHARING_VIOLATION: u32 = 0xC000_0043;
    pub const MUTANT_NOT_OWNED: u32 = 0xC000_0046;
    pub const SEMAPHORE_LIMIT_EXCEEDED: u32 = 0xC000_0047;
    pub const DELETE_PENDING: u32 = 0xC000_0056;
    pub const INVALID_IMAGE_FORMAT: u32 = 0xC000_007B;
    pub const DISK_FULL: u32 = 0xC000_007F;
    pub const DEVICE_DATA_ERROR: u32 = 0xC000_009C;
    pub const DEVICE_NOT_CONNECTED: u32 = 0xC000_009D;
    pub const NOT_AT_BASE: u32 = 0xC000_009F;
    pub const WRITE_PROTECTED: u32 = 0xC000_00A2;
    pub const DEVICE_NOT_READY: u32 = 0xC000_00A3;
    pub const FILE_IS_A_DIRECTORY: u32 = 0xC000_00BA;
    pub const NOT_SAME_DEVICE: u32 = 0xC000_00D4;
    pub const DIRECTORY_NOT_EMPTY: u32 = 0xC000_0101;
    pub const NOT_A_DIRECTORY: u32 = 0xC000_0103;
    pub const CANNOT_DELETE: u32 = 0xC000_0121;
    pub const DLL_NOT_FOUND: u32 = 0xC000_0135;
    pub const ORDINAL_NOT_FOUND: u32 = 0xC000_0138;
    pub const ENTRYPOINT_NOT_FOUND: u32 = 0xC000_0139;
    pub const UNRECOGNIZED_VOLUME: u32 = 0xC000_014F;
    /// The disc drive has not found out yet what kind of disc is in it. Windows
    /// NT uses the number for something else.
    pub const NOT_CHECKED: u32 = 0xC000_0156;
    pub const NOT_FOUND: u32 = 0xC000_0225;
    pub const NOT_MOUNTED: u32 = 0xC000_026E;
    pub const DEVICE_REMOVED: u32 = 0xC000_02B6;
    /// Not from Windows NT: the title is for consoles of other regions. The
    /// dashboard then says "Wrong Region" (observed).
    pub const WRONG_REGION: u32 = 0xC005_0001;
    /// Not from Windows NT: there is no key pressed since the last time.
    pub const NO_INPUT: u32 = 0x48F;
}

/// Where the processor goes for each kind of interrupt.
mod vector {
    pub const RESET: u64 = 0x100;
    pub const DATA: u64 = 0x300;
    pub const FETCH: u64 = 0x400;
    pub const EXTERNAL: u64 = 0x500;
    pub const PROGRAM: u64 = 0x700;
    pub const NO_FLOATING_POINT: u64 = 0x800;
    pub const DECREMENTER: u64 = 0x900;
    pub const CALL: u64 = 0xC00;
    pub const ALL: [u64; 12] = [RESET, 0x200, DATA, 0x380, FETCH, 0x480, EXTERNAL, 0x600, PROGRAM, NO_FLOATING_POINT, DECREMENTER, CALL];
}

/// Reason bits of SRR1 and DSISR: nothing known about the address.
const UNKNOWN_ADDRESS: u64 = 0x4000_0000;
/// Reason bits of SRR1: a trap instruction, and one that does not exist.
const TRAP: u64 = 0x2_0000;
const ILLEGAL: u64 = 0x8_0000;
/// The bits of SRR1 that tell the reason and are not from the MSR.
const REASONS: u64 = 0x783F_0000;
/// Pages a processor remembers before it starts anew. It has room for 65535.
const MOST_PAGES: usize = 40_000;
/// Variables that do not exist yet have addresses from here on, so that using
/// one stops with its number.
pub(crate) const NO_VARIABLES: u32 = 0x7F10_0000;
/// Stubs: one for each of the kernel's functions, then our own.
const FUNCTIONS: u32 = 0x400;
const RETURN: u32 = FUNCTIONS;
const THREAD_EXIT: u32 = FUNCTIONS + 1;
/// The thread that sound is made on does nothing but call this.
const SOUND: u32 = FUNCTIONS + 2;
const STUBS: u32 = FUNCTIONS + 3;
/// Where the hypervisor lets programs see the state of its keys and what it
/// found wrong with the console. All 0: it has no keys and nothing is wrong.
const SHARED: u32 = 0x8E03_0000;
/// Also there: what the console may do, as observed on a retail one. The
/// dashboard offers the initial setup only with the first of the three bits,
/// and xam starts games of the original Xbox only with the second.
const ALLOWED: (u32, u32) = (SHARED + 0x8614, 0x7_0000);
/// Also there: [`Region::games`].
const REGION: u32 = SHARED + 0x8602;
/// Timestamps count from 1601 in units of 100 ns.
const UNIX_EPOCH: u64 = 116_444_736_000_000_000;
pub(crate) const TICKS_PER_UNIT: u64 = 5;
/// How long a console has been on when this kernel starts. A real one shows the boot animation
/// before its first title, and this one does not. What xam does by the clock was over by then:
/// until five seconds after the start, a game waits for a drive for HD DVDs (observed).
///
/// The clock of kernel 17559 on a Trinity says 15.6 s at the first instruction of a game that is
/// started at once (observed with Halo 3), and this kernel takes a second to get there.
const ON_BEFORE: u64 = 146 * 1_000_000 * TICKS_PER_UNIT;

/// The arguments in registers, whole or as the 32 bits most functions use.
#[derive(Clone, Default)]
pub struct Args {
    pub long: [u64; 8],
    words: [u32; 8],
}

xe_state::state!(Args { long, words });

impl Index<usize> for Args {
    type Output = u32;
    fn index(&self, i: usize) -> &u32 {
        &self.words[i]
    }
}

/// What a call returns.
pub enum Out {
    Value(u64),
    /// Nothing, or its thread does not go on yet.
    Nothing,
    /// This is not written yet, or cannot be right.
    Stop(String),
}

impl From<u32> for Out {
    fn from(v: u32) -> Self {
        Out::Value(v as u64)
    }
}

impl From<bool> for Out {
    fn from(v: bool) -> Self {
        Out::Value(v as u64)
    }
}

impl From<()> for Out {
    fn from((): ()) -> Self {
        Out::Nothing
    }
}

/// A result, or the status that tells what is wrong.
impl From<Result<(), u32>> for Out {
    fn from(r: Result<(), u32>) -> Self {
        r.err().unwrap_or(status::SUCCESS).into()
    }
}

pub type Call = fn(&mut Kernel, &Args) -> Out;

pub struct Kernel {
    pub machine: Machine,
    pub memory: Memory,
    pub update: Update,
    pub cpus: Vec<Cpu>,
    pub threads: BTreeMap<u32, Thread>,
    /// Those that ended and whose objects are still in use.
    pub ended: BTreeMap<u32, Thread>,
    pub timers: BTreeMap<u32, Timer>,
    pub objects: BTreeMap<u32, Object>,
    pub handles: BTreeMap<u32, u32>,
    pub names: BTreeMap<String, u32>,
    pub modules: Vec<Module>,
    pub(crate) disc: Option<Disc>,
    /// How many discs there have been in the drive.
    pub(crate) discs: u32,
    /// The files in each part of the drives, once somebody has asked for them.
    pub(crate) drives: [Option<Drive>; PARTS.len()],
    pub(crate) plugs: Plugs,
    /// The names of the update's files by where on that they belong.
    pub(crate) system_paths: BTreeMap<String, String>,
    /// By the addresses of their devices.
    pub(crate) packages: BTreeMap<u32, Mounted>,
    pub(crate) installed: BTreeMap<u32, MountedDisc>,
    pub(crate) pages: Pages,
    /// What the title's drivers are to do, by address.
    pub(crate) requests: BTreeMap<u32, calls::Request>,
    /// Those it can be for. A real console has one; with more, each title finds
    /// the console in a region that it is for.
    regions: Vec<Region>,
    /// The one it is for now.
    pub(crate) region: Region,
    /// Whether the title is a game, not one of the system's own.
    playing: bool,
    /// An address that was used in the current call and is not mapped.
    pub fault: Option<u32>,
    pub(crate) turns: u64,
    /// The machine's ticks start anew with each run. This is [`ON_BEFORE`] and what had
    /// passed in those before, less what this one had when it went on from their state.
    earlier: u64,
    /// Until when some processors are kept for the system, in
    /// [`Kernel::ticks`]; see [`Kernel::reserve`].
    pub(crate) reserved_until: Option<u64>,
    pub(crate) next_id: u32,
    pub(crate) apcs_due: Vec<u32>,
    /// Whom to tell that the title ends; see [`crate::title`].
    pub(crate) notices: Vec<u32>,
    /// The date when the console was turned on, [`ON_BEFORE`] this kernel started.
    pub(crate) epoch: u64,
    pub(crate) call_return: u32,
    pub(crate) thread_exit: u32,
    pub title_process: u32,
    pub system_process: u32,
    /// The handle that programs have for the kernel.
    pub(crate) kernel_module: u32,
    /// What programs and the kernel had to say.
    pub log: Vec<(u64, String)>,
    /// Write every call to the log.
    pub trace: bool,
    calls: HashMap<u32, (&'static str, Call)>,
    variables: HashMap<u32, u32>,
    /// Functions that need not leave their processor, where they are, and what
    /// they are told.
    short: HashMap<u32, u32>,
    pub(crate) posted: u32,
    stubs: u32,
    /// Where the kernel's own data ends.
    data_end: u32,
    pub(crate) pool: Pool,
    pub(crate) devices: calls::Devices,
    pub(crate) errors: crate::unwind::Errors,
    stop: Option<String>,
}

// What is skipped is opened or made again by who starts the console, or is
// dealt with in [`Kernel::save_state`].
xe_state::state!(Kernel {
    memory, cpus, threads, ended, timers, objects, handles, names, modules, disc, discs, drives, plugs, packages, installed, pages, requests, fault,
    turns, reserved_until, next_id, apcs_due, notices, epoch, data_end, pool, devices, errors, stop, region, playing,
} skip {
    machine, update, system_paths, regions, earlier, call_return, thread_exit, title_process, system_process, kernel_module,
    log, trace, calls, variables, short, posted, stubs,
});

impl Kernel {
    /// Start with an empty console. `time` is the date in milliseconds since
    /// 1970.
    pub fn new(update: Update, time: u64) -> Result<Self, String> {
        let mut machine = Machine::new(Soc::new(Vec::new(), [0; 12]));
        machine.soc.strict = false;
        machine.soc.gpu.untested = true;
        machine.trace_len = 0;
        // Programs take the time from here, too.
        machine.cpus.iter_mut().for_each(|c| c.tb = ON_BEFORE);
        // It looks for these to change the real ones, which are not here.
        machine.stages = vec![(0, Stage::Hypervisor), (0, Stage::Kernel)];
        let mut k = Kernel {
            machine,
            memory: Memory::default(),
            system_paths: Kernel::system_paths(&update),
            update,
            cpus: Vec::new(),
            threads: BTreeMap::new(),
            ended: BTreeMap::new(),
            timers: BTreeMap::new(),
            objects: BTreeMap::new(),
            handles: BTreeMap::new(),
            names: BTreeMap::new(),
            modules: Vec::new(),
            disc: None,
            discs: 0,
            drives: Default::default(),
            plugs: Plugs::default(),
            packages: BTreeMap::new(),
            installed: BTreeMap::new(),
            pages: Pages::default(),
            requests: BTreeMap::new(),
            regions: vec![Region::default()],
            region: Region::default(),
            playing: false,
            fault: None,
            turns: 0,
            earlier: ON_BEFORE,
            reserved_until: None,
            next_id: 0,
            apcs_due: Vec::new(),
            notices: Vec::new(),
            epoch: UNIX_EPOCH + time * 10_000 - ON_BEFORE / TICKS_PER_UNIT,
            call_return: 0,
            thread_exit: 0,
            title_process: 0,
            system_process: 0,
            kernel_module: 0,
            log: Vec::new(),
            trace: false,
            calls: calls::all(),
            variables: HashMap::new(),
            short: HashMap::new(),
            posted: 0,
            stubs: 0,
            data_end: memory::KERNEL,
            pool: Pool::default(),
            devices: Default::default(),
            errors: Default::default(),
            stop: None,
        };
        k.tidy();
        k.stubs = k.data(8 * STUBS, PAGE);
        for i in 0..STUBS {
            // sc; blr
            k.words(k.stubs + 8 * i, &[0x4400_0002, 0x4E80_0020]);
        }
        (k.call_return, k.thread_exit) = (k.stub(RETURN), k.stub(THREAD_EXIT));
        (k.title_process, k.system_process) = (k.data(0x60, 8), k.data(0x60, 8));
        k.kernel_module = k.data(RECORD, 8);
        for &(ordinal, _, size) in calls::VARIABLES {
            let at = k.data(size, 8);
            k.variables.insert(ordinal, at);
        }
        let stubs = k.stubs;
        k.short = calls::place_short(&mut k, stubs);
        calls::set_variables(&mut k);
        let shared = memory::Area { start: SHARED, end: SHARED + memory::LARGE, page: memory::LARGE };
        k.memory.allocate(shared, memory::LARGE).ok_or("no memory")?;
        k.tidy();
        k.w32(ALLOWED.0, ALLOWED.1);
        k.set_region(k.region);
        k.start_cpus();
        k.start_interrupts();
        if !calls::start_decoder(&mut k) {
            return Err("no memory".into());
        }
        match k.fault {
            Some(at) => Err(format!("the kernel used {at:#x} before it was there")),
            None => Ok(k),
        }
    }

    /// Make it a console for this region. Programs remember what they read of
    /// that, so this comes before the first one starts.
    pub fn set_region(&mut self, region: Region) {
        self.set_regions(&[region]);
    }

    /// Make it one that starts every title. It is for the first of these until a
    /// disc or a title needs another. With only one it is like a real console.
    pub fn set_regions(&mut self, regions: &[Region]) {
        self.regions = regions.to_vec();
        self.enter_region(regions[0]);
    }

    /// Get ready for a title for the regions `allowed`: one of the system's own,
    /// or a game. False if it does not start on this console.
    pub(crate) fn fit_title(&mut self, allowed: u32, game: bool) -> bool {
        let free = self.regions.len() > 1;
        let goes_on = game && self.playing && self.region.starts(allowed);
        let starts = goes_on || self.regions.iter().any(|r| r.starts(allowed));
        if !starts && !free {
            return false;
        }
        self.playing = game;
        if !game {
            self.fit_disc();
        } else if !goes_on && let Some(&region) = self.regions.iter().find(|r| r.starts(allowed)) {
            self.enter_region(region);
        }
        true
    }

    /// Be for the region of the disc in the drive, so that the dashboard offers to
    /// install it. A game that runs keeps the region it was started with, and the
    /// first setup is not to be in the language of a disc.
    pub(crate) fn fit_disc(&mut self) {
        if self.playing || !self.is_set_up() {
            return;
        }
        let allowed = self.disc.as_ref().and_then(|d| d.regions).unwrap_or(u32::MAX);
        let region = *self.regions.iter().find(|r| r.starts(allowed)).unwrap_or(&self.regions[0]);
        if region != self.region {
            self.enter_region(region);
        }
    }

    fn enter_region(&mut self, region: Region) {
        self.region = region;
        // 16 bits, then nothing (observed).
        let variable = self.variable(calls::GAME_REGION);
        self.w32(variable, (region.games as u32) << 16);
        self.w16(REGION, region.games);
    }

    fn start_interrupts(&mut self) {
        for (t, c) in self.machine.cpus.iter_mut().enumerate() {
            c.sprs[spr::TSCR as usize] = tscr::WEXT | tscr::WDEC0 | tscr::WDEC1;
            self.machine.soc.iic.write(iic::BASE + ((t as u64) << 12) + 8, 0);
        }
        self.route(CLOCK_IRQ, 0, iic::prio::CLOCK);
        self.device_write(phys::CLOCK_CTRL, 1);
    }

    /// Send a device's interrupts to a processor.
    pub fn route(&mut self, irq: u64, cpu: usize, priority: u8) {
        self.device_write(phys::IRQ_ROUTE + 4 * irq, 0x0080_0000 | 0x100 << cpu | priority as u32 >> 2);
    }

    /// Write a register of the southbridge, which are little-endian.
    pub fn device_write(&mut self, at: u64, value: u32) {
        let _ = self.machine.soc.write(at, &value.to_le_bytes());
    }

    /// Memory for the kernel's own data, which is never given back.
    pub(crate) fn data(&mut self, size: u32, align: u32) -> u32 {
        let at = self.data_end.next_multiple_of(align);
        self.data_end = at + size;
        assert!(self.data_end <= memory::KERNEL_END, "the kernel's data has outgrown its place");
        at
    }

    fn stub(&self, i: u32) -> u32 {
        self.stubs + 8 * i
    }

    /// Where the thread for sound starts.
    pub(crate) fn sound_thread(&self) -> u32 {
        self.stub(SOUND)
    }

    /// The address of what a program imports from the kernel.
    pub fn export(&self, ordinal: u32, function: bool) -> u32 {
        if function {
            let ordinal = ordinal % FUNCTIONS;
            self.short.get(&ordinal).copied().unwrap_or(self.stub(ordinal))
        } else {
            self.variables.get(&ordinal).copied().unwrap_or(NO_VARIABLES + ordinal * 0x1000)
        }
    }

    /// The address of a variable that is there.
    pub fn variable(&self, ordinal: u32) -> u32 {
        self.variables[&ordinal]
    }

    pub fn is_variable(&self, ordinal: u32) -> bool {
        self.variables.contains_key(&ordinal)
    }

    /// Whether a function with this number is written.
    pub fn knows(&self, ordinal: u32) -> bool {
        self.calls.contains_key(&ordinal) || self.short.contains_key(&ordinal)
    }

    pub fn save_file(&mut self, path: &Path) -> io::Result<()> {
        state_file::save(path, Kind::Update, |w| self.save_state(w))
    }

    /// Go on from a saved state. After an error the console is part old and
    /// part new, so it must not be run.
    pub fn load_file(&mut self, path: &Path) -> io::Result<()> {
        state_file::load(path, Kind::Update, |r| self.load_state(r))
    }

    pub(crate) fn save_state(&mut self, w: &mut dyn io::Write) -> io::Result<()> {
        self.settle_files().map_err(|e| io::Error::other(format!("the hard drive cannot be written to ({e:#x})")))?;
        self.machine.settle();
        self.update.version.save(w)?;
        self.update.sizes().save(w)?;
        self.regions.save(w)?;
        self.update.own_fonts.save(w)?;
        self.layout()?.save(w)?;
        self.ticks().save(w)?;
        self.disc_date().save(w)?;
        State::save(self, w)?;
        self.machine.save(w)
    }

    pub(crate) fn load_state(&mut self, r: &mut dyn io::Read) -> io::Result<()> {
        let version: u32 = xe_state::read(r)?;
        let number = |v: u32| v >> 8 & 0xFFFF;
        let (its, ours) = (number(version), number(self.update.version));
        if version != self.update.version {
            return Err(bad(&format!("made with the system update {its}, and this one is {ours}")));
        }
        if xe_state::read::<Vec<(String, u64)>>(r)? != self.update.sizes() {
            let then = "Use the same as then: the whole update, or only its package";
            return Err(bad(&format!("made with other files of the system update {ours}. {then}")));
        }
        if xe_state::read::<Vec<Region>>(r)? != self.regions {
            return Err(bad("made with a console for another region"));
        }
        // Programs keep a font open and read letters when they need them.
        if !fonts::go_back(&mut self.update, xe_state::read(r)?) {
            return Err(bad("made with the letters of a NAND dump. Put the dump back to load it"));
        }
        if xe_state::read::<Vec<u8>>(r)? != self.layout()? {
            return Err(bad("made by another version"));
        }
        let ticks: u64 = xe_state::read(r)?;
        let disc_date: Option<u64> = xe_state::read(r)?;
        State::load(self, r)?;
        self.machine.resume(r)?;
        if self.disc_date() != disc_date {
            return Err(bad("made with another disc"));
        }
        self.earlier = ticks.wrapping_sub(self.machine.ticks);
        // States of version 0.1.0 can be without it.
        calls::start_decoder(self);
        // Those that were kept last can be from after the state.
        self.devices.unkept = true;
        if self.reopen_files() { Ok(()) } else { Err(bad("the hard drive has other volumes now")) }
    }

    /// Where programs find what they use of this kernel. They remember that, so
    /// a state only fits a kernel that has it in the same places.
    fn layout(&self) -> io::Result<Vec<u8>> {
        let mut all = Vec::new();
        self.variables.save(&mut all)?;
        self.short.save(&mut all)?;
        let own = [self.call_return, self.thread_exit, self.title_process, self.system_process, self.kernel_module];
        own.save(&mut all)?;
        [self.posted, self.stubs].save(&mut all)?;
        Ok(all)
    }

    /// Ticks since the console was turned on, over all runs.
    pub(crate) fn ticks(&self) -> u64 {
        self.earlier.wrapping_add(self.machine.ticks)
    }

    /// The same in units of 100 ns.
    pub fn now(&self) -> u64 {
        self.ticks() / TICKS_PER_UNIT
    }

    /// The date in the same units since 1601.
    pub fn date(&self) -> u64 {
        self.epoch + self.now()
    }

    /// Update the times that programs read without a call.
    pub(crate) fn show_time(&mut self) {
        let (at, now) = (self.variable(calls::TIME_STAMPS), self.now());
        self.w64(at, now);
        self.w64(at + 8, self.epoch + now);
        self.w32(at + 0x10, (now / 10_000) as u32);
    }

    pub fn note(&mut self, text: String) {
        self.log.push((self.machine.icount, text));
    }

    /// Stop the machine when the current call is done.
    pub fn halt_with(&mut self, why: String) {
        self.stop.get_or_insert(why);
    }

    /// Run at most `max` instructions, or as long as one processor takes for
    /// them if nothing has much to do, and not past [`Machine::until`].
    pub fn run(&mut self, max: u64, breakpoints: &[u64]) -> Stop {
        let stops = [&vector::ALL, breakpoints].concat();
        let end = self.machine.icount.saturating_add(max);
        let until = self.machine.until;
        self.machine.until = until.min(self.machine.ticks.saturating_add(max.div_ceil(INSNS_PER_TICK)));
        self.notice_drives();
        self.end_reservations();
        self.schedule();
        self.show_pending();
        let mut stop = Stop::Limit;
        while self.machine.icount < end && self.machine.ticks < self.machine.until {
            stop = self.machine.run(end - self.machine.icount, &stops);
            match stop {
                Stop::Breakpoint(v) if vector::ALL.contains(&v) => {
                    stop = Stop::Limit;
                    if let Err(what) = self.trap(v) {
                        stop = Stop::Halt(Halt::Unsupported { pc: self.machine.cpu().pc, what });
                        break;
                    }
                }
                _ => break,
            }
        }
        self.machine.until = until;
        self.remember_drives();
        stop
    }

    /// What programs looked at since a `lwarx` may change now.
    fn end_reservations(&mut self) {
        self.machine.cpus.iter_mut().for_each(|c| c.reservation = None);
    }

    /// A processor has come to one of its interrupt vectors.
    fn trap(&mut self, v: u64) -> Result<(), String> {
        self.end_reservations();
        let here = self.here();
        let c = self.machine.cpu_mut();
        let (pc, reason) = (c.sprs[spr::SRR0 as usize], c.sprs[spr::SRR1 as usize]);
        (c.pc, c.msr) = (pc, reason & !REASONS);
        match v {
            vector::CALL => self.called(pc)?,
            vector::DATA if c.sprs[spr::DSISR as usize] & UNKNOWN_ADDRESS != 0 => {
                const WRITE: u64 = 0x0200_0000;
                let (ea, write) = (c.sprs[spr::DAR as usize] as u32, c.sprs[spr::DSISR as usize] & WRITE != 0);
                match self.map(ea) {
                    Ok(()) => return Ok(()),
                    Err(what) => self.lost_address(ea, write, what)?,
                }
            }
            vector::FETCH if reason & UNKNOWN_ADDRESS != 0 => match self.map(pc as u32) {
                Ok(()) => return Ok(()),
                Err(what) => self.lost_address(pc as u32, false, what)?,
            },
            vector::EXTERNAL => self.interrupted(),
            vector::RESET => {
                // Only a processor that has nothing to do is woken like this.
                c.running = false;
                c.irq &= !irq::DECREMENTER;
                self.interrupted();
                self.end_reserve();
            }
            vector::DECREMENTER => self.end_reserve(),
            vector::PROGRAM if reason & TRAP != 0 && self.debug_trap(pc as u32) => {}
            _ => {
                let what = format!("the processor cannot go on (vector {v:#x}, reason {reason:#x})");
                if v != vector::PROGRAM || !self.bad_instruction(pc as u32, reason & TRAP != 0, reason & ILLEGAL != 0, &what) {
                    return Err(format!("{what}\n{}", self.whereabouts()));
                }
            }
        }
        self.schedule();
        self.deliver_apcs();
        self.show_pending();
        self.tidy();
        // Let go of a processor that has nothing to do.
        let c = &self.machine.cpus[here];
        if v == vector::RESET && !c.running {
            self.machine.soc.iic.dirty = true;
        }
        match self.stop.take() {
            Some(why) => Err(format!("{why}\n{}", self.whereabouts())),
            None => Ok(()),
        }
    }

    /// Programs trap to tell a debugger something, and go on if there is none.
    /// The numbers are described by the Xenia project (`ppc_emit_control.cc`).
    fn debug_trap(&mut self, pc: u32) -> bool {
        /// `twi 31, r0, n`
        const ALWAYS: u32 = 0x0FE0_0000;
        const PRINT: [u32; 2] = [20, 26];
        let what = self.r32(pc).wrapping_sub(ALWAYS);
        if !PRINT.contains(&what) {
            return false;
        }
        let (text, size) = (self.machine.cpu().gpr[3] as u32, self.machine.cpu().gpr[4] as u16);
        let text = self.bytes(text, size as usize);
        self.fault = None;
        self.note(format!("a program says: {}", latin(&text).trim_end()));
        self.machine.cpu_mut().pc += 4;
        true
    }

    /// Tell a processor what is at an address.
    fn map(&mut self, ea: u32) -> Result<(), String> {
        let Some((start, size, pa)) = self.memory.page_of(ea) else {
            let what = match ea.checked_sub(NO_VARIABLES).filter(|&o| o < 0x40_0000) {
                Some(o) => format!("the kernel variable {:#x} is not written yet", o / 0x1000),
                None => format!("nothing is at address {ea:#x}"),
            };
            return Err(format!("{what}\n{}", self.whereabouts()));
        };
        let c = self.machine.cpu_mut();
        if c.tlb.len() >= MOST_PAGES {
            c.tlb.clear();
            c.mmu_changed();
        }
        c.tlb.push(TlbEntry::window(start as u64, size as u64, pa));
        Ok(())
    }

    fn called(&mut self, pc: u64) -> Result<(), String> {
        let from = (pc as u32).wrapping_sub(4).wrapping_sub(self.stubs);
        if !from.is_multiple_of(8) || from / 8 >= STUBS {
            return Err(format!("a system call from a program\n{}", self.whereabouts()));
        }
        let c = self.machine.cpu_mut();
        c.pc = c.lr & 0xFFFF_FFFC;
        match from / 8 {
            RETURN => self.returned(),
            THREAD_EXIT => {
                let code = self.machine.cpu().gpr[3] as u32;
                self.end_thread(code);
            }
            SOUND => {
                self.machine.cpu_mut().pc = self.sound_thread() as u64;
                calls::sound_turn(self);
            }
            ordinal => self.serve(ordinal)?,
        }
        Ok(())
    }

    /// Do what a function of the kernel does.
    fn serve(&mut self, ordinal: u32) -> Result<(), String> {
        let here = self.here();
        let long: [u64; 8] = self.machine.cpu().gpr[3..11].try_into().unwrap();
        let args = Args { long, words: long.map(|v| v as u32) };
        let Some(&(name, call)) = self.calls.get(&ordinal) else {
            return Err(format!(
                "the kernel function {ordinal:#x} is not written yet; arguments {:x?}\n{}",
                args.words,
                self.whereabouts()
            ));
        };
        if self.trace {
            let id = self.me().id;
            let lr = self.machine.cpu().lr as u32;
            self.note(format!("t{here} th{id:x} lr{lr:08x} {name}({:x?})", args.words));
        }
        let depth = self.depth();
        let out = call(self, &args);
        if let Some(at) = self.fault.take() {
            return Err(format!(
                "{name} was to use address {at:#x}, where nothing is; arguments {:x?}\n{}",
                args.words,
                self.whereabouts()
            ));
        }
        match out {
            Out::Value(v) => self.set_result(here, depth, v),
            Out::Nothing => {}
            Out::Stop(why) => return Err(format!("{name}: {why}; arguments {:x?}\n{}", args.words, self.whereabouts())),
        }
        Ok(())
    }

    /// Arguments after the eighth are on the stack.
    pub fn stack_arg(&mut self, i: u32) -> u32 {
        let sp = self.machine.cpu().gpr[1] as u32;
        self.r32(sp + 0x54 + 8 * (i - 8))
    }

    /// Handle the interrupts that a processor has.
    fn interrupted(&mut self) {
        let here = self.here();
        let base = iic::BASE + ((here as u64) << 12);
        loop {
            let p = self.machine.soc.iic.read(base + 0x50) as u8;
            if p == iic::prio::NONE {
                return;
            }
            match p {
                iic::prio::CLOCK => {
                    self.tick();
                    calls::input_turn(self);
                    calls::controller_turn(self);
                    self.storage_turn();
                }
                // Another processor's program has interrupts on again.
                iic::prio::IPI1 => {}
                _ => calls::device_interrupt(self, p),
            }
            self.machine.soc.iic.write(base + 0x60, 0);
        }
    }

    /// The name of the program an address belongs to, and how far in.
    pub fn place(&self, at: u32) -> String {
        match self.modules.iter().find(|m| (m.base..m.base + m.size).contains(&at)) {
            Some(m) => format!("{}+{:x}", m.name, at - m.base),
            None => format!("{at:x}"),
        }
    }

    /// Where the current program is, for a report.
    fn whereabouts(&mut self) -> String {
        let id = self.me().id;
        let c = self.machine.cpu();
        let (pc, lr, mut sp) = (c.pc as u32, c.lr as u32, c.gpr[1] as u32);
        let mut out = format!("cpu {} thread {id:x} at {} ({pc:x}) from {} ({lr:x})", self.here(), self.place(pc), self.place(lr));
        let was = self.fault;
        for _ in 0..12 {
            sp = self.r32(sp);
            let from = self.r32(sp.wrapping_sub(8));
            if self.fault != was || from == 0 {
                break;
            }
            out += &format!(" < {}", self.place(from));
        }
        self.fault = was;
        out + "\n" + &self.machine.cpu().reg_summary()
    }
}

/// The kernel's pool: small pieces of memory by size, larger ones in pages.
#[derive(Default)]
pub struct Pool {
    free: HashMap<u32, Vec<u32>>,
    pub sizes: HashMap<u32, u32>,
    /// The pieces that programs asked for on behalf of the system.
    pub systems: BTreeSet<u32>,
}

xe_state::state!(Pool { free, sizes, systems });

/// Pieces are a multiple of this, and more than `LARGEST` gets own pages.
const PIECE: u32 = 0x20;
const LARGEST: u32 = 0x800;

impl Kernel {
    /// Memory from the pool, all 0.
    pub fn pool(&mut self, size: u32) -> Option<u32> {
        let size = size.max(1).checked_next_multiple_of(PIECE)?;
        if size > LARGEST {
            let at = self.memory.allocate(memory::SYSTEM_SMALL, size)?;
            self.tidy();
            self.pool.sizes.insert(at, size);
            return Some(at);
        }
        if self.pool.free.get(&size).is_none_or(Vec::is_empty) {
            let page = self.memory.allocate(memory::SYSTEM_SMALL, memory::LARGE)?;
            self.tidy();
            self.pool.free.insert(size, (0..memory::LARGE / size).rev().map(|i| page + i * size).collect());
        }
        let at = self.pool.free.get_mut(&size)?.pop()?;
        self.pool.sizes.insert(at, size);
        self.fill(at, size, 0);
        Some(at)
    }

    /// Give memory back to the pool. False if it is not from there.
    pub fn free(&mut self, at: u32) -> bool {
        let Some(size) = self.pool.sizes.remove(&at) else { return false };
        self.pool.systems.remove(&at);
        if size > LARGEST {
            self.memory.release(at);
        } else {
            self.pool.free.entry(size).or_default().push(at);
        }
        true
    }
}
