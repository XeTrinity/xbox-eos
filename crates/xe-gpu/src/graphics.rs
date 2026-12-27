//! The renderer the machine uses: the software one, or the host's graphics
//! card with the software one standing by.

use std::io::{Read, Result, Write};
use std::path::Path;

use crate::draw::{Indices, Renderer};
use crate::host::{Card, Claims, Host, Pages};
use crate::scanout::Front;
use crate::trace::Trace;

#[derive(Default)]
pub struct Graphics {
    soft: Renderer,
    host: Option<Box<Host>>,
    /// EDRAM is on the card, and what was drawn last is only there.
    on_host: bool,
    /// Draw in software for now although there is a card. The kernel's
    /// EDRAM test wants the exact pixels of the real chip.
    pub exact: bool,
    /// Records draws when set.
    pub trace: Option<Box<Trace>>,
    notes: Vec<String>,
}

impl std::fmt::Debug for Graphics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Graphics({})", self.name())
    }
}

impl Graphics {
    /// Draw with a graphics card from now on.
    pub fn use_card(&mut self, card: Card) {
        self.host = Some(Box::new(Host::new(card)));
        self.on_host = false;
    }

    /// Keep what the card has to be prepared for in a folder, so that the next
    /// run can do it before it is needed.
    pub fn remember(&mut self, dir: Option<&Path>) {
        if let Some(h) = &mut self.host {
            h.cache = dir.map(Path::to_path_buf);
        }
    }

    /// Whether to leave objects out of the picture until the card's driver
    /// has built their shaders, instead of holding everything up.
    pub fn hasty(&mut self, on: bool) {
        if let Some(h) = &mut self.host {
            h.hasty = on;
        }
    }

    pub fn name(&self) -> &str {
        self.host.as_ref().map_or("software", |h| h.name())
    }

    pub fn card(&self) -> Option<&Card> {
        self.host.as_ref().map(|h| h.card())
    }

    /// Everything that is not implemented and was asked for, each once.
    pub fn notes(&self) -> impl Iterator<Item = &String> {
        self.soft.notes.iter().chain(self.host.iter().flat_map(|h| &h.notes)).chain(&self.notes)
    }

    /// Hash of the pixels resolves read, in software only.
    pub fn hash(&mut self) -> &mut u64 {
        &mut self.soft.hash
    }

    fn enter_software(&mut self, ram: &mut [u8]) {
        if let Some(h) = self.host.as_mut().filter(|_| self.on_host) {
            h.settle(ram);
            h.collect_all(ram);
            h.save_edram(&self.soft.edram);
            *self.soft.passed.get_mut() = h.passed();
            self.soft.memory_changed(ram);
            self.on_host = false;
        }
    }

    fn enter_card(&mut self, ram: &[u8]) {
        if let Some(h) = self.host.as_mut().filter(|_| !self.on_host) {
            self.soft.flush(ram);
            h.forget_memory();
            h.load_edram(&self.soft.edram);
            h.count_from(*self.soft.passed.get_mut());
            self.on_host = true;
        }
    }

    pub fn draw(&mut self, regs: &[u32], code: &[Vec<u32>; 2], prim: u32, indices: Indices, ram: &mut [u8]) {
        if let Some(mut t) = self.trace.take() {
            if t.is_empty() {
                self.sync(ram);
                t.start(ram, &self.soft.edram);
            }
            if let Some(h) = &mut self.host {
                // It records whole pages.
                h.settle_parts(ram);
            }
            t.draw(regs, code, prim, &indices, ram);
            self.trace = Some(t);
        }
        if self.host.is_none() || self.exact {
            if let Some(h) = &mut self.host {
                h.prepare();
            }
            self.enter_software(ram);
            self.soft.draw(regs, code, prim, indices, ram);
            if let Some(t) = &mut self.trace {
                t.drawn(regs, code, &self.soft.stored, ram);
            }
            return;
        }
        self.enter_card(ram);
        if self.host.as_mut().unwrap().draw(regs, code, prim, &indices, ram).is_err() {
            let note = "drawn in software: the host's blending or stencil test cannot do it";
            if !self.notes.iter().any(|n| n == note) {
                self.notes.push(note.into());
            }
            self.enter_software(ram);
            self.soft.draw(regs, code, prim, indices, ram);
            // CPU threads may be about to run, as they do beside the card.
            self.soft.flush(ram);
        }
    }

    /// Write how many samples have passed the depth and stencil tests. The
    /// eight counts are little endian: total, failed depth, passed and failed
    /// stencil, each for both halves of EDRAM. Only the number that passed is
    /// known, and goes in the first half.
    pub fn report_passed(&mut self, at: usize, ram: &mut [u8]) {
        if at + 32 > ram.len() {
            return;
        }
        if let Some(h) = &mut self.host {
            h.start_counting();
            if self.on_host {
                h.report_passed(at, ram);
                return;
            }
        }
        self.soft.memory_changed(ram);
        self.before_write(at, 32, ram);
        ram[at..at + 32].fill(0);
        ram[at + 16..at + 20].copy_from_slice(&self.soft.passed.get_mut().to_le_bytes());
    }

    /// Memory is about to change, or has changed since the last flush.
    pub fn memory_changed(&mut self, ram: &[u8]) {
        if !self.on_host {
            self.soft.memory_changed(ram);
        }
    }

    /// Get going on everything drawn so far.
    pub fn flush(&mut self, ram: &[u8]) {
        match &mut self.host {
            Some(h) if self.on_host => h.submit(),
            _ => self.soft.flush(ram),
        }
    }

    /// Call before looking at memory that the guest may have drawn to.
    #[inline]
    pub fn before_read(&mut self, at: usize, len: usize, ram: &mut [u8]) {
        if let Some(h) = &mut self.host {
            h.collect(at, len, ram);
            if h.pages().lacking(at, len) {
                h.settle_range(at, len, ram);
            }
        }
    }

    /// Call before changing memory.
    #[inline]
    pub fn before_write(&mut self, at: usize, len: usize, ram: &mut [u8]) {
        if let Some(h) = &mut self.host
            && h.pages().watched(at, len)
        {
            h.collect(at, len, ram);
            if h.pages().lacking(at, len) {
                h.reclaim(at, len, ram);
            }
            h.pages_mut().written(at, len);
        }
    }

    /// Whether draws only take what they need from memory and are done with it.
    pub fn can_go_beside(&self) -> bool {
        self.on_host && self.trace.is_none()
    }

    /// CPU threads run from now on, some with pointers to memory that the
    /// next draws start to use.
    pub fn begin_beside(&mut self) {
        if let Some(h) = &mut self.host {
            h.begin_beside();
        }
    }

    /// They have stopped.
    pub fn end_beside(&mut self, ram: &[u8]) {
        if let Some(h) = &mut self.host {
            h.end_beside(ram);
        }
    }

    pub fn pages(&self) -> Option<&Pages> {
        self.host.as_ref().map(|h| h.pages())
    }

    /// Whether pages have come into use since [`Graphics::claimed`] last
    /// told which.
    pub fn claims(&self) -> bool {
        self.host.as_ref().is_some_and(|h| *h.pages().claims() != Claims::default())
    }

    pub fn claimed(&mut self) -> Claims {
        self.host.as_mut().map(|h| h.pages_mut().claimed()).unwrap_or_default()
    }

    /// Make memory and the saved part of this be all there is.
    pub fn sync(&mut self, ram: &mut [u8]) {
        if let Some(h) = self.host.as_mut().filter(|_| self.on_host) {
            h.settle(ram);
            h.collect_all(ram);
            h.save_edram(&self.soft.edram);
            *self.soft.passed.get_mut() = h.passed();
        } else {
            self.soft.flush(ram);
        }
    }

    /// Show the front buffer in a texture without reading it back, if there
    /// is a card. See [`Host::show`].
    pub fn show(&mut self, front: &Front, ram: &[u8], picture: &wgpu::TextureView, done: impl FnOnce() + Send + 'static) {
        if let Some(h) = &mut self.host {
            h.show(front, ram, picture, done);
        }
    }

    /// Colour target 0 as it is now, as packed RGBA with its size.
    pub fn target(&mut self, regs: &[u32], ram: &mut [u8]) -> (u32, u32, Vec<u8>) {
        self.sync(ram);
        self.soft.target(regs)
    }
}

/// The same bytes whatever is drawing. Needs a [`Graphics::sync`] first.
impl xe_state::State for Graphics {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        self.soft.save(w)
    }
    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        self.on_host = false;
        if let Some(h) = &mut self.host {
            h.forget_memory();
        }
        self.soft.load(r)
    }
}
