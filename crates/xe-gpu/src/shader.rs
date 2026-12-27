//! Xenos shader microcode: decoder and interpreter.
//!
//! A shader is a list of 48-bit control flow instructions (two per three
//! dwords) followed by 96-bit ALU and fetch instructions. Sixteen
//! invocations run together: four pixel quads, so texture fetches can take
//! derivatives, or sixteen vertices. Each lane has its own position in the
//! control flow and the lanes that are furthest behind run first, which
//! brings them back together after a branch.

mod program;
pub mod wgsl;

use std::sync::Arc;

use crate::fetch::{Image, TexFetch, VertexFetch};
use crate::stream::{Store, Stream};

pub const LANES: usize = 16;
/// Lanes of a pixel quad: left to right, then top to bottom.
pub const QUAD: usize = 4;
/// A bit per lane.
pub type Mask = u16;
/// One component across the lanes.
pub type V = [f32; LANES];
/// One vec4 register across the lanes.
pub type Reg = [V; 4];
const ZERO: Reg = [[0.0; LANES]; 4];

/// Export indices.
pub mod export {
    pub const MEM_ADDR: usize = 32;
    /// The address, and five elements to write from there on.
    pub const MEMORY: std::ops::Range<usize> = MEM_ADDR..MEM_ADDR + 6;
    pub const DEPTH: usize = 61;
    pub const POSITION: usize = 62;
    pub const POINT_SIZE: usize = 63;
}

mod sreg {
    pub const SQ_VS_CONST: usize = 0x2307;
    pub const SQ_PS_CONST: usize = 0x2308;
    pub const ALU: usize = 0x4000;
    pub const BOOL: usize = 0x4900;
    pub const LOOP: usize = 0x4908;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Vertex,
    Pixel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cond {
    Always,
    Bool(u8, bool),
    Pred(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cf {
    Nop,
    Exec { addr: u16, count: u8, cond: Cond, end: bool },
    LoopStart { exit: u16, id: u8, repeat: bool },
    LoopEnd { body: u16, id: u8, brk: Option<bool> },
    Call { to: u16, cond: Cond },
    Return,
    Jump { to: u16, cond: Cond },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rel {
    None,
    Loop,
    A0,
}

#[derive(Debug, Clone, Copy)]
struct Src {
    temp: bool,
    index: u8,
    rel: Rel,
    abs: bool,
    neg: bool,
    swiz: [u8; 4],
}

#[derive(Debug, Clone, Copy)]
struct Alu {
    vop: u8,
    sop: u8,
    src: [Src; 3],
    /// The register operand of the constant-with-register scalar opcodes.
    sreg: u8,
    sreg_comp: u8,
    vdst: u8,
    vdst_rel: bool,
    sdst: u8,
    sdst_rel: bool,
    vmask: u8,
    smask: u8,
    /// Export components forced to 0 and to 1.
    zeros: u8,
    ones: u8,
    export: bool,
    vclamp: bool,
    sclamp: bool,
    pred: Option<bool>,
}

#[derive(Debug, Clone, Copy)]
enum Instr {
    None,
    Alu(Alu),
    Vertex(VertexFetch),
    Texture(TexFetch),
}

#[derive(Clone)]
pub struct Shader {
    kind: Kind,
    /// A faster equivalent, when there is one.
    program: Option<program::Program>,
    cf: Vec<Cf>,
    code: Vec<Instr>,
    /// Interpolators or colour targets written, by export index.
    pub exports: u64,
    /// Whether it may discard pixels.
    pub kills: bool,
    pub stores: bool,
    /// Features met that the interpreter does not carry out.
    pub unsupported: Vec<String>,
}

fn bits(v: u64, at: u32, n: u32) -> u32 {
    ((v >> at) & ((1 << n) - 1)) as u32
}

fn pair(w: &[u32]) -> [u64; 2] {
    [w[0] as u64 | (w[1] as u64 & 0xFFFF) << 32, (w[1] >> 16) as u64 | (w[2] as u64) << 16]
}

/// Whether a shader writes to memory: that takes an allocation, in the control
/// flow. Quicker than decoding all of it.
pub fn stores(words: &[u32]) -> bool {
    let mut end = usize::MAX;
    for (n, w) in words.as_chunks::<3>().0.iter().enumerate() {
        if n >= end {
            break;
        }
        for c in pair(w) {
            match bits(c, 44, 4) {
                12 if bits(c, 41, 2) == 3 => return true,
                1..=6 | 13 | 14 => end = end.min((bits(c, 0, 12) as usize).max(n + 1)),
                _ => {}
            }
        }
    }
    false
}

impl Shader {
    pub fn new(kind: Kind, words: &[u32]) -> Shader {
        let mut s = Shader {
            kind,
            program: None,
            cf: Vec::new(),
            code: Vec::new(),
            exports: 0,
            kills: false,
            stores: stores(words),
            unsupported: Vec::new(),
        };
        s.code = vec![Instr::None; words.len() / 3];
        let mut end = words.len() / 3;
        let mut last_vfetch = None;
        let mut group = 0;
        while group < end {
            for c in pair(&words[group * 3..group * 3 + 3]) {
                let cf = s.decode_cf(c);
                if let Cf::Exec { addr, count, .. } = cf {
                    end = end.min((addr as usize).max(group + 1));
                    let kinds = bits(c, 16, 12);
                    for n in 0..count as usize {
                        let at = addr as usize + n;
                        if at < s.code.len() {
                            let w = [words[at * 3], words[at * 3 + 1], words[at * 3 + 2]];
                            s.code[at] = s.decode(w, kinds >> (2 * n) & 1 != 0, &mut last_vfetch);
                        }
                    }
                }
                s.cf.push(cf);
            }
            group += 1;
        }
        s.program = program::Program::new(&s);
        s
    }

    fn decode_cf(&mut self, c: u64) -> Cf {
        let addr = bits(c, 0, 12) as u16;
        let target = bits(c, 0, 13) as u16;
        let count = bits(c, 12, 3) as u8;
        let flag = bits(c, 42, 1) != 0;
        let on_bool = Cond::Bool(bits(c, 34, 8) as u8, flag);
        let branch = if bits(c, 13, 1) != 0 {
            Cond::Always
        } else if bits(c, 14, 1) != 0 {
            Cond::Pred(flag)
        } else {
            on_bool
        };
        let op = bits(c, 44, 4);
        let exec = |cond| Cf::Exec { addr, count, cond, end: op & 1 == 0 };
        match op {
            1 | 2 => exec(Cond::Always),
            3 | 4 | 13 | 14 => Cf::Exec { addr, count, cond: on_bool, end: op == 4 || op == 14 },
            5 | 6 => exec(Cond::Pred(flag)),
            7 => Cf::LoopStart { exit: target, id: bits(c, 16, 5) as u8, repeat: bits(c, 13, 1) != 0 },
            8 => Cf::LoopEnd { body: target, id: bits(c, 16, 5) as u8, brk: (bits(c, 21, 1) != 0).then_some(flag) },
            9 => Cf::Call { to: target, cond: branch },
            10 => Cf::Return,
            11 => Cf::Jump { to: target, cond: branch },
            // Allocations only reserve export space.
            _ => Cf::Nop,
        }
    }

    fn decode(&mut self, w: [u32; 3], fetch: bool, last: &mut Option<VertexFetch>) -> Instr {
        if fetch {
            if w[0] & 0x1F == 0 {
                let v = VertexFetch::decode(w, *last);
                if !v.mini {
                    *last = Some(v);
                }
                return Instr::Vertex(v);
            }
            return Instr::Texture(TexFetch::decode(w));
        }
        let (d, m, s) = (w[0] as u64, w[1] as u64, w[2] as u64);
        let sel = [bits(s, 31, 1) != 0, bits(s, 30, 1) != 0, bits(s, 29, 1) != 0];
        let rel_kind = if bits(m, 29, 1) != 0 { Rel::A0 } else { Rel::Loop };
        let (rel0, rel1) = (bits(m, 31, 1) != 0, bits(m, 30, 1) != 0);
        let mut consts = 0;
        let mut src = [0usize, 1, 2].map(|n| {
            let reg = bits(s, 16 - 8 * n as u32, 8) as u8;
            let sw = bits(m, 16 - 8 * n as u32, 8);
            let swiz = [0u32, 1, 2, 3].map(|c| (((sw >> (2 * c)) + c) & 3) as u8);
            let neg = bits(m, 26 - n as u32, 1) != 0;
            if sel[n] {
                let rel = if reg & 0x40 != 0 { Rel::Loop } else { Rel::None };
                Src { temp: true, index: reg & 0x3F, rel, abs: reg & 0x80 != 0, neg, swiz }
            } else {
                // The first constant operand has its own relative flag, the
                // others share the second.
                let rel = if consts == 0 { rel0 } else { rel1 };
                consts += 1;
                Src { temp: false, index: reg, rel: if rel { rel_kind } else { Rel::None }, abs: bits(d, 7, 1) != 0, neg, swiz }
            }
        });
        let sop = bits(d, 26, 6) as u8;
        let sw3 = bits(m, 0, 8);
        let sreg = (sop as u32 & 1 | (sel[2] as u32) << 1 | sw3 & 0x3C) as u8;
        if (42..=47).contains(&sop) {
            src[2].temp = false;
            src[2].index = bits(s, 0, 8) as u8;
            src[2].abs = bits(d, 7, 1) != 0;
        }
        let export = bits(d, 15, 1) != 0;
        let (v, sm) = (bits(d, 16, 4) as u8, bits(d, 20, 4) as u8);
        let vdst = bits(d, 0, 6) as u8;
        let alu = Alu {
            vop: bits(s, 24, 5) as u8,
            sop,
            src,
            sreg,
            sreg_comp: (sw3 & 3) as u8,
            vdst,
            vdst_rel: !export && bits(d, 6, 1) != 0,
            sdst: if export { vdst } else { bits(d, 8, 6) as u8 },
            sdst_rel: !export && bits(d, 14, 1) != 0,
            vmask: if export { v & !sm } else { v },
            smask: if export { sm & !v } else { sm },
            zeros: if export && bits(d, 14, 1) != 0 { !(v | sm) & 15 } else { 0 },
            ones: if export { v & sm } else { 0 },
            export,
            vclamp: bits(d, 24, 1) != 0,
            sclamp: bits(d, 25, 1) != 0,
            pred: (bits(m, 28, 1) != 0).then_some(bits(m, 27, 1) != 0),
        };
        self.kills |= matches!(alu.vop, 24..=27) || matches!(alu.sop, 35..=39);
        if export {
            self.exports |= 1 << vdst;
        }
        Instr::Alu(alu)
    }

    /// The first float constant of this kind of shader.
    fn constants(&self, env: &Env) -> u32 {
        env.regs[if self.kind == Kind::Vertex { sreg::SQ_VS_CONST } else { sreg::SQ_PS_CONST }] & 0x1FF
    }

    /// Whether the position is 0 for every vertex, whatever it reads. Vertex
    /// shaders that are only there to write to memory get to that with
    /// `-|x| > c`, as seen in Halo 4.
    pub fn stays_at_origin(&self, regs: &[u32]) -> bool {
        let base = regs[sreg::SQ_VS_CONST] as usize;
        self.code.iter().all(|i| match i {
            Instr::Alu(a) if a.export && a.vdst as usize == export::POSITION => {
                let [x, c, _] = &a.src;
                let positive = |comp: usize| {
                    let at = sreg::ALU + ((base + c.index as usize) & 0x1FF) * 4 + c.swiz[comp] as usize;
                    let v = f32::from_bits(regs[at]);
                    let v = if c.abs { v.abs() } else { v };
                    if c.neg { -v >= 0.0 } else { v >= 0.0 }
                };
                a.vop == 5
                    && a.smask | a.ones == 0
                    && x.abs
                    && x.neg
                    && !c.temp
                    && c.rel == Rel::None
                    && (0..4).all(|n| a.vmask >> n & 1 == 0 || positive(n))
            }
            _ => true,
        })
    }

    /// Fetch constants (texture slots) this shader samples.
    pub fn textures(&self) -> impl Iterator<Item = u8> {
        self.code.iter().filter_map(|i| match i {
            Instr::Texture(t) => Some(t.slot),
            _ => None,
        })
    }
}

/// What a shader reads besides its own registers.
pub struct Env<'a> {
    pub regs: &'a [u32],
    pub ram: &'a [u8],
    /// Textures by fetch constant slot.
    pub textures: &'a [Option<Arc<Image>>],
}

#[derive(Debug, Clone, Copy, Default)]
struct Lane {
    pc: u16,
    depth: u8,
    calls: u8,
    /// Iteration number and aL of each open loop.
    loops: [(u16, i32); 4],
    ret: [u16; 4],
}

/// Registers and results of a batch of invocations. The program module
/// addresses everything up to `consts` as one array.
#[repr(C)]
pub struct State {
    pub r: [Reg; 64],
    pub out: [Reg; 16],
    pub position: Reg,
    pub misc: Reg,
    pub depth: V,
    ps: V,
    scratch: [V; program::SCRATCH],
    consts: [V; program::CONSTS],
    pub killed: Mask,
    /// Lanes still running, and their predicate bits.
    live: Mask,
    pred: Mask,
    a0: [i32; LANES],
    lanes: [Lane; LANES],
    pub(crate) vertex: V,
    pub(crate) lod: V,
    pub(crate) grad: [Reg; 2],
    /// The exports in [`export::MEMORY`], and which elements have been set.
    memory: [Reg; 6],
    set: [Mask; 5],
    /// What goes to memory, if anybody wants to know.
    pub(crate) stores: Option<Vec<Store>>,
    /// Lanes that may write to memory. Others are only there for gradients.
    pub(crate) covered: Mask,
}

impl Default for State {
    fn default() -> Self {
        State {
            r: [ZERO; 64],
            out: [ZERO; 16],
            position: ZERO,
            misc: ZERO,
            depth: [0.0; LANES],
            ps: [0.0; LANES],
            scratch: [[0.0; LANES]; program::SCRATCH],
            consts: std::array::from_fn(|n| [if n == 1 { 1.0 } else { 0.0 }; LANES]),
            killed: 0,
            live: 0,
            pred: 0,
            a0: [0; LANES],
            lanes: Default::default(),
            vertex: [0.0; LANES],
            lod: [0.0; LANES],
            grad: [ZERO; 2],
            memory: [ZERO; 6],
            set: [0; 5],
            stores: None,
            covered: Mask::MAX,
        }
    }
}

/// Shader multiplication: zero times anything is zero.
fn mul(a: f32, b: f32) -> f32 {
    if a == 0.0 || b == 0.0 { 0.0 } else { a * b }
}

fn flag(b: bool) -> f32 {
    if b { 1.0 } else { 0.0 }
}

/// `a` in the lanes of `mask`, `b` in the others.
pub(crate) fn select(mask: Mask, a: V, b: V) -> V {
    let mut out = [0.0; LANES];
    for i in 0..LANES {
        out[i] = if mask & 1 << i != 0 { a[i] } else { b[i] };
    }
    out
}

fn map(a: V, f: impl Fn(f32) -> f32) -> V {
    let mut out = [0.0; LANES];
    for i in 0..LANES {
        out[i] = f(a[i]);
    }
    out
}

fn map2(a: V, b: V, f: impl Fn(f32, f32) -> f32) -> V {
    let mut out = [0.0; LANES];
    for i in 0..LANES {
        out[i] = f(a[i], b[i]);
    }
    out
}

fn each(a: &Reg, b: &Reg, f: impl Fn(f32, f32) -> f32) -> Reg {
    [map2(a[0], b[0], &f), map2(a[1], b[1], &f), map2(a[2], b[2], &f), map2(a[3], b[3], &f)]
}

fn each3(a: &Reg, b: &Reg, d: &Reg, f: impl Fn(f32, f32, f32) -> f32) -> Reg {
    let mut out = ZERO;
    for c in 0..4 {
        for i in 0..LANES {
            out[c][i] = f(a[c][i], b[c][i], d[c][i]);
        }
    }
    out
}

fn dot(a: &Reg, b: &Reg, n: usize) -> V {
    let mut s = [0.0; LANES];
    for c in 0..n {
        for i in 0..LANES {
            s[i] += mul(a[c][i], b[c][i]);
        }
    }
    s
}

/// The lanes for which `f` holds.
pub(crate) fn lanes(f: impl Fn(usize) -> bool) -> Mask {
    (0..LANES).fold(0, |m, i| m | (f(i) as Mask) << i)
}

/// What an instruction changes besides its result.
struct Side {
    pred: Option<Mask>,
    a0: Option<[i32; LANES]>,
    kill: Mask,
}

fn to_a0(v: f32) -> i32 {
    v.clamp(-256.0, 255.0) as i32
}

/// Infinity becomes the largest finite value of the same sign.
fn finite(v: f32) -> f32 {
    if v.is_infinite() { f32::MAX.copysign(v) } else { v }
}

/// Infinity becomes zero of the same sign.
fn flush_inf(v: f32) -> f32 {
    if v.is_infinite() { 0f32.copysign(v) } else { v }
}

impl State {
    /// Reset everything but the registers and run to the end. Needs
    /// [`State::prepare`] first.
    pub fn run(&mut self, sh: &Shader, env: &Env, live: Mask) {
        self.killed = 0;
        self.live = live;
        self.pred = 0;
        self.a0 = [0; LANES];
        self.ps = [0.0; LANES];
        self.lod = [0.0; LANES];
        self.lanes = Default::default();
        if self.stores.is_some() {
            self.memory = [ZERO; 6];
            self.set = [0; 5];
        }
        match &sh.program {
            Some(p) => self.run_program(p, sh, env),
            None => self.interpret(sh, env),
        }
        self.store();
    }

    fn interpret(&mut self, sh: &Shader, env: &Env) {
        for _ in 0..100_000 {
            if self.live == 0 {
                return;
            }
            let mut pc = u16::MAX;
            self.on_live(|l| pc = pc.min(l.pc));
            let mut mask = 0;
            for i in 0..LANES {
                mask |= ((self.lanes[i].pc == pc) as Mask) << i;
            }
            mask &= self.live;
            match sh.cf.get(pc as usize) {
                Some(cf) => self.control(*cf, sh, env, mask),
                None => self.live &= !mask,
            }
        }
    }

    fn on_live(&self, mut f: impl FnMut(&Lane)) {
        for (i, l) in self.lanes.iter().enumerate() {
            if self.live >> i & 1 != 0 {
                f(l);
            }
        }
    }

    fn on(&mut self, mask: Mask, mut f: impl FnMut(&mut Lane)) {
        for (i, l) in self.lanes.iter_mut().enumerate() {
            if mask >> i & 1 != 0 {
                f(l);
            }
        }
    }

    /// Lanes of `mask` for which the condition holds.
    fn holds(&self, cond: Cond, env: &Env, mask: Mask) -> Mask {
        match cond {
            Cond::Always => mask,
            Cond::Bool(b, want) => {
                let set = env.regs[sreg::BOOL + b as usize / 32] >> (b % 32) & 1 != 0;
                if set == want { mask } else { 0 }
            }
            Cond::Pred(want) => mask & self.predicated(want),
        }
    }

    fn predicated(&self, want: bool) -> Mask {
        if want { self.pred } else { !self.pred }
    }

    fn control(&mut self, cf: Cf, sh: &Shader, env: &Env, mask: Mask) {
        self.on(mask, |l| l.pc += 1);
        match cf {
            Cf::Nop => {}
            Cf::Exec { addr, count, cond, end } => {
                let run = self.holds(cond, env, mask);
                if run != 0 {
                    for n in addr as usize..addr as usize + count as usize {
                        match sh.code.get(n) {
                            Some(Instr::Alu(a)) => self.alu(a, sh, env, run),
                            Some(Instr::Vertex(v)) => {
                                let m = v.pred.map_or(run, |p| run & self.predicated(p));
                                self.vertex_fetch(v, env, m);
                            }
                            Some(Instr::Texture(t)) => {
                                let m = t.pred.map_or(run, |p| run & self.predicated(p));
                                self.texture_fetch(t, env, m);
                            }
                            _ => {}
                        }
                    }
                    if end {
                        self.live &= !run;
                    }
                }
            }
            Cf::LoopStart { exit, id, repeat } => {
                let c = env.regs[sreg::LOOP + id as usize];
                let (count, start) = (c & 0xFF, (c >> 8 & 0xFF) as i32);
                self.on(mask, |l| {
                    if count == 0 {
                        l.pc = exit;
                    } else if l.depth < 4 {
                        let al = if repeat && l.depth > 0 { l.loops[l.depth as usize - 1].1 } else { start };
                        l.loops[l.depth as usize] = (0, al);
                        l.depth += 1;
                    }
                });
            }
            Cf::LoopEnd { body, id, brk } => {
                let c = env.regs[sreg::LOOP + id as usize];
                let (count, step) = ((c & 0xFF) as u16, (c >> 16) as u8 as i8 as i32);
                let leave = brk.map_or(0, |b| self.predicated(b));
                for (i, l) in self.lanes.iter_mut().enumerate() {
                    if mask >> i & 1 == 0 || l.depth == 0 {
                        continue;
                    }
                    let top = &mut l.loops[l.depth as usize - 1];
                    top.0 += 1;
                    top.1 += step;
                    if top.0 >= count || leave >> i & 1 != 0 {
                        l.depth -= 1;
                    } else {
                        l.pc = body;
                    }
                }
            }
            Cf::Call { to, cond } => {
                let run = self.holds(cond, env, mask);
                self.on(run, |l| {
                    if l.calls < 4 {
                        l.ret[l.calls as usize] = l.pc;
                        l.calls += 1;
                        l.pc = to;
                    }
                });
            }
            Cf::Return => self.on(mask, |l| {
                if l.calls > 0 {
                    l.calls -= 1;
                    l.pc = l.ret[l.calls as usize];
                }
            }),
            Cf::Jump { to, cond } => {
                let run = self.holds(cond, env, mask);
                self.on(run, |l| l.pc = to);
            }
        }
    }

    fn al(l: &Lane) -> i32 {
        if l.depth == 0 { 0 } else { l.loops[l.depth as usize - 1].1 }
    }

    /// Temporary register `index`, offset per lane by aL when `rel`.
    pub(crate) fn temp(&self, index: u8, rel: bool) -> Reg {
        if !rel {
            return self.r[index as usize & 63];
        }
        let mut out = ZERO;
        for (i, l) in self.lanes.iter().enumerate() {
            let r = &self.r[(index as i32 + Self::al(l)) as usize & 63];
            for c in 0..4 {
                out[c][i] = r[c][i];
            }
        }
        out
    }

    pub(crate) fn set_temp(&mut self, index: u8, rel: bool, comp: usize, v: V, mask: Mask) {
        if !rel {
            let dst = &mut self.r[index as usize & 63][comp];
            *dst = if mask == Mask::MAX { v } else { select(mask, v, *dst) };
            return;
        }
        for i in 0..LANES {
            if mask >> i & 1 != 0 {
                let off = Self::al(&self.lanes[i]);
                self.r[(index as i32 + off) as usize & 63][comp][i] = v[i];
            }
        }
    }

    fn src(&self, s: &Src, base: usize, env: &Env) -> Reg {
        let raw = if s.temp {
            self.temp(s.index, s.rel == Rel::Loop)
        } else {
            let word = |n: i32, c: usize| f32::from_bits(env.regs[sreg::ALU + ((base as i32 + n) as usize & 0x1FF) * 4 + c]);
            if s.rel == Rel::None {
                std::array::from_fn(|c| [word(s.index as i32, c); LANES])
            } else {
                let off = if s.rel == Rel::A0 { self.a0 } else { self.lanes.each_ref().map(Self::al) };
                std::array::from_fn(|c| off.map(|n| word(s.index as i32 + n, c)))
            }
        };
        let v = |c: usize| {
            let v = raw[s.swiz[c] as usize];
            match (s.abs, s.neg) {
                (false, false) => v,
                (true, false) => map(v, f32::abs),
                (false, true) => map(v, |x| -x),
                (true, true) => map(v, |x| -x.abs()),
            }
        };
        [v(0), v(1), v(2), v(3)]
    }

    fn alu(&mut self, a: &Alu, sh: &Shader, env: &Env, mask: Mask) {
        let mask = a.pred.map_or(mask, |p| mask & self.predicated(p));
        if mask == 0 {
            return;
        }
        let base = sh.constants(env) as usize;
        let mut side = Side { pred: None, a0: None, kill: 0 };
        let third = self.src(&a.src[2], base, env);
        let mut v = ZERO;
        if a.vmask != 0 || (20..=27).contains(&a.vop) || a.vop == 29 {
            let ops = [self.src(&a.src[0], base, env), self.src(&a.src[1], base, env), third];
            v = vector(a.vop, &ops, &mut side);
            if a.vclamp {
                v = v.map(|c| map(c, |x| x.clamp(0.0, 1.0)));
            }
        }
        // The previous scalar result carries over unchanged.
        let mut s = self.ps;
        if a.sop != 50 {
            let y = if (42..=47).contains(&a.sop) {
                // The constant's modifiers cover the register too.
                let m = |v: f32| if a.src[2].abs { v.abs() } else { v };
                map(self.r[a.sreg as usize & 63][a.sreg_comp as usize], |v| if a.src[2].neg { -m(v) } else { m(v) })
            } else {
                third[0]
            };
            s = scalar(a.sop, third[3], y, self.ps, &mut side);
        }
        if a.sclamp {
            s = map(s, |x| x.clamp(0.0, 1.0));
        }

        self.ps = select(mask, s, self.ps);
        self.killed |= side.kill & mask;
        if let Some(p) = side.pred {
            self.pred = self.pred & !mask | p & mask;
        }
        if let Some(n) = side.a0 {
            for i in 0..LANES {
                if mask >> i & 1 != 0 {
                    self.a0[i] = n[i];
                }
            }
        }
        if a.export && a.vdst as usize == export::MEM_ADDR {
            self.store();
        }
        for c in 0..4 {
            let bit = 1 << c;
            if a.export {
                let value = if a.vmask & bit != 0 {
                    v[c]
                } else if a.smask & bit != 0 {
                    s
                } else if a.ones & bit != 0 {
                    [1.0; LANES]
                } else if a.zeros & bit != 0 {
                    [0.0; LANES]
                } else {
                    continue;
                };
                self.set_export(a.vdst as usize, c, value, mask);
            } else {
                if a.vmask & bit != 0 {
                    self.set_temp(a.vdst, a.vdst_rel, c, v[c], mask);
                }
                if a.smask & bit != 0 {
                    self.set_temp(a.sdst, a.sdst_rel, c, s, mask);
                }
            }
        }
    }

    fn set_export(&mut self, index: usize, comp: usize, v: V, mask: Mask) {
        let dst = match index {
            0..16 => &mut self.out[index][comp],
            export::POSITION => &mut self.position[comp],
            export::POINT_SIZE => &mut self.misc[comp],
            export::DEPTH if comp == 0 => &mut self.depth,
            _ if self.stores.is_some() && export::MEMORY.contains(&index) => {
                if let Some(n) = index.checked_sub(export::MEM_ADDR + 1) {
                    self.set[n] |= mask;
                }
                &mut self.memory[index - export::MEM_ADDR][comp]
            }
            _ => return,
        };
        *dst = select(mask, v, *dst);
    }

    /// Carry out the writes to memory so far. A shader sets the address before
    /// the elements, and again for the next ones.
    fn store(&mut self) {
        let set = std::mem::take(&mut self.set);
        let Some(stores) = &mut self.stores else { return };
        let writes = self.covered & !self.killed;
        for i in (0..LANES).filter(|i| writes >> i & 1 != 0 && set.iter().any(|s| s >> i & 1 != 0)) {
            let at = |r: &Reg| -> [f32; 4] { std::array::from_fn(|c| r[c][i]) };
            let Some(stream) = Stream::new(at(&self.memory[0]).map(f32::to_bits)) else { continue };
            for n in (0..5).filter(|&n| set[n] >> i & 1 != 0) {
                stores.extend(stream.store(n as u32, at(&self.memory[n + 1])));
            }
        }
    }
}

fn vector(op: u8, s: &[Reg; 3], side: &mut Side) -> Reg {
    let [a, b, d] = s;
    let max = |x: f32, y: f32| if x >= y { x } else { y };
    let mut push = |test: fn(f32) -> bool| {
        side.pred = Some(lanes(|i| a[3][i] == 0.0 && test(b[3][i])));
        [std::array::from_fn(|i| if a[0][i] == 0.0 && test(b[0][i]) { 0.0 } else { a[0][i] + 1.0 }); 4]
    };
    let mut killer = |test: fn(f32, f32) -> bool| {
        let kill = lanes(|i| (0..4).any(|c| test(a[c][i], b[c][i])));
        side.kill |= kill;
        [std::array::from_fn(|i| flag(kill >> i & 1 != 0)); 4]
    };
    match op {
        0 => each(a, b, |x, y| x + y),
        1 => each(a, b, mul),
        2 => each(a, b, max),
        3 => each(a, b, |x, y| if x < y { x } else { y }),
        4 => each(a, b, |x, y| flag(x == y)),
        5 => each(a, b, |x, y| flag(x > y)),
        6 => each(a, b, |x, y| flag(x >= y)),
        7 => each(a, b, |x, y| flag(x != y)),
        8 => a.map(|c| map(c, |x| x - x.floor())),
        9 => a.map(|c| map(c, f32::trunc)),
        10 => a.map(|c| map(c, f32::floor)),
        11 => each3(a, b, d, |x, y, z| mul(x, y) + z),
        12 => each3(a, b, d, |x, y, z| if x == 0.0 { y } else { z }),
        13 => each3(a, b, d, |x, y, z| if x >= 0.0 { y } else { z }),
        14 => each3(a, b, d, |x, y, z| if x > 0.0 { y } else { z }),
        15 => [dot(a, b, 4); 4],
        16 => [dot(a, b, 3); 4],
        17 => [map2(dot(a, b, 2), d[0], |x, y| x + y); 4],
        18 => cube(a),
        19 => [std::array::from_fn(|i| max(max(a[0][i], a[1][i]), max(a[2][i], a[3][i]))); 4],
        20 => push(|y| y == 0.0),
        21 => push(|y| y != 0.0),
        22 => push(|y| y > 0.0),
        23 => push(|y| y >= 0.0),
        24 => killer(|x, y| x == y),
        25 => killer(|x, y| x > y),
        26 => killer(|x, y| x >= y),
        27 => killer(|x, y| x != y),
        28 => [[1.0; LANES], map2(a[1], b[1], mul), a[2], b[3]],
        29 => {
            side.a0 = Some(a[3].map(|x| to_a0((x + 0.5).floor())));
            each(a, b, max)
        }
        _ => ZERO,
    }
}

/// Cube map face selection. The operand holds the direction as z, z, x, y.
/// Gives t, s, twice the major axis, and the face number.
fn cube(a: &Reg) -> Reg {
    let mut out = ZERO;
    for i in 0..LANES {
        let (x, y, z) = (a[2][i], a[3][i], a[0][i]);
        let (ax, ay, az) = (x.abs(), y.abs(), z.abs());
        let r = if az >= ax && az >= ay {
            [-y, if z < 0.0 { -x } else { x }, 2.0 * z, if z < 0.0 { 5.0 } else { 4.0 }]
        } else if ay >= ax {
            [if y < 0.0 { -z } else { z }, x, 2.0 * y, if y < 0.0 { 3.0 } else { 2.0 }]
        } else {
            [-y, if x < 0.0 { z } else { -z }, 2.0 * x, if x < 0.0 { 1.0 } else { 0.0 }]
        };
        for c in 0..4 {
            out[c][i] = r[c];
        }
    }
    out
}

fn scalar(op: u8, a: V, b: V, p: V, side: &mut Side) -> V {
    let max = |x: f32, y: f32| if x >= y { x } else { y };
    // Predicate setters give 0 where they hold and `other` elsewhere.
    let mut set = |ok: fn(f32) -> bool, other: fn(f32) -> f32| {
        let pred = lanes(|i| ok(a[i]));
        side.pred = Some(pred);
        map(a, |x| if ok(x) { 0.0 } else { other(x) })
    };
    let mut killer = |hit: fn(f32) -> bool| {
        side.kill |= lanes(|i| hit(a[i]));
        map(a, |x| flag(hit(x)))
    };
    match op {
        0 | 44 | 45 => map2(a, b, |x, y| x + y),
        1 => map2(a, p, |x, p| x + p),
        2 | 42 | 43 => map2(a, b, mul),
        3 => map2(a, p, mul),
        4 => std::array::from_fn(|i| {
            let (y, p) = (b[i], p[i]);
            if p == -f32::MAX || !p.is_finite() || !y.is_finite() || y <= 0.0 { -f32::MAX } else { mul(a[i], p) }
        }),
        5 => map2(a, b, max),
        6 => map2(a, b, |x, y| if x < y { x } else { y }),
        7 => map(a, |x| flag(x == 0.0)),
        8 => map(a, |x| flag(x > 0.0)),
        9 => map(a, |x| flag(x >= 0.0)),
        10 => map(a, |x| flag(x != 0.0)),
        11 => map(a, |x| x - x.floor()),
        12 => map(a, f32::trunc),
        13 => map(a, f32::floor),
        14 => map(a, f32::exp2),
        15 => map(a, |x| finite(x.log2())),
        16 => map(a, f32::log2),
        17 => map(a, |x| finite(1.0 / x)),
        18 => map(a, |x| flush_inf(1.0 / x)),
        19 => map(a, |x| 1.0 / x),
        20 => map(a, |x| finite(1.0 / x.sqrt())),
        21 => map(a, |x| flush_inf(1.0 / x.sqrt())),
        22 => map(a, |x| 1.0 / x.sqrt()),
        23 => {
            side.a0 = Some(a.map(|x| to_a0((x + 0.5).floor())));
            map2(a, b, max)
        }
        24 => {
            side.a0 = Some(a.map(|x| to_a0(x.floor())));
            map2(a, b, max)
        }
        25 | 46 | 47 => map2(a, b, |x, y| x - y),
        26 => map2(a, p, |x, p| x - p),
        27 => set(|x| x == 0.0, |_| 1.0),
        28 => set(|x| x != 0.0, |_| 1.0),
        29 => set(|x| x > 0.0, |_| 1.0),
        30 => set(|x| x >= 0.0, |_| 1.0),
        31 => set(|x| x == 1.0, |x| if x == 0.0 { 1.0 } else { x }),
        32 => set(|x| x - 1.0 <= 0.0, |x| x - 1.0),
        33 => set(|_| false, |_| f32::MAX),
        34 => set(|x| x == 0.0, |x| x),
        35 => killer(|x| x == 0.0),
        36 => killer(|x| x > 0.0),
        37 => killer(|x| x >= 0.0),
        38 => killer(|x| x != 0.0),
        39 => killer(|x| x == 1.0),
        40 => map(a, f32::sqrt),
        48 => map(a, f32::sin),
        49 => map(a, f32::cos),
        _ => p,
    }
}
