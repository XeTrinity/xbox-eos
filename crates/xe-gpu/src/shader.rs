//! Xenos shader microcode: decoder and interpreter.
//!
//! A shader is a list of 48-bit control flow instructions (two per three
//! dwords) followed by 96-bit ALU and fetch instructions. Four invocations
//! run together (a pixel quad, or four vertices) so texture fetches can take
//! derivatives; each lane has its own position in the control flow and the
//! lanes that are furthest behind run first, which brings them back together
//! after a branch.

use crate::fetch::{TexFetch, Texture, VertexFetch};

pub const LANES: usize = 4;
/// One component across the lanes.
pub type V = [f32; LANES];
/// One vec4 register across the lanes.
pub type Reg = [V; 4];
const ZERO: Reg = [[0.0; LANES]; 4];

/// Export indices.
pub mod export {
    pub const MEM_ADDR: usize = 32;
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

#[derive(Debug, Clone)]
pub struct Shader {
    kind: Kind,
    cf: Vec<Cf>,
    code: Vec<Instr>,
    /// Interpolators or colour targets written, by export index.
    pub exports: u64,
    /// Features met that the interpreter does not carry out.
    pub unsupported: Vec<String>,
}

fn bits(v: u64, at: u32, n: u32) -> u32 {
    ((v >> at) & ((1 << n) - 1)) as u32
}

impl Shader {
    pub fn new(kind: Kind, words: &[u32]) -> Shader {
        let mut s = Shader { kind, cf: Vec::new(), code: Vec::new(), exports: 0, unsupported: Vec::new() };
        s.code = vec![Instr::None; words.len() / 3];
        let mut end = words.len() / 3;
        let mut last_vfetch = None;
        let mut group = 0;
        while group < end {
            let w = &words[group * 3..group * 3 + 3];
            let pair = [
                w[0] as u64 | (w[1] as u64 & 0xFFFF) << 32,
                (w[1] >> 16) as u64 | (w[2] as u64) << 16,
            ];
            for c in pair {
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
        if export {
            self.exports |= 1 << vdst;
            if self.kind == Kind::Vertex && (export::MEM_ADDR..export::MEM_ADDR + 6).contains(&(vdst as usize)) {
                self.unsupported.push("shader memory export".into());
            }
        }
        Instr::Alu(alu)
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
    /// Decoded texture fetch constants, by slot.
    pub textures: &'a [Option<Texture>],
}

#[derive(Debug, Clone, Copy, Default)]
struct Lane {
    pc: u16,
    done: bool,
    pred: bool,
    a0: i32,
    depth: u8,
    calls: u8,
    /// Iteration number and aL of each open loop.
    loops: [(u16, i32); 4],
    ret: [u16; 4],
}

/// Registers and results of four invocations.
pub struct State {
    pub r: [Reg; 64],
    pub out: [Reg; 16],
    pub position: Reg,
    pub misc: Reg,
    pub depth: V,
    ps: V,
    pub killed: u8,
    lanes: [Lane; LANES],
    pub(crate) lod: V,
    pub(crate) grad: [Reg; 2],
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
            killed: 0,
            lanes: Default::default(),
            lod: [0.0; LANES],
            grad: [ZERO; 2],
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

fn map2(a: V, b: V, f: impl Fn(f32, f32) -> f32) -> V {
    std::array::from_fn(|i| f(a[i], b[i]))
}

fn each(a: &Reg, b: &Reg, f: impl Fn(f32, f32) -> f32) -> Reg {
    std::array::from_fn(|c| map2(a[c], b[c], &f))
}

fn each3(a: &Reg, b: &Reg, d: &Reg, f: impl Fn(f32, f32, f32) -> f32) -> Reg {
    std::array::from_fn(|c| std::array::from_fn(|i| f(a[c][i], b[c][i], d[c][i])))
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
    /// Reset everything but the registers and run to the end.
    pub fn run(&mut self, sh: &Shader, env: &Env, live: u8) {
        self.killed = 0;
        self.ps = [0.0; LANES];
        self.lod = [0.0; LANES];
        for (i, l) in self.lanes.iter_mut().enumerate() {
            *l = Lane { done: live >> i & 1 == 0, ..Default::default() };
        }
        for _ in 0..100_000 {
            let Some(pc) = self.lanes.iter().filter(|l| !l.done).map(|l| l.pc).min() else { return };
            let mut mask = 0u8;
            for (i, l) in self.lanes.iter().enumerate() {
                mask |= ((!l.done && l.pc == pc) as u8) << i;
            }
            match sh.cf.get(pc as usize) {
                Some(cf) => self.control(*cf, sh, env, mask),
                None => self.on(mask, |l| l.done = true),
            }
        }
    }

    fn on(&mut self, mask: u8, mut f: impl FnMut(&mut Lane)) {
        for (i, l) in self.lanes.iter_mut().enumerate() {
            if mask >> i & 1 != 0 {
                f(l);
            }
        }
    }

    /// Lanes of `mask` for which the condition holds.
    fn holds(&self, cond: Cond, env: &Env, mask: u8) -> u8 {
        match cond {
            Cond::Always => mask,
            Cond::Bool(b, want) => {
                let set = env.regs[sreg::BOOL + b as usize / 32] >> (b % 32) & 1 != 0;
                if set == want { mask } else { 0 }
            }
            Cond::Pred(want) => mask & self.predicated(want),
        }
    }

    fn predicated(&self, want: bool) -> u8 {
        self.lanes.iter().enumerate().map(|(i, l)| ((l.pred == want) as u8) << i).sum()
    }

    fn control(&mut self, cf: Cf, sh: &Shader, env: &Env, mask: u8) {
        self.on(mask, |l| l.pc += 1);
        match cf {
            Cf::Nop => {}
            Cf::Exec { addr, count, cond, end } => {
                let run = self.holds(cond, env, mask);
                if run != 0 {
                    for n in addr as usize..addr as usize + count as usize {
                        match sh.code.get(n) {
                            Some(Instr::Alu(a)) => self.alu(a, sh.kind, env, run),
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
                        self.on(run, |l| l.done = true);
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
                self.on(mask, |l| {
                    if l.depth == 0 {
                        return;
                    }
                    let top = &mut l.loops[l.depth as usize - 1];
                    top.0 += 1;
                    top.1 += step;
                    if top.0 >= count || brk == Some(l.pred) {
                        l.depth -= 1;
                    } else {
                        l.pc = body;
                    }
                });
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

    pub(crate) fn set_temp(&mut self, index: u8, rel: bool, comp: usize, v: V, mask: u8) {
        for i in 0..LANES {
            if mask >> i & 1 != 0 {
                let off = if rel { Self::al(&self.lanes[i]) } else { 0 };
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
                let off = self.lanes.map(|l| s.index as i32 + if s.rel == Rel::A0 { l.a0 } else { Self::al(&l) });
                std::array::from_fn(|c| off.map(|n| word(n, c)))
            }
        };
        let mut v: Reg = s.swiz.map(|c| raw[c as usize]);
        if s.abs {
            v = v.map(|c| c.map(f32::abs));
        }
        if s.neg {
            v = v.map(|c| c.map(|x| -x));
        }
        v
    }

    fn alu(&mut self, a: &Alu, kind: Kind, env: &Env, mask: u8) {
        let mask = a.pred.map_or(mask, |p| mask & self.predicated(p));
        if mask == 0 {
            return;
        }
        let which = if kind == Kind::Vertex { sreg::SQ_VS_CONST } else { sreg::SQ_PS_CONST };
        let base = (env.regs[which] & 0x1FF) as usize;
        let ops: [Reg; 3] = std::array::from_fn(|n| self.src(&a.src[n], base, env));
        let mut pred = self.lanes.map(|l| l.pred);
        let mut a0 = self.lanes.map(|l| l.a0);
        let mut kill = [false; LANES];

        let mut v = vector(a.vop, &ops, &mut pred, &mut a0, &mut kill);
        if a.vclamp {
            v = v.map(|c| c.map(|x| x.clamp(0.0, 1.0)));
        }
        let x = ops[2][3];
        let y = if (42..=47).contains(&a.sop) {
            // The constant's modifiers cover the register too.
            let m = |v: f32| if a.src[2].abs { v.abs() } else { v };
            self.r[a.sreg as usize & 63][a.sreg_comp as usize].map(|v| if a.src[2].neg { -m(v) } else { m(v) })
        } else {
            ops[2][0]
        };
        let mut s = scalar(a.sop, x, y, self.ps, &mut pred, &mut a0, &mut kill);
        if a.sclamp {
            s = s.map(|x| x.clamp(0.0, 1.0));
        }

        for i in 0..LANES {
            if mask >> i & 1 != 0 {
                self.ps[i] = s[i];
                self.lanes[i].pred = pred[i];
                self.lanes[i].a0 = a0[i];
                self.killed |= (kill[i] as u8) << i;
            }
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

    fn set_export(&mut self, index: usize, comp: usize, v: V, mask: u8) {
        let dst = match index {
            0..16 => &mut self.out[index][comp],
            export::POSITION => &mut self.position[comp],
            export::POINT_SIZE => &mut self.misc[comp],
            export::DEPTH if comp == 0 => &mut self.depth,
            _ => return,
        };
        for i in 0..LANES {
            if mask >> i & 1 != 0 {
                dst[i] = v[i];
            }
        }
    }
}

fn vector(op: u8, s: &[Reg; 3], pred: &mut [bool; LANES], a0: &mut [i32; LANES], kill: &mut [bool; LANES]) -> Reg {
    let [a, b, d] = s;
    let max = |x: f32, y: f32| if x >= y { x } else { y };
    let mut push = |test: fn(f32) -> bool| {
        let mut out = [0.0; LANES];
        for i in 0..LANES {
            pred[i] = a[3][i] == 0.0 && test(b[3][i]);
            out[i] = if a[0][i] == 0.0 && test(b[0][i]) { 0.0 } else { a[0][i] + 1.0 };
        }
        [out; 4]
    };
    let mut killer = |test: fn(f32, f32) -> bool| {
        for i in 0..LANES {
            kill[i] = (0..4).any(|c| test(a[c][i], b[c][i]));
        }
        [kill.map(flag); 4]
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
        8 => a.map(|c| c.map(|x| x - x.floor())),
        9 => a.map(|c| c.map(f32::trunc)),
        10 => a.map(|c| c.map(f32::floor)),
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
            for i in 0..LANES {
                a0[i] = to_a0((a[3][i] + 0.5).floor());
            }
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

fn scalar(op: u8, a: V, b: V, ps: V, pred: &mut [bool; LANES], a0: &mut [i32; LANES], kill: &mut [bool; LANES]) -> V {
    let max = |x: f32, y: f32| if x >= y { x } else { y };
    let mut out = [0.0; LANES];
    for i in 0..LANES {
        let (x, y, p) = (a[i], b[i], ps[i]);
        let mut set = |ok: bool, other: f32| {
            pred[i] = ok;
            if ok { 0.0 } else { other }
        };
        let mut killer = |hit: bool| {
            kill[i] |= hit;
            flag(hit)
        };
        out[i] = match op {
            0 | 44 | 45 => x + y,
            1 => x + p,
            2 | 42 | 43 => mul(x, y),
            3 => mul(x, p),
            4 => {
                if p == -f32::MAX || !p.is_finite() || !y.is_finite() || y <= 0.0 { -f32::MAX } else { mul(x, p) }
            }
            5 => max(x, y),
            6 => if x < y { x } else { y },
            7 => flag(x == 0.0),
            8 => flag(x > 0.0),
            9 => flag(x >= 0.0),
            10 => flag(x != 0.0),
            11 => x - x.floor(),
            12 => x.trunc(),
            13 => x.floor(),
            14 => x.exp2(),
            15 => finite(x.log2()),
            16 => x.log2(),
            17 => finite(1.0 / x),
            18 => flush_inf(1.0 / x),
            19 => 1.0 / x,
            20 => finite(1.0 / x.sqrt()),
            21 => flush_inf(1.0 / x.sqrt()),
            22 => 1.0 / x.sqrt(),
            23 => {
                a0[i] = to_a0((x + 0.5).floor());
                max(x, y)
            }
            24 => {
                a0[i] = to_a0(x.floor());
                max(x, y)
            }
            25 | 46 | 47 => x - y,
            26 => x - p,
            27 => set(x == 0.0, 1.0),
            28 => set(x != 0.0, 1.0),
            29 => set(x > 0.0, 1.0),
            30 => set(x >= 0.0, 1.0),
            31 => set(x == 1.0, if x == 0.0 { 1.0 } else { x }),
            32 => set(x - 1.0 <= 0.0, x - 1.0),
            33 => set(false, f32::MAX),
            34 => set(x == 0.0, x),
            35 => killer(x == 0.0),
            36 => killer(x > 0.0),
            37 => killer(x >= 0.0),
            38 => killer(x != 0.0),
            39 => killer(x == 1.0),
            40 => x.sqrt(),
            48 => x.sin(),
            49 => x.cos(),
            _ => p,
        };
    }
    out
}
