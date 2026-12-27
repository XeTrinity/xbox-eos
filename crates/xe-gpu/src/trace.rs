//! Recorded draws, and playing them back through both renderers to compare
//! their pixels and speed.

use std::time::{Duration, Instant};

use crate::draw::{self, Indices, Renderer, Resolve, Window, bits, reg};
use crate::edram::Edram;
use crate::fetch::Texture;
use crate::format;
use crate::host::{Card, Host};
use crate::shader::{Env, Kind, Shader};
use crate::stream::Store;

const PAGE: usize = 4096;

enum Event {
    /// Memory the draws after this need has changed.
    Memory(usize, Vec<u8>),
    Draw(Box<Draw>),
    Swap,
}

struct Draw {
    regs: Vec<u32>,
    code: [Vec<u32>; 2],
    prim: u32,
    indices: Indices,
}

#[derive(Default)]
pub struct Trace {
    /// Memory and EDRAM at the start.
    ram: Vec<u8>,
    edram: Vec<u32>,
    /// Memory as playing back would have left it by now.
    shadow: Vec<u8>,
    events: Vec<Event>,
}

/// One resolve played back through both renderers.
pub struct Difference {
    pub draw: usize,
    pub width: u32,
    pub height: u32,
    pub format: u8,
    /// Pixels that differ at all, and by more than one step of 8 bits.
    pub any: usize,
    pub more: usize,
    /// The largest difference of a byte.
    pub most: u8,
    /// What each drew, as RGBA, for 32-bit formats.
    pub images: Option<[Vec<u8>; 2]>,
}

/// One draw after which EDRAM differed.
pub struct Strayed {
    pub draw: usize,
    pub prim: u32,
    pub words: usize,
    pub most: u8,
    /// The first tile and the word in it.
    pub at: (usize, usize),
    pub values: (u32, u32),
}

pub struct Speed {
    pub frames: usize,
    pub draws: usize,
    pub software: Duration,
    pub host: Duration,
    /// The part of `host` before waiting for the card.
    pub recording: Duration,
}

fn resolves(d: &Draw) -> bool {
    d.regs[reg::MODECONTROL] & 7 == 6
}

/// Memory a draw reads besides its indices.
fn reads(regs: &[u32], code: &[Vec<u32>; 2]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    for (kind, words) in [(Kind::Vertex, &code[0]), (Kind::Pixel, &code[1])] {
        let s = Shader::new(kind, words);
        for c in s.wgsl(0).vertex_fetches {
            let k = reg::FETCH + 2 * c as usize;
            out.push(((regs[k] & 0x1FFF_FFFC) as usize, bits(regs[k + 1], 2, 24) as usize * 4));
        }
        for t in s.textures() {
            let at = reg::FETCH + 6 * t as usize;
            if let Some(t) = Texture::new(&regs[at..at + 6]) {
                out.extend((0..t.levels()).map(|n| {
                    let p = t.level(n);
                    ((p.0 & 0x1FFF_FFFF) as usize, t.span(&p))
                }));
            }
        }
    }
    out
}

fn target(regs: &[u32], code: &[Vec<u32>; 2], ram: &[u8]) -> Option<Resolve> {
    let vs = Shader::new(Kind::Vertex, &code[0]);
    let verts = draw::shade_vertices(&vs, &Env { regs, ram, textures: &[] }, &[0, 1, 2], None);
    Resolve::new(regs, &Window::new(regs), &verts).filter(|r| r.command < 2)
}

impl Trace {
    pub fn is_empty(&self) -> bool {
        self.ram.is_empty()
    }

    pub(crate) fn start(&mut self, ram: &[u8], edram: &Edram) {
        self.ram = ram.to_vec();
        self.shadow = ram.to_vec();
        self.edram = edram.copy();
    }

    pub(crate) fn draw(&mut self, regs: &[u32], code: &[Vec<u32>; 2], prim: u32, indices: &Indices, ram: &[u8]) {
        let d = Draw { regs: regs.to_vec(), code: code.clone(), prim, indices: indices.clone() };
        for (at, len) in reads(regs, code) {
            let end = (at + len).next_multiple_of(PAGE).min(ram.len());
            for p in (at / PAGE * PAGE..end).step_by(PAGE) {
                let now = &ram[p..p + PAGE];
                if self.shadow[p..p + PAGE] != *now {
                    self.shadow[p..p + PAGE].copy_from_slice(now);
                    self.events.push(Event::Memory(p, now.to_vec()));
                }
            }
        }
        self.events.push(Event::Draw(Box::new(d)));
    }

    /// What a resolve or the vertices (`stored`) wrote comes from playing it
    /// back, so it is not a change to record. Call after the draw.
    pub(crate) fn drawn(&mut self, regs: &[u32], code: &[Vec<u32>; 2], stored: &[Store], ram: &[u8]) {
        stored.iter().for_each(|s| s.write(&mut self.shadow));
        if regs[reg::MODECONTROL] & 7 != 6 {
            return;
        }
        let Some(r) = target(regs, code, ram) else { return };
        let size = format::block(r.format).bytes;
        let [x0, y0, x1, y1] = r.area.map(|v| v as u32);
        for (x, y) in (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))) {
            let at = r.dest.at(x, y, size) & !3;
            let part = at..at + size.max(4) as usize;
            if let Some(to) = self.shadow.get_mut(part.clone()) {
                to.copy_from_slice(&ram[part]);
            }
        }
    }

    /// A frame ended.
    pub fn swap(&mut self) {
        if !self.is_empty() {
            self.events.push(Event::Swap);
        }
    }

    /// Compare what every resolve writes. `images` keeps the pictures of
    /// the last frame's.
    pub fn compare(&self, card: Card, images: bool) -> (Vec<Difference>, Vec<String>) {
        let (mut soft, mut ram) = self.software();
        let (mut host, mut other) = self.host(card);
        let last = self.events.iter().rposition(|e| matches!(e, Event::Swap)).unwrap_or(self.events.len());
        let last = self.events[..last].iter().rposition(|e| matches!(e, Event::Swap)).unwrap_or(0);
        let mut out = Vec::new();
        let mut draws = 0;
        for (n, e) in self.events.iter().enumerate() {
            match e {
                Event::Memory(at, data) => {
                    soft.memory_changed(&ram);
                    host.settle(&mut other);
                    host.pages_mut().written(*at, data.len());
                    ram[*at..at + data.len()].copy_from_slice(data);
                    other[*at..at + data.len()].copy_from_slice(data);
                }
                Event::Draw(d) => {
                    soft.draw(&d.regs, &d.code, d.prim, d.indices.clone(), &mut ram);
                    host_draw(&mut host, d, &mut other);
                    if resolves(d)
                        && let Some(r) = target(&d.regs, &d.code, &ram)
                    {
                        host.settle(&mut other);
                        out.push(difference(draws, &r, &ram, &other, images && n >= last));
                    }
                    draws += 1;
                }
                Event::Swap => {}
            }
        }
        let notes = host.notes.clone();
        (out, notes)
    }

    /// Compare EDRAM after every draw, starting each from the same.
    pub fn stray(&self, card: Card) -> Vec<Strayed> {
        let (mut soft, mut ram) = self.software();
        let (mut host, mut other) = self.host(card);
        let scratch = Edram::default();
        let mut out = Vec::new();
        let mut draws = 0;
        for e in &self.events {
            match e {
                Event::Memory(at, data) => {
                    soft.memory_changed(&ram);
                    host.settle(&mut other);
                    host.pages_mut().written(*at, data.len());
                    ram[*at..at + data.len()].copy_from_slice(data);
                    other[*at..at + data.len()].copy_from_slice(data);
                }
                Event::Draw(d) => {
                    soft.draw(&d.regs, &d.code, d.prim, d.indices.clone(), &mut ram);
                    soft.flush(&ram);
                    host_draw(&mut host, d, &mut other);
                    host.save_edram(&scratch);
                    let (a, b) = (soft.edram.copy(), scratch.copy());
                    let wrong: Vec<usize> = (0..a.len()).filter(|&n| a[n] != b[n]).collect();
                    if let Some(&first) = wrong.first() {
                        let step = |n: usize| (0..4).map(|k| (a[n] >> (8 * k) & 255).abs_diff(b[n] >> (8 * k) & 255)).max().unwrap();
                        out.push(Strayed {
                            draw: draws,
                            prim: d.prim,
                            words: wrong.len(),
                            most: wrong.iter().map(|&n| step(n)).max().unwrap() as u8,
                            at: (first / 1280, first % 1280),
                            values: (a[first], b[first]),
                        });
                        host.load_edram(&soft.edram);
                    }
                    draws += 1;
                }
                Event::Swap => {}
            }
        }
        out
    }

    /// Time each renderer over the whole frames of the recording, `times` times.
    pub fn speed(&self, card: Card, times: usize) -> Speed {
        let swaps: Vec<usize> = (0..self.events.len()).filter(|&n| matches!(self.events[n], Event::Swap)).collect();
        let (first, end, frames) = match swaps[..] {
            [first, .., last] => (first + 1, last + 1, swaps.len() - 1),
            _ => (0, self.events.len(), 1),
        };
        let (before, timed) = (&self.events[..first], &self.events[first..end]);
        let draws = timed.iter().filter(|e| matches!(e, Event::Draw(_))).count();
        let (mut soft, mut ram) = self.software();
        let (mut host, mut other) = self.host(card);
        let mut software = |events: &[Event]| {
            let start = Instant::now();
            for e in events {
                match e {
                    Event::Memory(at, data) => {
                        soft.memory_changed(&ram);
                        ram[*at..at + data.len()].copy_from_slice(data);
                    }
                    Event::Draw(d) => soft.draw(&d.regs, &d.code, d.prim, d.indices.clone(), &mut ram),
                    Event::Swap => soft.memory_changed(&ram),
                }
            }
            soft.flush(&ram);
            start.elapsed()
        };
        let mut hardware = |events: &[Event]| {
            let start = Instant::now();
            for e in events {
                match e {
                    Event::Memory(at, data) => {
                        if host.pages().pending(*at, data.len()) {
                            host.settle(&mut other);
                        }
                        host.pages_mut().written(*at, data.len());
                        other[*at..at + data.len()].copy_from_slice(data);
                    }
                    Event::Draw(d) => host_draw(&mut host, d, &mut other),
                    Event::Swap => host.submit(),
                }
            }
            host.submit();
            let recording = start.elapsed();
            host.wait();
            (recording, start.elapsed())
        };
        let mut s = Speed {
            frames: frames * times,
            draws: draws * times,
            software: Duration::ZERO,
            host: Duration::ZERO,
            recording: Duration::ZERO,
        };
        // The first round compiles shaders and is not counted.
        for round in 0..=times {
            software(before);
            let soft = software(timed);
            hardware(before);
            let (recording, host) = hardware(timed);
            if round > 0 {
                s.software += soft;
                s.recording += recording;
                s.host += host;
            }
        }
        s
    }

    fn software(&self) -> (Renderer, Vec<u8>) {
        let r = Renderer::default();
        r.edram.fill(&self.edram.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>());
        (r, self.ram.clone())
    }

    fn host(&self, card: Card) -> (Host, Vec<u8>) {
        let mut h = Host::new(card);
        h.load_edram(&self.software_edram());
        (h, self.ram.clone())
    }

    fn software_edram(&self) -> Edram {
        let e = Edram::default();
        e.fill(&self.edram.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>());
        e
    }
}

/// Draw on the card, or in software where it has to be.
fn host_draw(host: &mut Host, d: &Draw, ram: &mut [u8]) {
    if host.draw(&d.regs, &d.code, d.prim, &d.indices, ram).is_err() {
        let mut soft = Renderer::default();
        host.settle(ram);
        host.save_edram(&soft.edram);
        soft.draw(&d.regs, &d.code, d.prim, d.indices.clone(), ram);
        soft.flush(ram);
        host.forget_memory();
        host.load_edram(&soft.edram);
        host.notes.push("a draw was done in software".into());
    }
}

fn difference(draw: usize, r: &Resolve, a: &[u8], b: &[u8], images: bool) -> Difference {
    let [x0, y0, x1, y1] = r.area.map(|v| v as u32);
    let size = format::block(r.format).bytes;
    let mut d = Difference { draw, width: x1 - x0, height: y1 - y0, format: r.format, any: 0, more: 0, most: 0, images: None };
    let mut pictures = [Vec::new(), Vec::new()];
    for y in y0..y1 {
        for x in x0..x1 {
            let at = r.dest.at(x, y, size) & !(size.min(4) - 1) as usize;
            let (Some(p), Some(q)) = (a.get(at..at + size as usize), b.get(at..at + size as usize)) else { continue };
            let step = p.iter().zip(q).map(|(p, q)| p.abs_diff(*q)).max().unwrap();
            d.any += (step > 0) as usize;
            d.more += (step > 1) as usize;
            d.most = d.most.max(step);
            if images && size == 4 {
                for (out, v) in pictures.iter_mut().zip([p, q]) {
                    let v = r.dest.endian.dword(v.try_into().unwrap()).to_le_bytes();
                    out.extend([v[2], v[1], v[0], 255]);
                }
            }
        }
    }
    d.images = (images && size == 4).then_some(pictures);
    d
}
