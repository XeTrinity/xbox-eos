//! Shaders as WGSL, for the host GPU. [`Shader::wgsl`] gives one function
//! that works on private variables; `host::pipeline` puts the entry points
//! around it.

use std::fmt::Write;

use super::*;
use crate::fetch::TexOp;

/// A texture unit setting a fetch can override: slot, then the magnifying,
/// minifying and mip filters (3 for what the fetch constant says).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sampler {
    pub slot: u8,
    pub mag: u8,
    pub min: u8,
    pub mip: u8,
}

/// A translated shader and the state it reads, in the order its text numbers
/// them.
#[derive(Debug, Clone, Default)]
pub struct Code {
    pub text: String,
    /// Float constants, counted from the first of this kind of shader. All
    /// 512 when the shader indexes them.
    pub constants: Vec<u16>,
    pub vertex_fetches: Vec<u8>,
    pub textures: Vec<u8>,
    pub samplers: Vec<Sampler>,
    pub kills: bool,
    /// It writes to memory.
    pub stores: bool,
}

const COMPS: [char; 4] = ['x', 'y', 'z', 'w'];

struct Writer<'a> {
    sh: &'a Shader,
    /// `v` or `p`: what the names of this shader start with.
    k: char,
    out: Code,
    indexed_temps: bool,
    indexed_consts: bool,
    used: u64,
    /// The variable holding aL.
    al: String,
    /// Bit per texture slot: it is a volume.
    volumes: u32,
}

/// Number of `v` in the list, adding it if it is new.
fn slot<T: PartialEq>(list: &mut Vec<T>, v: T) -> usize {
    list.iter().position(|x| *x == v).unwrap_or_else(|| {
        list.push(v);
        list.len() - 1
    })
}

impl Shader {
    pub fn wgsl(&self, volumes: u32) -> Code {
        let (mut temps, mut consts) = (false, false);
        for i in &self.code {
            match i {
                Instr::Alu(a) => {
                    temps |= a.vdst_rel || a.sdst_rel;
                    for s in &a.src {
                        temps |= s.temp && s.rel != Rel::None;
                        consts |= !s.temp && s.rel != Rel::None;
                    }
                }
                Instr::Vertex(v) => temps |= !v.mini && v.src_rel || v.dst_rel,
                Instr::Texture(t) => temps |= t.src_rel || t.dst_rel,
                Instr::None => {}
            }
        }
        let k = if self.kind == Kind::Vertex { 'v' } else { 'p' };
        let out = Code { stores: self.stores, ..Default::default() };
        let mut w = Writer { sh: self, k, out, indexed_temps: temps, indexed_consts: consts, used: 0, al: "0".into(), volumes };
        if consts {
            w.out.constants = (0..512).collect();
        }
        let body = w.body();
        let mut text = format!("fn guest_{k}() {{\n");
        for n in 0..64 {
            let init = if k == 'p' && n < 16 {
                format!("pi{n}")
            } else if k == 'v' && n == 0 {
                "vec4f(v_index, 0, 0, 0)".into()
            } else {
                "vec4f()".into()
            };
            if !temps && w.used >> n & 1 != 0 {
                let _ = writeln!(text, "var r{n} = {init};");
            }
        }
        if temps {
            text += "var r: array<vec4f, 64>;\n";
            text += &if k == 'v' {
                "r[0] = vec4f(v_index, 0, 0, 0);\n".into()
            } else {
                (0..16).map(|n| format!("r[{n}] = pi{n};\n")).collect::<String>()
            };
        }
        text += "var ps = 0.0; var vertex = 0.0; var a0 = 0; var p0 = false; var lod = 0.0; var gx = vec3f(); var gy = vec3f();\n";
        text += &body;
        text += "}\n";
        w.out.text = text;
        w.out
    }

    /// The matching ends of loops that nest properly. None when only a
    /// program counter can follow the control flow.
    fn nesting(&self) -> Option<()> {
        let mut open = Vec::new();
        for (n, cf) in self.cf.iter().enumerate() {
            match *cf {
                Cf::LoopStart { exit, .. } => open.push((n, exit)),
                Cf::LoopEnd { body, .. } => {
                    let (start, exit) = open.pop()?;
                    if body as usize != start + 1 || exit as usize != n + 1 {
                        return None;
                    }
                }
                Cf::Call { .. } | Cf::Return | Cf::Jump { .. } => return None,
                _ => {}
            }
        }
        (open.is_empty()).then_some(())
    }
}

impl Writer<'_> {
    fn body(&mut self) -> String {
        if self.sh.nesting().is_some() { self.structured() } else { self.stepped() }
    }

    fn structured(&mut self) -> String {
        let mut s = String::new();
        let mut depth = 0;
        for cf in &self.sh.cf {
            match *cf {
                Cf::Exec { addr, count, cond, end } => {
                    let text = self.block(addr, count);
                    match self.cond(cond) {
                        None => s += &text,
                        Some(c) => {
                            let _ = writeln!(s, "if {c} {{\n{text}{}}}", if end { "return;\n" } else { "" });
                        }
                    }
                    if end && cond == Cond::Always && depth == 0 {
                        break;
                    }
                    if end && cond == Cond::Always {
                        // Still inside a loop's braces.
                        s += "if true { return; }\n";
                    }
                }
                Cf::LoopStart { id, repeat, .. } => {
                    depth += 1;
                    let start = if repeat && depth > 1 { self.al.clone() } else { format!("i32(extractBits({}, 8u, 8u))", loop_const(id)) };
                    let _ = writeln!(s, "{{ var al{depth} = {start}; var n{depth} = 0u;\nif ({} & 0xFFu) != 0u {{ loop {{", loop_const(id));
                    self.al = format!("al{depth}");
                }
                Cf::LoopEnd { id, brk, .. } => {
                    let c = loop_const(id);
                    let leave = brk.map_or(String::new(), |b| format!(" || {}", pred(b)));
                    let _ = writeln!(
                        s,
                        "n{depth} += 1u; al{depth} += extractBits(bitcast<i32>({c}), 16u, 8u);\nif n{depth} >= ({c} & 0xFFu){leave} {{ break; }} }} }} }}"
                    );
                    depth -= 1;
                    self.al = if depth > 0 { format!("al{depth}") } else { "0".into() };
                }
                _ => {}
            }
        }
        s
    }

    fn stepped(&mut self) -> String {
        self.al = "al".into();
        let mut s = String::from(
            "var pc = 0u; var al = 0; var depth = 0u; var calls = 0u;\n\
             var counts: array<u32, 4>; var als: array<i32, 4>; var ret: array<u32, 4>;\n\
             for (var step = 0u; step < 20000u;) {\n",
        );
        // Whoever jumps ahead waits there for the others, in order: a card
        // runs vertices and pixels in groups, and would otherwise go through
        // the same instructions once for each of them.
        let last = self.sh.cf.len();
        let mut starts = vec![false; last + 1];
        (starts[0], starts[last]) = (true, true);
        for (n, cf) in self.sh.cf.iter().enumerate() {
            let to = match *cf {
                Cf::Nop | Cf::Exec { .. } => continue,
                Cf::LoopStart { exit: to, .. } | Cf::LoopEnd { body: to, .. } | Cf::Call { to, .. } | Cf::Jump { to, .. } => to as usize,
                Cf::Return => last,
            };
            starts[n + 1] = true;
            starts[to.min(last)] = true;
        }
        for (n, cf) in self.sh.cf.iter().enumerate() {
            if starts[n] {
                let next = (n + 1..).find(|&n| starts[n]).unwrap();
                let _ = writeln!(s, "if pc == {n}u {{ pc = {next}u; step += {}u;", next - n);
            }
            match *cf {
                Cf::Nop => {}
                Cf::Exec { addr, count, cond, end } => {
                    let text = self.block(addr, count);
                    let c = self.cond(cond).unwrap_or("true".into());
                    let _ = writeln!(s, "if {c} {{\n{text}{}}}", if end { "return;\n" } else { "" });
                }
                Cf::LoopStart { exit, id, repeat } => {
                    let c = loop_const(id);
                    let start = format!("i32(extractBits({c}, 8u, 8u))");
                    let start = if repeat { format!("select({start}, al, depth > 0u)") } else { start };
                    let _ = writeln!(
                        s,
                        "if ({c} & 0xFFu) == 0u {{ pc = {exit}u; }} else if depth < 4u {{ al = {start}; counts[depth] = 0u; als[depth] = al; depth += 1u; }}"
                    );
                }
                Cf::LoopEnd { body, id, brk } => {
                    let c = loop_const(id);
                    let leave = brk.map_or(String::new(), |b| format!(" || {}", pred(b)));
                    let _ = writeln!(
                        s,
                        "if depth > 0u {{ let d = depth - 1u; counts[d] += 1u; als[d] += extractBits(bitcast<i32>({c}), 16u, 8u); al = als[d];\n\
                         if counts[d] >= ({c} & 0xFFu){leave} {{ depth = d; al = 0; if d > 0u {{ al = als[d - 1u]; }} }} else {{ pc = {body}u; }} }}"
                    );
                }
                Cf::Call { to, cond } => {
                    let c = self.cond(cond).unwrap_or("true".into());
                    let _ = writeln!(s, "if {c} && calls < 4u {{ ret[calls] = pc; calls += 1u; pc = {to}u; }}");
                }
                Cf::Return => s += "if calls > 0u { calls -= 1u; pc = ret[calls]; }\n",
                Cf::Jump { to, cond } => {
                    let c = self.cond(cond).unwrap_or("true".into());
                    let _ = writeln!(s, "if {c} {{ pc = {to}u; }}");
                }
            }
            if starts[n + 1] {
                s += "}\n";
            }
        }
        let _ = writeln!(s, "if pc >= {last}u {{ return; }}\n}}");
        s
    }

    fn cond(&self, c: Cond) -> Option<String> {
        match c {
            Cond::Always => None,
            Cond::Bool(b, want) => {
                let word = format!("u.bools[{}].{}", b / 128, COMPS[b as usize / 32 % 4]);
                Some(format!("({word} & {:#x}u) {} 0u", 1u32 << (b % 32), if want { "!=" } else { "==" }))
            }
            Cond::Pred(want) => Some(pred(want).into()),
        }
    }

    fn block(&mut self, addr: u16, count: u8) -> String {
        let mut s = String::new();
        for n in addr as usize..addr as usize + count as usize {
            let (p, text) = match self.sh.code.get(n) {
                Some(Instr::Alu(a)) => (a.pred, self.alu(a)),
                Some(Instr::Vertex(v)) => (v.pred, self.vertex(v)),
                Some(Instr::Texture(t)) => (t.pred, self.texture(t)),
                _ => continue,
            };
            let _ = writeln!(s, "{}{{ {text}}}", p.map_or(String::new(), |p| format!("if {} ", pred(p))));
        }
        s
    }

    fn temp(&mut self, index: u8, rel: bool) -> String {
        self.used |= 1 << (index & 63);
        match (self.indexed_temps, rel) {
            (false, _) => format!("r{}", index & 63),
            (true, false) => format!("r[{}]", index & 63),
            (true, true) => format!("r[({index} + {}) & 63]", self.al),
        }
    }

    fn constant(&mut self, index: u8, rel: Rel) -> String {
        let k = self.k;
        if !self.indexed_consts {
            return format!("u.{k}k[{}]", slot(&mut self.out.constants, index as u16));
        }
        match rel {
            Rel::None => format!("u.{k}k[{index}]"),
            Rel::Loop => format!("u.{k}k[({index} + {}) & 511]", self.al),
            Rel::A0 => format!("u.{k}k[({index} + a0) & 511]"),
        }
    }

    /// The components `comps` of an operand.
    fn src(&mut self, s: &Src, comps: &[usize]) -> String {
        let base = if s.temp { self.temp(s.index, s.rel == Rel::Loop) } else { self.constant(s.index, s.rel) };
        let swiz: String = comps.iter().map(|&c| COMPS[s.swiz[c] as usize]).collect();
        modified(if swiz == "xyzw" { base } else { format!("{base}.{swiz}") }, s.abs, s.neg)
    }

    fn alu(&mut self, a: &Alu) -> String {
        let mut s = String::new();
        let side = (20..=27).contains(&a.vop) || a.vop == 29;
        let vector = a.vmask != 0 || side;
        let scalar = a.sop != 50;
        const ALL: &[usize] = &[0, 1, 2, 3];
        if vector {
            for (n, name) in [(0, "a"), (1, "b"), (2, "c")] {
                let text = self.src(&a.src[n], ALL);
                let _ = write!(s, "let {name} = {text}; ");
            }
        }
        if scalar {
            // The second operand can be a register beside the constant.
            let x = self.src(&a.src[2], &[3]);
            let y = if (42..=47).contains(&a.sop) {
                let r = self.temp(a.sreg, false);
                modified(format!("{r}.{}", COMPS[a.sreg_comp as usize]), a.src[2].abs, a.src[2].neg)
            } else {
                self.src(&a.src[2], &[0])
            };
            let _ = write!(s, "let x = {x}; let y = {y}; let q = ps; ");
        }
        // Everything is read before anything is written.
        if vector {
            s += &self.vector(a.vop);
            if a.vclamp {
                s += "v = clamp(v, vec4f(0.0), vec4f(1.0)); ";
            }
        }
        if scalar {
            s += &self.scalar(a.sop);
        }
        if a.sclamp {
            s += "ps = clamp(ps, 0.0, 1.0); ";
        }
        if a.export {
            let Some(dst) = self.export(a.vdst) else { return s };
            if self.sh.stores && a.vdst as usize == export::MEM_ADDR {
                let _ = write!(s, "send_{}(); ", self.k);
            } else if self.sh.stores && export::MEMORY.contains(&(a.vdst as usize)) && a.vmask | a.smask | a.ones | a.zeros != 0 {
                let _ = write!(s, "m_has |= {}u; ", 1 << (a.vdst as usize - export::MEM_ADDR - 1));
            }
            for (c, comp) in COMPS.iter().enumerate() {
                let bit = 1 << c;
                let value = if a.vmask & bit != 0 {
                    format!("v.{comp}")
                } else if a.smask & bit != 0 {
                    "ps".into()
                } else if a.ones & bit != 0 {
                    "1.0".into()
                } else if a.zeros & bit != 0 {
                    "0.0".into()
                } else {
                    continue;
                };
                let _ = write!(s, "{dst}.{} = {value}; ", COMPS[c]);
            }
            return s;
        }
        if a.vmask != 0 {
            let dst = self.temp(a.vdst, a.vdst_rel);
            if a.vmask == 15 {
                let _ = write!(s, "{dst} = v; ");
            } else {
                for c in (0..4).filter(|c| a.vmask >> c & 1 != 0) {
                    let _ = write!(s, "{dst}.{0} = v.{0}; ", COMPS[c]);
                }
            }
        }
        if a.smask != 0 {
            let dst = self.temp(a.sdst, a.sdst_rel);
            for c in (0..4).filter(|c| a.smask >> c & 1 != 0) {
                let _ = write!(s, "{dst}.{} = ps; ", COMPS[c]);
            }
        }
        s
    }

    fn export(&self, index: u8) -> Option<String> {
        Some(match (self.k, index as usize) {
            ('v', n @ 0..16) => format!("vo{n}"),
            ('v', export::POSITION) => "v_position".into(),
            ('v', export::POINT_SIZE) => "v_misc".into(),
            (_, export::MEM_ADDR) if self.sh.stores => "m_at".into(),
            (_, n) if self.sh.stores && export::MEMORY.contains(&n) => format!("m_data[{}]", n - export::MEM_ADDR - 1),
            ('p', n @ 0..4) => format!("po{n}"),
            ('p', export::DEPTH) => "p_depth".into(),
            _ => return None,
        })
    }

    fn vector(&mut self, op: u8) -> String {
        let push = |test: &str| {
            format!("var v = vec4f(a.x + 1.0); if a.x == 0.0 && b.x {test} 0.0 {{ v = vec4f(); }} p0 = a.w == 0.0 && b.w {test} 0.0; ")
        };
        let e = match op {
            0 => "a + b",
            1 => "mul4(a, b)",
            2 => "select(b, a, a >= b)",
            3 => "select(b, a, a < b)",
            4 => "vec4f(a == b)",
            5 => "vec4f(a > b)",
            6 => "vec4f(a >= b)",
            7 => "vec4f(a != b)",
            8 => "a - floor(a)",
            9 => "trunc(a)",
            10 => "floor(a)",
            11 => "mul4(a, b) + c",
            12 => "select(c, b, a == vec4f())",
            13 => "select(c, b, a >= vec4f())",
            14 => "select(c, b, a > vec4f())",
            15 => "vec4f(dot4(a, b))",
            16 => "vec4f(dot3(a, b))",
            17 => "vec4f(dot2(a, b) + c.x)",
            18 => "cube(a)",
            19 => "vec4f(max(max(a.x, a.y), max(a.z, a.w)))",
            20 => return push("=="),
            21 => return push("!="),
            22 => return push(">"),
            23 => return push(">="),
            24..=27 => {
                self.out.kills = true;
                let test = ["==", ">", ">=", "!="][op as usize - 24];
                return format!("let hit = any(a {test} b); killed = killed || hit; var v = vec4f(f32(hit)); ");
            }
            28 => "vec4f(1.0, mul1(a.y, b.y), a.z, b.w)",
            29 => return "a0 = to_a0(floor(a.w + 0.5)); var v = select(b, a, a >= b); ".into(),
            _ => "vec4f()",
        };
        format!("var v = {e}; ")
    }

    fn scalar(&mut self, op: u8) -> String {
        let set = |test: &str, other: &str| format!("p0 = {test}; ps = select({other}, 0.0, p0); ");
        let e = match op {
            0 | 44 | 45 => "x + y",
            1 => "x + q",
            2 | 42 | 43 => "mul1(x, y)",
            3 => "mul1(x, q)",
            4 => "mul_prev2(x, y, q)",
            5 => "select(y, x, x >= y)",
            6 => "select(y, x, x < y)",
            7 => "f32(x == 0.0)",
            8 => "f32(x > 0.0)",
            9 => "f32(x >= 0.0)",
            10 => "f32(x != 0.0)",
            11 => "x - floor(x)",
            12 => "trunc(x)",
            13 => "floor(x)",
            14 => "exp2(x)",
            15 => "clamp(log2(x), -MAX, MAX)",
            16 => "log2(x)",
            17 => "clamp(1.0 / x, -MAX, MAX)",
            18 => "select(1.0 / x, 0.0, x == 0.0)",
            19 => "1.0 / x",
            20 => "clamp(inverseSqrt(x), -MAX, MAX)",
            21 => "select(inverseSqrt(x), 0.0, x == 0.0)",
            22 => "inverseSqrt(x)",
            23 => return "a0 = to_a0(floor(x + 0.5)); ps = select(y, x, x >= y); ".into(),
            24 => return "a0 = to_a0(floor(x)); ps = select(y, x, x >= y); ".into(),
            25 | 46 | 47 => "x - y",
            26 => "x - q",
            27 => return set("x == 0.0", "1.0"),
            28 => return set("x != 0.0", "1.0"),
            29 => return set("x > 0.0", "1.0"),
            30 => return set("x >= 0.0", "1.0"),
            31 => return set("x == 1.0", "select(x, 1.0, x == 0.0)"),
            32 => return set("x - 1.0 <= 0.0", "x - 1.0"),
            33 => return "p0 = false; ps = MAX; ".into(),
            34 => return set("x == 0.0", "x"),
            35..=39 => {
                self.out.kills = true;
                let test = ["== 0.0", "> 0.0", ">= 0.0", "!= 0.0", "== 1.0"][op as usize - 35];
                return format!("let gone = x {test}; killed = killed || gone; ps = f32(gone); ");
            }
            40 => "sqrt(x)",
            48 => "sin(x)",
            49 => "cos(x)",
            _ => "q",
        };
        format!("ps = {e}; ")
    }

    /// Write `t`, a fetch result, through a destination swizzle.
    fn write_back(&mut self, dst: u8, rel: bool, swiz: u32) -> String {
        let dst = self.temp(dst, rel);
        let mut s = String::new();
        for (c, name) in COMPS.iter().enumerate() {
            let v = match swiz >> (3 * c) & 7 {
                n @ 0..=3 => format!("t.{}", COMPS[n as usize]),
                4 => "0.0".into(),
                5 => "1.0".into(),
                _ => continue,
            };
            let _ = write!(s, "{dst}.{name} = {v}; ");
        }
        s
    }

    fn vertex(&mut self, v: &VertexFetch) -> String {
        let n = slot(&mut self.out.vertex_fetches, v.constant);
        let mut s = String::new();
        if !v.mini {
            let _ = write!(s, "vertex = {}.{}; ", self.temp(v.src, v.src_rel), COMPS[v.src_comp as usize]);
        }
        let index = if v.round { "floor(vertex + 0.5)" } else { "floor(vertex)" };
        let _ = write!(s, "let f = u.vf[{n}]; let at = f.x + bitcast<u32>(i32({index}) * {} + {}); ", v.stride, v.offset);
        let word = |n: u32| format!("swap(word((at + {n}u) & 0x7FFFFFFu), f.y)");
        let words = match v.format {
            26 | 32 | 34 | 37 => 2,
            57 => 3,
            35 | 38 => 4,
            _ => 1,
        };
        for n in 0..words {
            let _ = write!(s, "let w{n} = {}; ", word(n));
        }
        let int = |w: u32, at: u32, n: u32| {
            let max = |n: u32| ((1u64 << n) - 1) as f64 as f32;
            if v.signed {
                let i = format!("f32(extractBits(bitcast<i32>(w{w}), {at}u, {n}u))");
                match (v.integer, v.no_zero) {
                    (true, _) => i,
                    (_, true) => format!("(2.0 * {i} + 1.0) / {}", float(2.0 * max(n - 1) + 1.0)),
                    _ => format!("max({i} / {}, -1.0)", float(max(n - 1))),
                }
            } else {
                let i = format!("f32(extractBits(w{w}, {at}u, {n}u))");
                if v.integer { i } else { format!("{i} / {}", float(max(n))) }
            }
        };
        let f = |n: u32| format!("bitcast<f32>(w{n})");
        let h = |w: u32, at: u32| format!("half(w{w} >> {at}u)");
        let (zero, one) = ("0.0".to_string(), "1.0".to_string());
        let e: [String; 4] = match v.format {
            6 => [int(0, 0, 8), int(0, 8, 8), int(0, 16, 8), int(0, 24, 8)],
            7 => [int(0, 0, 10), int(0, 10, 10), int(0, 20, 10), int(0, 30, 2)],
            16 => [int(0, 0, 11), int(0, 11, 11), int(0, 22, 10), one],
            17 => [int(0, 0, 10), int(0, 10, 11), int(0, 21, 11), one],
            25 => [int(0, 0, 16), int(0, 16, 16), zero, one],
            26 => [int(0, 0, 16), int(0, 16, 16), int(1, 0, 16), int(1, 16, 16)],
            31 => [h(0, 0), h(0, 16), zero, one],
            32 => [h(0, 0), h(0, 16), h(1, 0), h(1, 16)],
            33 => [int(0, 0, 32), zero.clone(), zero, one],
            34 => [int(0, 0, 32), int(1, 0, 32), zero, one],
            35 => [int(0, 0, 32), int(1, 0, 32), int(2, 0, 32), int(3, 0, 32)],
            36 => [f(0), zero.clone(), zero, one],
            37 => [f(0), f(1), zero, one],
            38 => [f(0), f(1), f(2), f(3)],
            57 => [f(0), f(1), f(2), one],
            _ => [zero.clone(), zero.clone(), zero, one],
        };
        let scale = if v.exp == 0 { String::new() } else { format!(" * {}", float((v.exp as f32).exp2())) };
        let _ = write!(s, "let t = vec4f({}){scale}; ", e.join(", "));
        s + &self.write_back(v.dst, v.dst_rel, v.dst_swiz)
    }

    fn texture(&mut self, t: &TexFetch) -> String {
        let src = self.temp(t.src, t.src_rel);
        let swiz: String = t.src_swiz.iter().map(|&c| COMPS[c as usize]).collect();
        let mut s = format!("let c = {src}.{swiz}; ");
        match t.op {
            TexOp::SetLod => return s + "lod = c.x; ",
            TexOp::SetGradient(n) => return s + if n == 0 { "gx = c; " } else { "gy = c; " },
            _ => {}
        }
        let k = self.k;
        let n = slot(&mut self.out.textures, t.slot);
        let _ = write!(s, "let i = u.{k}t[{n}]; if (i.flags & 1u) != 0u {{ ");
        let [x, y, z] = t.offset.map(float);
        let offset = format!("vec3f({x}, {y}, {z})");
        let across = if t.unnormalized { "sign(i.across)" } else { "i.across" };
        let slope = if t.register_gradients {
            format!("level(gx * {across}, gy * {across})")
        } else if k == 'v' {
            "0.0".into()
        } else {
            format!("slope(c * {across})")
        };
        let e = match t.op {
            TexOp::Sample => {
                let sampler = slot(&mut self.out.samplers, Sampler { slot: t.slot, mag: t.mag, min: t.min, mip: t.mip });
                let mut lod = if t.computed_lod { slope } else { "0.0".into() };
                if t.register_lod {
                    lod += " + lod";
                }
                let kind = if self.volumes >> t.slot & 1 != 0 { "volume" } else { "flat" };
                let nearest = match t.mag {
                    0 => "true",
                    1 => "false",
                    _ => "(i.flags & 32u) != 0u",
                };
                format!(
                    "sample_{kind}({k}t{n}, {k}s{sampler}, i, c, {offset}, {}, {nearest}, {lod} + {})",
                    t.unnormalized,
                    float(t.lod_bias)
                )
            }
            TexOp::Lod => format!("vec4f({slope})"),
            TexOp::Gradients if k == 'p' => "vec4f(dpdxCoarse(c.x), dpdyCoarse(c.x), dpdxCoarse(c.y), dpdyCoarse(c.y))".into(),
            TexOp::Weights => {
                let at = if t.unnormalized { "c" } else { "c * i.size" };
                format!("vec4f(fract({at} + {offset} - 0.5), 0.0)")
            }
            _ => "vec4f()".into(),
        };
        let _ = write!(s, "let t = {e}; ");
        s + &self.write_back(t.dst, t.dst_rel, t.dst_swiz) + "} "
    }
}

fn pred(want: bool) -> &'static str {
    if want { "p0" } else { "!p0" }
}

fn loop_const(id: u8) -> String {
    format!("u.loops[{}].{}", id / 4 & 7, COMPS[id as usize % 4])
}

fn modified(e: String, abs: bool, neg: bool) -> String {
    let e = if abs { format!("abs({e})") } else { e };
    if neg { format!("-{e}") } else { e }
}

fn float(v: f32) -> String {
    format!("{v:?}")
}
