//! Work that takes too long for a frame, and the system's file dialogs.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

use eframe::egui::Context;
use rfd::{AsyncFileDialog, FileHandle};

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
}

/// Take a finished job's result out of its slot.
pub fn take<T: Send + 'static>(slot: &mut Option<Job<T>>) -> Option<T> {
    let done = slot.as_ref()?.poll()?;
    *slot = None;
    done
}

pub type Picked = Job<Vec<PathBuf>>;

fn paths(all: Option<Vec<FileHandle>>) -> Vec<PathBuf> {
    all.unwrap_or_default().iter().map(|f| f.path().to_path_buf()).collect()
}

// The dialogs are made on the window's thread, as macOS wants, and waited for
// on another.

pub fn pick_folder(ctx: &Context, frame: &eframe::Frame, title: &str) -> Picked {
    let picked = AsyncFileDialog::new().set_parent(frame).set_title(title).pick_folder();
    Job::new(ctx, move || paths(pollster::block_on(picked).map(|f| vec![f])))
}

pub fn pick_files(ctx: &Context, frame: &eframe::Frame, title: &str, kinds: &[(&str, &[&str])]) -> Picked {
    let mut dialog = AsyncFileDialog::new().set_parent(frame).set_title(title);
    for (name, endings) in kinds {
        dialog = dialog.add_filter(*name, endings);
    }
    let picked = dialog.pick_files();
    Job::new(ctx, move || paths(pollster::block_on(picked)))
}

pub fn save_as(ctx: &Context, frame: &eframe::Frame, title: &str, name: &str) -> Picked {
    let picked = AsyncFileDialog::new().set_parent(frame).set_title(title).set_file_name(name).save_file();
    Job::new(ctx, move || paths(pollster::block_on(picked).map(|f| vec![f])))
}
