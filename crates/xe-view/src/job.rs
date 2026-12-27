//! Work that takes too long for a frame, and the system's file dialogs.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use eframe::egui::Context;
use rfd::AsyncFileDialog;

pub struct Job<T>(Receiver<T>);

impl<T: Send + 'static> Job<T> {
    pub fn new(ctx: &Context, work: impl FnOnce() -> T + Send + 'static) -> Self {
        let (tx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
        Job(rx)
    }

    /// The result, once. The job is over when this is `Some`, with nothing in it
    /// if the work broke down.
    pub fn poll(&self) -> Option<Option<T>> {
        match self.0.try_recv() {
            Ok(t) => Some(Some(t)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(None),
        }
    }

    pub fn wait(self) -> Option<T> {
        self.0.recv().ok()
    }
}

/// Take a finished job's result out of its slot.
pub fn take<T: Send + 'static>(slot: &mut Option<Job<T>>) -> Option<T> {
    let done = slot.as_ref()?.poll()?;
    *slot = None;
    done
}

pub type Picked = Job<Option<PathBuf>>;

pub fn pick_file(ctx: &Context, frame: &eframe::Frame, title: &str, (name, endings): (&str, &[&str])) -> Picked {
    // The dialog is made on the window's thread, as macOS wants, and waited for
    // on another.
    let picked = AsyncFileDialog::new().set_parent(frame).set_title(title).add_filter(name, endings).pick_file();
    Job::new(ctx, move || pollster::block_on(picked).map(|f| f.path().to_path_buf()))
}
