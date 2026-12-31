//! A console that is ready to run, whichever kernel it has.

use std::io;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};

use xe_kernel::{kernel::Kernel, update::Update};
use xe_machine::{Machine, Stop};

use crate::flash::Kept;

pub enum Console {
    /// Starts from a NAND dump and runs the kernel in it.
    Nand(Box<Dumped>),
    /// Starts from a system update, with our own kernel.
    Update(Box<Updated>),
}

pub struct Dumped {
    machine: Machine,
    kept: Kept,
    /// The console has changed its flash since that was last saved.
    unsaved: bool,
}

impl Dumped {
    pub(crate) fn new(machine: Machine, kept: Kept) -> Dumped {
        Dumped { machine, kept, unsaved: false }
    }

    fn run(&mut self, max: u64, breakpoints: &[u64]) -> Stop {
        let stop = self.machine.run(max, breakpoints);
        let changed = std::mem::take(&mut self.machine.soc.nand_changed);
        self.unsaved |= changed;
        // A record takes the console a few writes.
        if self.unsaved && (!changed || matches!(stop, Stop::Power(_))) {
            self.save();
        }
        stop
    }

    fn save(&mut self) {
        self.unsaved = false;
        if let Err(e) = self.kept.save(&self.machine.soc) {
            eprintln!("the console's settings are not kept: {e}");
        }
    }
}

impl Drop for Dumped {
    fn drop(&mut self) {
        if self.unsaved || self.machine.soc.nand_changed {
            self.save();
        }
    }
}

pub struct Updated {
    kernel: Kernel,
    /// Where the console's settings are kept.
    settings: Option<PathBuf>,
    started: bool,
}

impl Updated {
    /// `settings` is where the console's settings are kept, if they are to
    /// last.
    pub(crate) fn new(update: &Path, time: u64, game_key: Option<[u8; 16]>) -> Result<Updated, String> {
        let mut kernel = Kernel::new(Update::open(update)?, time)?;
        kernel.game_key = game_key;
        Ok(Updated { kernel, settings: None, started: false })
    }

    /// Start with the settings in a file, if there is one, and `keep` those
    /// that change there.
    pub(crate) fn use_settings(&mut self, file: &Path, keep: bool) -> Result<(), String> {
        match std::fs::read(file) {
            Ok(kept) => self.kernel.use_settings(&kept),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("{}: {e}", file.display())),
        }
        self.settings = keep.then(|| file.to_owned());
        Ok(())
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
            && let whole = file.with_extension("new")
            && let Err(e) = std::fs::write(&whole, new).and_then(|()| std::fs::rename(&whole, file))
        {
            self.kernel.note(format!("{}: {e}", file.display()));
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

    pub fn save_file(&mut self, path: &Path) -> io::Result<()> {
        match self {
            Console::Nand(d) => d.machine.save_file(path),
            Console::Update(u) => u.kernel.save_file(path),
        }
    }

    /// As [`Machine::load_file`].
    pub fn load_file(&mut self, path: &Path) -> io::Result<()> {
        match self {
            Console::Nand(d) => d.machine.load_file(path),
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
