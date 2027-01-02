//! Files of the host behind the console's drives, read beside the console.
//!
//! A read can take the host a long time: a hard disk has to move its head, or
//! even to start turning. All of the console would stand still meanwhile, with
//! its sound, so a [`Reader`] does it on a thread of its own, and the drive is
//! busy for longer instead.

use std::fs::File;
use std::io::{ErrorKind, Result};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use xe_probe::Track;

pub type Work = Box<dyn FnOnce() -> std::result::Result<Vec<u8>, String> + Send>;

/// Fill `out` from `at` on. Unlike a seek and a read it can go on beside others.
pub fn read_at(file: &File, mut at: u64, mut out: &mut [u8]) -> Result<()> {
    while !out.is_empty() {
        #[cfg(windows)]
        let n = std::os::windows::fs::FileExt::seek_read(file, out, at);
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::read_at(file, out, at);
        match n {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                at += n as u64;
                out = &mut out[n..];
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Write all of `data` from `at` on. On Windows a read beside it moves the
/// place where a plain write would go.
pub fn write_at(file: &File, mut at: u64, mut data: &[u8]) -> Result<()> {
    while !data.is_empty() {
        #[cfg(windows)]
        let n = std::os::windows::fs::FileExt::seek_write(file, data, at);
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::write_at(file, data, at);
        match n {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(n) => {
                at += n as u64;
                data = &data[n..];
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub struct Done {
    pub data: std::result::Result<Vec<u8>, String>,
    pub took: Duration,
}

/// Something a [`Reader`] is at. It is done anyway if this is dropped.
pub struct Coming(Receiver<Done>);

impl Coming {
    pub fn take(&self, wait: bool) -> Option<Done> {
        let lost = || Done { data: Err("the thread that reads has stopped".into()), took: Duration::ZERO };
        if wait {
            return Some(self.0.recv().unwrap_or_else(|_| lost()));
        }
        match self.0.try_recv() {
            Ok(done) => Some(done),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(lost()),
        }
    }
}

type Job = (Work, Sender<Done>);

/// A thread that does one thing after the other for a drive, from the first on.
pub struct Reader {
    track: Track,
    thread: Option<(Sender<Job>, JoinHandle<()>)>,
}

impl Reader {
    pub fn new(track: Track) -> Self {
        Reader { track, thread: None }
    }

    pub fn start(&mut self, work: Work) -> Coming {
        let (done, coming) = channel();
        let track = self.track;
        let (jobs, _) = self.thread.get_or_insert_with(|| {
            let (jobs, theirs) = channel::<Job>();
            let run = move || {
                for (work, done) in theirs {
                    let began = Instant::now();
                    let data = work();
                    let ended = Instant::now();
                    xe_probe::record(track, "Reads or flushes", began, ended);
                    let _ = done.send(Done { data, took: ended - began });
                }
            };
            (jobs, std::thread::Builder::new().name("drive".into()).spawn(run).expect("a thread to read on"))
        });
        // If it has stopped, `coming` says so.
        let _ = jobs.send((work, done));
        Coming(coming)
    }
}

impl Drop for Reader {
    /// Whoever takes the drive's file next must not find it in use.
    fn drop(&mut self) {
        if let Some((jobs, thread)) = self.thread.take() {
            drop(jobs);
            let _ = thread.join();
        }
    }
}
