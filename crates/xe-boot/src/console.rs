//! A console that is ready to run, whichever kernel it has.

use std::io;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};

use xe_kernel::{kernel::Kernel, settings::Settings, update::Update};
use xe_machine::{Machine, Stop, fuses};

use crate::flash::Kept;
use crate::options::StartDisc;
use crate::region::Region;
use crate::swap_in;

pub enum Console {
    /// Starts from a NAND dump and runs the kernel in it.
    Nand(Box<Dumped>),
    /// Starts from a system update, with our own kernel.
    Update(Box<Updated>),
}

pub struct Dumped {
    machine: Machine,
    kept: Kept,
    /// How many pages of its flash the console has changed that are not saved yet,
    /// and when it last did, in ticks of its time base.
    changed: (usize, u64),
}

const SECOND: u64 = 50_000_000;
/// So many pages at once are a system update. A console with half of one does not
/// start, so it is only saved when the console restarts, as it does after each part
/// of one, or has long been done. Kernels 13604 and 16202 write 17559 in parts of 1632
/// to 12644 pages with no gap over a quarter of a second. A start between two parts
/// writes 224 and settings take 32 (observed).
const UPDATE: usize = 512;

impl Dumped {
    pub(crate) fn new(machine: Machine, kept: Kept) -> Dumped {
        Dumped { machine, kept, changed: (0, 0) }
    }

    fn run(&mut self, max: u64, breakpoints: &[u64]) -> Stop {
        let stop = self.machine.run(max, breakpoints);
        let (now, pages) = (self.machine.cpus[0].tb, self.machine.soc.nand_changed.len());
        if pages != self.changed.0 {
            self.changed = (pages, now);
        }
        let quiet = if pages < UPDATE { SECOND } else { 10 * SECOND };
        // It is off, too, if `stop` is that it has run for long enough.
        let off = self.machine.soc.smc.power().is_some();
        if pages != 0 && (now.abs_diff(self.changed.1) > quiet || off) {
            self.save();
        }
        stop
    }

    fn save(&mut self) {
        self.machine.soc.nand_changed.clear();
        self.changed.0 = 0;
        if let Err(e) = self.kept.save(&self.machine.soc) {
            eprintln!("what the console has changed is not kept: {e}");
        }
    }

    fn leave(&mut self) {
        let soc = &mut self.machine.soc;
        if !soc.nand_changed.is_empty() && self.kept.only_settings(soc) {
            self.save();
        }
    }

    fn load_file(&mut self, path: &Path) -> io::Result<()> {
        let key = |m: &Machine| fuses::cpu_key(&m.soc.fuses);
        let ours = key(&self.machine);
        self.machine.load_file(path)?;
        // Its flash is then of no use to the console in the dump.
        if key(&self.machine) != ours {
            self.kept.stop();
        }
        Ok(())
    }
}

impl Drop for Dumped {
    fn drop(&mut self) {
        self.leave();
    }
}

pub struct Updated {
    kernel: Kernel,
    /// Where the console's settings are kept.
    settings: Option<PathBuf>,
    started: bool,
}

impl Updated {
    pub(crate) fn new(update: Update, time: u64, region: Region) -> Result<Updated, String> {
        let mut kernel = Kernel::new(update, time)?;
        kernel.set_regions(&region.settings());
        Ok(Updated { kernel, settings: None, started: false })
    }

    /// Start with these settings, and with the disc if `start_disc`. What changes is kept
    /// in the file, if there is one.
    pub(crate) fn use_settings(&mut self, mut settings: Settings, start_disc: bool, file: Option<&Path>) {
        let start = start_disc.then(|| StartDisc::in_update(&mut settings)).flatten();
        self.kernel.machine.soc.chosen_start = start.map(|s| s.chosen);
        self.kernel.use_settings(settings);
        self.settings = file.map(Into::into);
    }

    fn run(&mut self, max: u64, breakpoints: &[u64]) -> Stop {
        // Not before: it looks at once whether there is a hard drive.
        if !std::mem::replace(&mut self.started, true)
            && let Err(what) = self.kernel.start_system()
        {
            return Stop::Halt(xe_cpu::Halt::Unsupported { pc: 0, what });
        }
        let stop = self.kernel.run(max, breakpoints);
        if let Some(file) = &self.settings
            && let Some(new) = self.kernel.new_settings()
        {
            let new = match self.kernel.machine.soc.chosen_start {
                Some(chosen) => StartDisc { chosen }.of_update(new),
                None => new,
            };
            if let Err(e) = swap_in(file, &new) {
                self.kernel.note(e);
            }
        }
        stop
    }
}

impl Console {
    /// As [`Machine::run`].
    pub fn run(&mut self, max: u64, breakpoints: &[u64]) -> Stop {
        match self {
            Console::Nand(d) => d.run(max, breakpoints),
            Console::Update(u) => u.run(max, breakpoints),
        }
    }

    /// Keep what the console has just changed, before another one is made from the same
    /// files. It is not to run after this.
    pub fn leave(&mut self) {
        if let Console::Nand(d) = self {
            d.leave();
        }
    }

    pub fn save_file(&mut self, path: &Path) -> io::Result<()> {
        match self {
            Console::Nand(d) => d.machine.save_file(path),
            Console::Update(u) => u.kernel.save_file(path),
        }
    }

    /// As [`Machine::load_file`].
    pub fn load_file(&mut self, path: &Path) -> io::Result<()> {
        match self {
            Console::Nand(d) => d.load_file(path),
            Console::Update(u) => {
                u.kernel.load_file(path)?;
                u.started = !u.kernel.modules.is_empty();
                Ok(())
            }
        }
    }

    /// What our own kernel and the programs on it had to say, and when.
    pub fn said(&self) -> &[(u64, String)] {
        match self {
            Console::Nand(_) => &[],
            Console::Update(u) => &u.kernel.log,
        }
    }
}

impl Deref for Console {
    type Target = Machine;
    fn deref(&self) -> &Machine {
        match self {
            Console::Nand(d) => &d.machine,
            Console::Update(u) => &u.kernel.machine,
        }
    }
}

impl DerefMut for Console {
    fn deref_mut(&mut self) -> &mut Machine {
        match self {
            Console::Nand(d) => &mut d.machine,
            Console::Update(u) => &mut u.kernel.machine,
        }
    }
}
