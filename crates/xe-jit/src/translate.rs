//! From a [`Region`] of PowerPC code to Cranelift IR.
//!
//! Registers are read from SSA variables. General and floating-point
//! registers are also stored to the [`Thread`] as they change, which keeps
//! the many ways out of a region short. CR, CA and FPSCR take work to put
//! together, so they are only written back where a region is left: whatever
//! may have changed on some path to there (`dirty`). Loops make that depend
//! on code not translated yet, so a guess is checked at the end and the
//! region translated again if it was too small.
//!
//! Anything unusual (an MMIO address, a missing translation, a NaN) leaves
//! the region before the instruction with [`BAIL`] set; the caller lets the
//! interpreter do that one instruction. Instructions with no translation
//! here call the interpreter from inside the region.

use std::mem::offset_of;

use cranelift_codegen::ir::condcodes::{CondCode, FloatCC, IntCC};
use cranelift_codegen::ir::types::{F32, F64, I8, I8X16, I16, I32, I64};
use cranelift_codegen::ir::{self, AbiParam, AliasRegion, AliasRegionData, InstBuilder, MemFlagsData, Signature, Value};
use cranelift_codegen::isa::{CallConv, TargetFrontendConfig};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use xe_cpu::insn::{Insn, mask64};
use xe_cpu::state::{CHAIN_SIZE, Chain, ERAT_SIZE, FAST_SIZE, Xer, chain_part, chain_slot};
use xe_cpu::{Fast, Thread, irq, msr, spr};

use crate::region::{Block, Budget, Flow, PAGE, Region, displacement, flow};
use crate::{Ctx, Mode, PART};

/// Set in a region's result when the interpreter has to do the next
/// instruction.
pub const BAIL: u64 = 1 << 63;

// What a variable or a bit of a register set stands for.
const FPR: usize = 32;
const LR: usize = 64;
const CTR: usize = 65;
const CA: usize = 66;
const SO: usize = 67;
pub(crate) const CR: usize = 68;
const FPSCR: usize = 76;
const VARS: usize = 77;

type Set = u128;
const CR_SET: Set = 0xFF << CR;

fn var_type(v: usize) -> ir::Type {
    match v {
        FPR..LR => F64,
        CA | SO | CR.. => I32,
        _ => I64,
    }
}

/// SPRs that are nothing but storage, for moves in either direction.
fn spr_storage(n: u32) -> bool {
    matches!(
        n,
        spr::VRSAVE | spr::SPRG0
            ..=spr::SPRG3 | spr::SRR0 | spr::SRR1 | spr::HSRR0 | spr::HSRR1 | spr::HSPRG0 | spr::HSPRG1 | spr::DAR | spr::DSISR
    )
}

/// Whether a write leaves everything a region relies on alone.
pub fn mtspr_is_plain(n: u32) -> bool {
    spr_storage(n) || matches!(n, spr::LR | spr::CTR | spr::XER | spr::DEC | spr::HDEC | spr::TLB_INDEX | spr::TLB_RPN)
}

/// The operands of the last comparison into a CR field, so that a branch
/// on it compares again instead of taking the field apart.
#[derive(Clone, Copy)]
enum Cmp {
    Int { signed: bool, a: Value, b: Value },
    Float { a: Value, b: Value },
}

/// Which way a memory access goes and what is done to the bytes.
#[derive(Clone, Copy)]
pub(crate) struct Access {
    size: u8,
    /// Sign-extend a load.
    sign: bool,
    /// Little-endian (the byte-reversed instructions).
    reversed: bool,
}

pub(crate) const fn plain(size: u8) -> Access {
    Access { size, sign: false, reversed: false }
}

/// An effective address, before it is cut to 32 bits.
#[derive(Clone, Copy)]
pub(crate) struct Ea {
    base: Value,
    plus: Plus,
    /// A host address that is good if it is not zero, and the distance to it.
    near: Option<(Value, i32)>,
}

#[derive(Clone, Copy)]
enum Plus {
    Imm(i64),
    Reg(Value),
}

impl From<Value> for Ea {
    fn from(base: Value) -> Ea {
        Ea { base, plus: Plus::Imm(0), near: None }
    }
}

/// Loads or stores near each other, off a register that keeps its value,
/// whose page was looked up once for all.
#[derive(Clone)]
struct Near {
    ra: usize,
    version: u32,
    write: bool,
    /// The displacements it covers.
    from: i64,
    to: i64,
    /// Host address of the register, or 0 if they are not all in one page
    /// that can be used directly.
    host: Value,
}

/// Most bytes a [`Near`] covers. The further apart its ends are, the more
/// often there is the end of a page in between.
const NEAR: i64 = 512;

/// What FPRF has to be made from.
#[derive(Clone, Copy)]
enum Fprf {
    /// The class of a normal number or zero.
    Class(Value),
    /// The result of a comparison.
    Compared(Value),
}

/// Host addresses, which are filled in when the code is put to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub enum Symbol {
    Read,
    Write,
    Reserve,
    StoreReserved,
    Interp,
    Clock,
    /// The addresses of the page's code, by word.
    Links,
}

pub const SYMBOLS: usize = 7;

/// Marks on two loads in a row that are to become prefetches, which Cranelift
/// does not know. The mark goes on to the end of what the register allocator
/// puts behind them, so they need different ones.
pub const PREFETCH: [u32; 2] = [1, 2];

/// Make a prefetch of the load of a byte that `code` starts with.
pub fn make_prefetch(code: &mut [u8]) {
    let rex = (code[0] & 0xF0 == 0x40) as usize;
    let [escape, opcode, modrm, ..] = &mut code[rex..] else { panic!("no load") };
    // movzx
    assert_eq!((*escape, *opcode), (0x0F, 0xB6));
    *opcode = 0x18;
    // To all levels: prefetcht0.
    *modrm = *modrm & !0x38 | 1 << 3;
}

pub struct Input<'a> {
    pub words: &'a [u32; PAGE],
    pub region: &'a Region,
    /// Effective address of the page.
    pub page: u64,
    pub mode: Mode,
    pub call_conv: CallConv,
    pub frontend: TargetFrontendConfig,
}

/// Translate into `func` (empty on entry).
pub fn translate(func: &mut ir::Function, fctx: &mut FunctionBuilderContext, input: &Input) {
    let mut guess = vec![0 as Set; input.region.blocks.len()];
    loop {
        func.clear();
        func.signature = region_signature();
        if !build(func, fctx, input, &mut guess) {
            return;
        }
    }
}

/// This one has no registers that a region would have to save. Cranelift's
/// verifier does not know that tail calls work with it, too, when the
/// signatures are the same.
const REGION: CallConv = if cfg!(debug_assertions) { CallConv::Tail } else { CallConv::Winch };

/// How far the pointer to the thread is moved, so that an offset of one
/// signed byte reaches the first 256 bytes.
const BIAS: i32 = 128;

/// The offset of a field, given that in the thread.
pub(crate) const fn field(at: usize) -> i32 {
    at as i32 - BIAS
}

/// Thread (moved by [`BIAS`]), context, the region's address (for [`miss`])
/// -> 0 or [`BAIL`]. Regions go on to each other by tail calls.
fn region_signature() -> Signature {
    let mut s = Signature::new(REGION);
    s.params.extend([AbiParam::new(I64); 3]);
    s.returns.push(AbiParam::new(I64));
    s
}

/// The way in from Rust: [`region_signature`] with the region in front.
pub fn enter(func: &mut ir::Function, fctx: &mut FunctionBuilderContext, call_conv: CallConv, frontend: TargetFrontendConfig) {
    func.signature = Signature::new(call_conv);
    func.signature.params.extend([AbiParam::new(I64); 3]);
    func.signature.returns.push(AbiParam::new(I64));
    let mut b = FunctionBuilder::new(func, fctx);
    let start = b.create_block();
    b.append_block_params_for_function_params(start);
    b.switch_to_block(start);
    let [code, thread, ctx] = *b.block_params(start) else { unreachable!() };
    let sig = b.import_signature(region_signature());
    let zero = b.ins().iconst(I64, 0);
    let thread = b.ins().iadd_imm_s(thread, BIAS as i64);
    let call = b.ins().call_indirect(sig, code, &[thread, ctx, zero]);
    let n = b.inst_results(call)[0];
    b.ins().return_(&[n]);
    b.seal_all_blocks();
    b.finalize(frontend);
}

/// What stands in for a region that is not compiled: leave for its address.
pub fn miss(func: &mut ir::Function, fctx: &mut FunctionBuilderContext, frontend: TargetFrontendConfig) {
    func.signature = region_signature();
    let mut b = FunctionBuilder::new(func, fctx);
    let start = b.create_block();
    b.append_block_params_for_function_params(start);
    b.switch_to_block(start);
    let [thread, _, pc] = *b.block_params(start) else { unreachable!() };
    b.ins().store(MemFlagsData::trusted(), pc, thread, field(offset_of!(Thread, pc)));
    let none = b.ins().iconst(I64, 0);
    b.ins().return_(&[none]);
    b.seal_all_blocks();
    b.finalize(frontend);
}

/// What is known where a block begins or goes on.
#[derive(Clone)]
struct Known {
    /// General and floating-point registers, LR and CTR. The thread always
    /// has them, too.
    regs: [Option<Value>; CA],
    cmp: [Option<Cmp>; 8],
    /// Floating-point registers that hold a single, as that: 32 bits of
    /// either kind.
    single: [Option<Value>; 32],
    near: Vec<Near>,
    /// Counts changes to each general register.
    version: [u32; 32],
}

/// Where to go on outside the region.
enum Target {
    Fixed(u64),
    Found(Value),
}

enum Ahead {
    Many,
    One(Option<Known>),
}

impl Default for Known {
    fn default() -> Known {
        Known { regs: [None; CA], cmp: [None; 8], single: [None; 32], near: Vec::new(), version: [0; 32] }
    }
}

pub(crate) struct Tr<'a, 'b> {
    pub b: FunctionBuilder<'b>,
    pub input: &'a Input<'a>,
    vars: [Variable; VARS],
    budget: Budget,
    pub thread: Value,
    ctx: Value,
    fast: Value,
    /// Variables anything refers to.
    touched: Set,
    dirty: Set,
    known: Known,
    /// The same for blocks only one other leads to.
    ahead: Vec<Ahead>,
    /// FPSCR is out of date by this much.
    fprf: Option<Fprf>,
    /// Where the block ends.
    end: usize,
    /// Word of the page and instructions the budget has not been charged for.
    at: usize,
    done: u64,
    state: AliasRegion,
    pub vectors: AliasRegion,
    sig_mem: ir::SigRef,
    sig_interp: ir::SigRef,
    sig_region: ir::SigRef,
    symbols: [Option<ir::GlobalValue>; SYMBOLS],
}

/// Returns whether `guess` was too small (it has been enlarged).
fn build(func: &mut ir::Function, fctx: &mut FunctionBuilderContext, input: &Input, guess: &mut [Set]) -> bool {
    let mut b = FunctionBuilder::new(func, fctx);
    let state = b.func.dfg.alias_regions.insert(AliasRegionData { user_id: 1, description: "thread".into() });
    let vectors = b.func.dfg.alias_regions.insert(AliasRegionData { user_id: 2, description: "vectors".into() });
    let mut sig = Signature::new(input.call_conv);
    sig.params.extend([AbiParam::new(I64); 4]);
    sig.returns.push(AbiParam::new(I32));
    let sig_mem = b.import_signature(sig);
    let mut sig = Signature::new(input.call_conv);
    sig.params.extend([AbiParam::new(I64), AbiParam::new(I32)]);
    sig.returns.push(AbiParam::new(I32));
    let sig_interp = b.import_signature(sig);
    let sig_region = b.import_signature(region_signature());

    let vars = std::array::from_fn(|v| b.declare_var(var_type(v)));
    let start = b.create_block();
    b.append_block_params_for_function_params(start);
    b.switch_to_block(start);
    let [thread, ctx, _] = *b.block_params(start) else { unreachable!() };
    let fast = b.ins().load(
        I64,
        MemFlagsData::trusted().with_readonly(true).with_alias_region(Some(state)),
        thread,
        field(offset_of!(Thread, fast)),
    );
    // Filled in last, when it is known which registers are used.
    let loads = b.create_block();
    b.ins().jump(loads, &[]);

    let sources = input.region.sources(input.words, input.mode.real_mode_fetch());
    let mut t = Tr {
        b,
        input,
        vars,
        budget: Budget::new(&input.region.blocks, &sources),
        thread,
        ctx,
        fast,
        touched: 0,
        dirty: 0,
        known: Known::default(),
        ahead: sources.iter().enumerate().map(|(k, from)| if k != 0 && from.len() == 1 { Ahead::One(None) } else { Ahead::Many }).collect(),
        fprf: None,
        end: 0,
        at: 0,
        done: 0,
        state,
        vectors,
        sig_mem,
        sig_interp,
        sig_region,
        symbols: [None; SYMBOLS],
    };
    let blocks: Vec<ir::Block> = input.region.blocks.iter().map(|_| t.b.create_block()).collect();
    let mut again = false;
    let mut edges = Vec::new();
    for (k, block) in input.region.blocks.iter().enumerate() {
        t.b.switch_to_block(blocks[k]);
        t.dirty = guess[k];
        t.known = match &mut t.ahead[k] {
            Ahead::One(known) => known.take().unwrap_or_default(),
            Ahead::Many => Known::default(),
        };
        t.block(k, block, &blocks, &mut edges);
        for (to, dirty) in edges.drain(..) {
            if dirty & !guess[to] != 0 {
                guess[to] |= dirty;
                again = true;
            }
        }
    }
    t.b.switch_to_block(loads);
    for v in 0..VARS {
        if t.touched >> v & 1 != 0 {
            let x = t.load_var(v);
            t.b.def_var(vars[v], x);
        }
    }
    t.b.ins().jump(blocks[0], &[]);
    t.b.seal_all_blocks();
    t.b.finalize(input.frontend);
    again
}

fn thread_offset(v: usize) -> i32 {
    field(match v {
        0..FPR => offset_of!(Thread, gpr) + 8 * v,
        FPR..LR => offset_of!(Thread, fpr) + 8 * (v - FPR),
        LR => offset_of!(Thread, lr),
        CTR => offset_of!(Thread, ctr),
        CA => offset_of!(Thread, xer) + offset_of!(Xer, ca),
        SO => offset_of!(Thread, xer) + offset_of!(Xer, so),
        FPSCR => offset_of!(Thread, fpscr),
        _ => offset_of!(Thread, cr),
    })
}

impl Tr<'_, '_> {
    // ---- registers -----------------------------------------------------

    fn state_flags(&self) -> MemFlagsData {
        MemFlagsData::trusted().with_alias_region(Some(self.state))
    }

    fn load_var(&mut self, v: usize) -> Value {
        let (f, at) = (self.state_flags(), thread_offset(v));
        match v {
            CA | SO => self.b.ins().uload8(I32, f, self.thread, at),
            CR..FPSCR => {
                let cr = self.b.ins().load(I32, f, self.thread, at);
                self.cr_part(cr, v - CR)
            }
            _ => self.b.ins().load(var_type(v), f, self.thread, at),
        }
    }

    /// Field `f` of a whole CR.
    fn cr_part(&mut self, cr: Value, f: usize) -> Value {
        let x = self.b.ins().ushr_imm_u(cr, 28 - 4 * f as i64);
        if f == 0 { x } else { self.b.ins().band_imm_u(x, 0xF) }
    }

    pub fn get(&mut self, v: usize) -> Value {
        if v == FPSCR && self.fprf.is_some() {
            let x = self.fpscr();
            self.set(FPSCR, x);
            return x;
        }
        if v < CA {
            if let Some(x) = self.known.regs[v] {
                return x;
            }
            let x = self.load_var(v);
            self.known.regs[v] = Some(x);
            return x;
        }
        self.touched |= 1 << v;
        self.b.use_var(self.vars[v])
    }

    pub fn set(&mut self, v: usize, x: Value) {
        self.forget(v);
        if v < CA {
            let f = self.state_flags();
            self.b.ins().store(f, x, self.thread, thread_offset(v));
            self.known.regs[v] = Some(x);
        } else {
            self.touched |= 1 << v;
            self.dirty |= 1 << v;
            self.b.def_var(self.vars[v], x);
        }
    }

    /// Nothing that was known about a register's value holds any more.
    fn forget(&mut self, v: usize) {
        if v < CA {
            self.known.regs[v] = None;
        }
        match v {
            0..FPR => self.known.version[v] += 1,
            FPR..LR => self.known.single[v - FPR] = None,
            CR..FPSCR => self.known.cmp[v - CR] = None,
            FPSCR => self.fprf = None,
            _ => {}
        }
    }

    /// Bring FPSCR up to date.
    fn settle(&mut self) {
        if self.fprf.is_some() {
            self.get(FPSCR);
        }
    }

    /// FPSCR as it should be by now.
    fn fpscr(&mut self) -> Value {
        self.touched |= 1 << FPSCR;
        let old = self.b.use_var(self.vars[FPSCR]);
        let (class, bits) = match self.fprf {
            None => return old,
            Some(Fprf::Compared(c)) => (c, 0xF000),
            Some(Fprf::Class(r)) => (self.class(r), 0x7_F000u32),
        };
        let old = self.b.ins().band_imm_u(old, !bits as i64);
        let class = self.b.ins().ishl_imm_u(class, 12);
        self.b.ins().bor(old, class)
    }

    fn fpr(&mut self, r: usize) -> Value {
        self.get(FPR + r)
    }

    /// RA as a base address: 0 means zero.
    pub fn base(&mut self, i: Insn) -> Value {
        if i.ra() == 0 { self.imm(0) } else { self.get(i.ra()) }
    }

    pub fn imm(&mut self, v: i64) -> Value {
        self.b.ins().iconst(I64, v)
    }

    fn symbol(&mut self, s: Symbol) -> Value {
        let g = *self.symbols[s as usize].get_or_insert_with(|| {
            let name = self.b.func.declare_imported_user_function(ir::UserExternalName::new(0, s as u32));
            let name = ir::ExternalName::user(name);
            self.b.func.create_global_value(ir::GlobalValueData::Symbol { name, offset: 0.into(), colocated: false, tls: false })
        });
        self.b.ins().symbol_value(I64, g)
    }

    pub fn imm32(&mut self, v: i64) -> Value {
        self.b.ins().iconst(I32, v)
    }

    /// Store the registers in `dirty` to the thread.
    fn write_back(&mut self, dirty: Set) {
        let f = self.state_flags();
        for v in 0..VARS {
            if dirty >> v & 1 == 0 || CR_SET >> v & 1 != 0 {
                continue;
            }
            // A way out must not change what is known on the way on.
            let x = if v == FPSCR { self.fpscr() } else { self.get(v) };
            if matches!(v, CA | SO) {
                self.b.ins().istore8(f, x, self.thread, thread_offset(v));
            } else {
                self.b.ins().store(f, x, self.thread, thread_offset(v));
            }
        }
        if dirty & CR_SET != 0 {
            let cr = self.whole_cr(dirty);
            self.b.ins().store(f, cr, self.thread, field(offset_of!(Thread, cr)));
        }
    }

    /// CR as mfcr reads it, given which fields may differ from the thread's.
    fn whole_cr(&mut self, dirty: Set) -> Value {
        let mut keep = u32::MAX;
        let mut all = None;
        for f in 0..8 {
            if dirty >> (CR + f) & 1 != 0 {
                keep &= !(0xF000_0000 >> (4 * f));
                let x = self.get(CR + f);
                let x = self.b.ins().ishl_imm_u(x, 28 - 4 * f as i64);
                all = Some(match all {
                    Some(a) => self.b.ins().bor(a, x),
                    None => x,
                });
            }
        }
        if keep == 0 {
            return all.unwrap();
        }
        let f = self.state_flags();
        let old = self.b.ins().load(I32, f, self.thread, field(offset_of!(Thread, cr)));
        match all {
            Some(a) => {
                let old = self.b.ins().band_imm_u(old, keep as i64);
                self.b.ins().bor(old, a)
            }
            None => old,
        }
    }

    // ---- control flow --------------------------------------------------

    fn ea_mask(&mut self, x: Value) -> Value {
        if self.input.mode.sf() { x } else { self.b.ins().band_imm_u(x, 0xFFFF_FFFF) }
    }

    fn pc_of(&self, word: i64) -> u64 {
        let pc = self.input.page.wrapping_add((word * 4) as u64);
        if self.input.mode.sf() { pc } else { pc & 0xFFFF_FFFF }
    }

    fn store_pc(&mut self, pc: Value) {
        let f = self.state_flags();
        self.b.ins().store(f, pc, self.thread, field(offset_of!(Thread, pc)));
    }

    /// Leave the region for `pc`, `done` instructions into the block.
    fn leave(&mut self, pc: Value, done: u64, flags: u64) {
        self.write_back(self.dirty);
        self.store_pc(pc);
        self.charge(done);
        let flags = self.imm(flags as i64);
        self.b.ins().return_(&[flags]);
    }

    fn charge(&mut self, n: u64) {
        if n != 0 {
            let (f, at) = (MemFlagsData::trusted(), offset_of!(Ctx, left) as i32);
            let left = self.b.ins().load(I32, f, self.ctx, at);
            let left = self.b.ins().iadd_imm_s(left, -(n as i64));
            self.b.ins().store(f, left, self.ctx, at);
        }
    }

    /// Go on at `pc` outside the region: straight to its code if that is
    /// known, back to the caller otherwise.
    fn chain(&mut self, pc: Target, done: u64) {
        self.write_back(self.dirty);
        self.charge(done);
        let f = self.state_flags();
        let table = self.b.ins().load(I64, f.with_readonly(true), self.thread, field(offset_of!(Thread, chain)));
        const SIZE: usize = size_of::<Chain>();
        let generations = offset_of!(Thread, chain_gen);
        let (pc, entry, at, generation, page) = match pc {
            Target::Fixed(pc) => {
                let at = SIZE * chain_slot(pc, self.input.mode.0);
                (self.imm(pc as i64), table, at, self.thread, 8 * ((pc >> 12) as usize & (ERAT_SIZE - 1)))
            }
            Target::Found(pc) => {
                let slot = self.b.ins().ishl_imm_u(pc, 3);
                let slot = self.b.ins().band_imm_u(slot, ((CHAIN_SIZE - 1) * SIZE) as i64);
                let slot = self.b.ins().bxor_imm_u(slot, (chain_part(self.input.mode.0) * SIZE) as i64);
                let page = self.b.ins().ushr_imm_u(pc, 12 - 3);
                let page = self.b.ins().band_imm_u(page, ((ERAT_SIZE - 1) << 3) as i64);
                (pc, self.b.ins().iadd(table, slot), 0, self.b.ins().iadd(self.thread, page), 0)
            }
        };
        let tag = self.b.ins().load(I64, f, generation, field(generations + page));
        let tag = self.b.ins().bor_imm_u(tag, self.input.mode.0 as i64);
        let its_tag = self.b.ins().load(I64, f, entry, (at + offset_of!(Chain, tag)) as i32);
        let its_pc = self.b.ins().load(I64, f, entry, (at + offset_of!(Chain, pc)) as i32);
        let a = self.b.ins().bxor(tag, its_tag);
        let b = self.b.ins().bxor(pc, its_pc);
        let miss = self.b.ins().bor(a, b);
        let (out, on) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(out);
        self.b.ins().brif(miss, out, &[], on, &[]);
        self.b.switch_to_block(out);
        self.store_pc(pc);
        let none = self.imm(0);
        self.b.ins().return_(&[none]);
        self.b.switch_to_block(on);
        let code = self.b.ins().load(I64, f, entry, (at + offset_of!(Chain, code)) as i32);
        self.b.ins().return_call_indirect(self.sig_region, code, &[self.thread, self.ctx, pc]);
    }

    /// The same for a word of this page. Being here means its translation
    /// holds, so nothing has to be checked.
    fn link(&mut self, word: usize, done: u64) {
        self.write_back(self.dirty);
        self.charge(done);
        let pc = self.imm(self.pc_of(word as i64) as i64);
        let links = self.symbol(Symbol::Links);
        let code = self.b.ins().load(I64, MemFlagsData::trusted(), links, 8 * word as i32);
        self.b.ins().return_call_indirect(self.sig_region, code, &[self.thread, self.ctx, pc]);
    }

    /// Leave before the current instruction, which the interpreter must do.
    fn bail(&mut self) {
        let pc = self.imm(self.pc_of(self.at as i64) as i64);
        self.leave(pc, self.done, BAIL);
    }

    /// Bail if `cond` is nonzero.
    pub fn bail_if(&mut self, cond: Value) {
        let (out, on) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(out);
        self.b.ins().brif(cond, out, &[], on, &[]);
        self.b.switch_to_block(out);
        self.bail();
        self.b.switch_to_block(on);
    }

    fn block(&mut self, k: usize, block: &Block, blocks: &[ir::Block], edges: &mut Vec<(usize, Set)>) {
        let before = self.budget.before[k] as u64;
        let len = before + block.len as u64;
        self.at = block.start;
        self.end = block.start + block.len;
        self.done = before;
        if before == 0 {
            let left = self.b.ins().load(I32, MemFlagsData::trusted(), self.ctx, offset_of!(Ctx, left) as i32);
            let short = self.b.ins().icmp_imm_s(IntCC::SignedLessThan, left, self.budget.cover[k] as i64);
            let (out, on) = (self.b.create_block(), self.b.create_block());
            self.b.set_cold_block(out);
            self.b.ins().brif(short, out, &[], on, &[]);
            self.b.switch_to_block(out);
            let pc = self.imm(self.pc_of(block.start as i64) as i64);
            self.leave(pc, 0, 0);
            self.b.switch_to_block(on);
        }

        for k in 0..block.len {
            self.at = block.start + k;
            self.done = before + k as u64;
            let w = self.input.words[self.at];
            let i = Insn(w);
            let flow = flow(self.at, w, self.input.mode.real_mode_fetch());
            if flow != Flow::Next {
                self.settle();
            }
            match flow {
                Flow::Next => {
                    if !self.insn(i) {
                        self.interpret(i, false);
                    }
                }
                Flow::Jump(_) => {
                    let target = self.target(i);
                    if i.lk() {
                        let next = self.imm(self.pc_of(self.at as i64 + 1) as i64);
                        self.set(LR, next);
                    }
                    self.go(target, len, blocks, edges);
                    return;
                }
                Flow::Branch(_) => {
                    let cond = self.condition(i);
                    if i.lk() {
                        let next = self.imm(self.pc_of(self.at as i64 + 1) as i64);
                        self.set(LR, next);
                    }
                    let target = self.target(i);
                    let (yes, no) = (self.b.create_block(), self.b.create_block());
                    self.b.ins().brif(cond, yes, &[], no, &[]);
                    self.b.switch_to_block(yes);
                    self.go(target, len, blocks, edges);
                    self.b.switch_to_block(no);
                    self.go(Ok(self.at as i64 + 1), len, blocks, edges);
                    return;
                }
                Flow::MaybeLeave | Flow::Leave if i.opcd() == 19 && matches!(i.xo10(), 16 | 528) => {
                    let to = self.get(if i.xo10() == 16 { LR } else { CTR });
                    if i.xo10() == 528 && i.bo() & 4 == 0 {
                        self.interpret(i, true);
                        return;
                    }
                    let always = i.bo() & 0x14 == 0x14;
                    let cond = (!always).then(|| self.condition(i));
                    if i.lk() {
                        let next = self.imm(self.pc_of(self.at as i64 + 1) as i64);
                        self.set(LR, next);
                    }
                    let no = cond.map(|cond| {
                        let (yes, no) = (self.b.create_block(), self.b.create_block());
                        self.b.ins().brif(cond, yes, &[], no, &[]);
                        self.b.switch_to_block(yes);
                        no
                    });
                    let to = self.b.ins().band_imm_s(to, -4);
                    let to = self.ea_mask(to);
                    self.chain(Target::Found(to), len);
                    if let Some(no) = no {
                        self.b.switch_to_block(no);
                        self.go(Ok(self.at as i64 + 1), len, blocks, edges);
                    }
                    return;
                }
                Flow::MaybeLeave | Flow::Leave if i.opcd() == 31 && i.xo10() == 444 => {
                    let r = self.get(i.rt());
                    self.record(i, r);
                    let (f, one) = (self.state_flags(), self.b.ins().iconst(I8, 1));
                    self.b.ins().store(f, one, self.thread, field(offset_of!(Thread, yield_hint)));
                    let pc = self.imm(self.pc_of(self.at as i64 + 1) as i64);
                    self.leave(pc, len, 0);
                    return;
                }
                Flow::MaybeLeave | Flow::Leave => {
                    self.interpret(i, true);
                    return;
                }
            }
        }
        self.settle();
        self.go(Ok((block.start + block.len) as i64), len, blocks, edges);
    }

    /// A direct branch's target: a word of the page (or near it), or an
    /// absolute address.
    fn target(&self, i: Insn) -> Result<i64, u64> {
        if i.aa() { Err(displacement(i) as u64) } else { Ok(self.at as i64 + displacement(i) / 4) }
    }

    /// Continue at `to`, inside the region if it has a block there.
    fn go(&mut self, to: Result<i64, u64>, len: u64, blocks: &[ir::Block], edges: &mut Vec<(usize, Set)>) {
        let inside = match to {
            Ok(w) if (0..PAGE as i64).contains(&w) => self.input.region.at[w as usize],
            _ => None,
        };
        if let Some(k) = inside {
            if self.budget.before[k as usize] == 0 {
                self.charge(len);
            }
            edges.push((k as usize, self.dirty));
            if let Ahead::One(known) = &mut self.ahead[k as usize] {
                *known = Some(self.known.clone());
            }
            self.b.ins().jump(blocks[k as usize], &[]);
            return;
        }
        let pc = match to {
            Ok(w) if (0..PAGE as i64).contains(&w) => return self.link(w as usize, len),
            Ok(w) => self.pc_of(w),
            Err(a) if self.input.mode.sf() => a,
            Err(a) => a & 0xFFFF_FFFF,
        };
        self.chain(Target::Fixed(pc), len);
    }

    /// Whether a conditional branch is taken; counts CTR down.
    fn condition(&mut self, i: Insn) -> Value {
        let bo = i.bo();
        let ctr_ok = (bo & 4 == 0).then(|| {
            let ctr = self.get(CTR);
            let ctr = self.b.ins().iadd_imm_s(ctr, -1);
            self.set(CTR, ctr);
            let ctr = self.ea_mask(ctr);
            let cc = if bo & 2 != 0 { IntCC::Equal } else { IntCC::NotEqual };
            self.b.ins().icmp_imm_u(cc, ctr, 0)
        });
        let cond_ok = (bo & 0x10 == 0).then(|| self.cr_test(i.bi() as usize, bo & 8 != 0));
        match (ctr_ok, cond_ok) {
            (Some(a), Some(b)) => self.b.ins().band(a, b),
            (Some(a), None) | (None, Some(a)) => a,
            (None, None) => self.b.ins().iconst(I8, 1),
        }
    }

    /// Whether CR bit `bit` equals `want`.
    fn cr_test(&mut self, bit: usize, want: bool) -> Value {
        if let Some(c) = self.known.cmp[bit / 4] {
            match c {
                Cmp::Int { signed, a, b } => {
                    let cc = if signed {
                        [IntCC::SignedLessThan, IntCC::SignedGreaterThan, IntCC::Equal]
                    } else {
                        [IntCC::UnsignedLessThan, IntCC::UnsignedGreaterThan, IntCC::Equal]
                    };
                    if let Some(&cc) = cc.get(bit % 4) {
                        let cc = if want { cc } else { cc.complement() };
                        return self.b.ins().icmp(cc, a, b);
                    }
                }
                Cmp::Float { a, b } => {
                    let cc = [FloatCC::LessThan, FloatCC::GreaterThan, FloatCC::Equal];
                    if let Some(&cc) = cc.get(bit % 4) {
                        let cc = if want { cc } else { cc.complement() };
                        return self.b.ins().fcmp(cc, a, b);
                    }
                }
            }
        }
        let f = self.get(CR + bit / 4);
        let x = self.b.ins().band_imm_u(f, 8 >> (bit % 4));
        self.b.ins().icmp_imm_u(if want { IntCC::NotEqual } else { IntCC::Equal }, x, 0)
    }

    /// CR bit as 0 or 1.
    fn cr_bit(&mut self, bit: usize) -> Value {
        let f = self.get(CR + bit / 4);
        let x = self.b.ins().ushr_imm_u(f, 3 - (bit % 4) as i64);
        self.b.ins().band_imm_u(x, 1)
    }

    fn compare(&mut self, field: usize, signed: bool, a: Value, b: Value) {
        let (lt, gt) =
            if signed { (IntCC::SignedLessThan, IntCC::SignedGreaterThan) } else { (IntCC::UnsignedLessThan, IntCC::UnsignedGreaterThan) };
        let lt = self.b.ins().icmp(lt, a, b);
        let gt = self.b.ins().icmp(gt, a, b);
        let c = self.three_way(lt, gt);
        let so = self.get(SO);
        let c = self.b.ins().bor(c, so);
        self.set(CR + field, c);
        self.known.cmp[field] = Some(Cmp::Int { signed, a, b });
    }

    fn three_way(&mut self, lt: Value, gt: Value) -> Value {
        let (l, g, e) = (self.imm32(8), self.imm32(4), self.imm32(2));
        let x = self.b.ins().select(gt, g, e);
        self.b.ins().select(lt, l, x)
    }

    /// The record form's comparison of a result with zero.
    fn record(&mut self, i: Insn, r: Value) {
        if i.rc() {
            self.record_always(r);
        }
    }

    fn record_always(&mut self, r: Value) {
        if self.input.mode.sf() {
            let z = self.imm(0);
            self.compare(0, true, r, z);
        } else {
            let r = self.low(r);
            let z = self.imm32(0);
            self.compare(0, true, r, z);
        }
    }

    pub fn low(&mut self, x: Value) -> Value {
        self.b.ins().ireduce(I32, x)
    }

    fn zext(&mut self, x: Value) -> Value {
        self.b.ins().uextend(I64, x)
    }

    fn sext(&mut self, x: Value) -> Value {
        self.b.ins().sextend(I64, x)
    }

    // ---- the interpreter -----------------------------------------------

    /// Have the interpreter run `i`. `last` ends the region there.
    fn interpret(&mut self, i: Insn, last: bool) {
        self.settle();
        // It may change translations, too.
        self.known.near.clear();
        self.write_back(self.dirty);
        self.dirty = 0;
        let pc = self.imm(self.pc_of(self.at as i64) as i64);
        self.store_pc(pc);
        let f = self.symbol(Symbol::Interp);
        let w = self.imm32(i.0 as i64);
        let call = self.b.ins().call_indirect(self.sig_interp, f, &[self.ctx, w]);
        let status = self.b.inst_results(call)[0];
        let on = (!last).then(|| {
            let (out, on) = (self.b.create_block(), self.b.create_block());
            self.b.set_cold_block(out);
            self.b.ins().brif(status, out, &[], on, &[]);
            self.b.switch_to_block(out);
            on
        });
        // The interpreter set the pc. A halt does not count.
        self.charge(self.done);
        let ran = self.b.ins().icmp_imm_u(IntCC::NotEqual, status, 2);
        let ran = self.b.ins().uextend(I32, ran);
        let (f, at) = (MemFlagsData::trusted(), offset_of!(Ctx, left) as i32);
        let left = self.b.ins().load(I32, f, self.ctx, at);
        let left = self.b.ins().isub(left, ran);
        self.b.ins().store(f, left, self.ctx, at);
        let none = self.imm(0);
        self.b.ins().return_(&[none]);
        let Some(on) = on else { return };
        self.b.switch_to_block(on);
        for v in 0..VARS {
            if clobbers(i) >> v & 1 != 0 {
                self.forget(v);
                if v >= CA {
                    let x = self.load_var(v);
                    self.touched |= 1 << v;
                    self.b.def_var(self.vars[v], x);
                }
            }
        }
    }

    // ---- memory --------------------------------------------------------

    /// RA plus a displacement. `write`: it is for a store.
    fn displaced(&mut self, i: Insn, disp: i64, size: i64, write: bool) -> Ea {
        let base = self.base(i);
        let near = if i.ra() == 0 { None } else { self.near(i.ra(), disp, size, write) };
        Ea { base, plus: Plus::Imm(disp), near: near.map(|h| (h, disp as i32)) }
    }

    /// RA plus RB.
    fn indexed(&mut self, i: Insn) -> Ea {
        let (base, b) = (self.base(i), self.get(i.rb()));
        Ea { base, plus: Plus::Reg(b), near: None }
    }

    /// All 64 bits of the sum, for update forms.
    fn whole(&mut self, ea: &Ea) -> Value {
        match ea.plus {
            Plus::Imm(0) => ea.base,
            Plus::Imm(n) => self.b.ins().iadd_imm_s(ea.base, n),
            Plus::Reg(b) => self.b.ins().iadd(ea.base, b),
        }
    }

    /// The address an access uses.
    fn address(&mut self, ea: &Ea) -> Value {
        if self.input.mode.sf() {
            return self.whole(ea);
        }
        let base = self.low(ea.base);
        let sum = match ea.plus {
            Plus::Imm(0) => base,
            Plus::Imm(n) => self.b.ins().iadd_imm_s(base, n),
            Plus::Reg(b) => {
                let b = self.low(b);
                self.b.ins().iadd(base, b)
            }
        };
        self.zext(sum)
    }

    /// The host address of `ra` for an access at `disp`, if others like it
    /// follow or have gone before.
    fn near(&mut self, ra: usize, disp: i64, size: i64, write: bool) -> Option<Value> {
        let version = self.known.version[ra];
        let fits = |n: &&Near| (n.ra, n.version, n.write) == (ra, version, write) && n.from <= disp && disp + size <= n.to;
        if let Some(n) = self.known.near.iter().find(fits) {
            return Some(n.host);
        }
        let (mut from, mut to, mut count) = (disp, disp + size, 0);
        for &w in &self.input.words[self.at..self.end] {
            let i = Insn(w);
            if let Some((d, size, w)) = displacement_form(i)
                && (i.ra(), w) == (ra, write)
                && to.max(d + size) - from.min(d) <= NEAR
            {
                (from, to, count) = (from.min(d), to.max(d + size), count + 1);
            }
            if may_change(i, ra) {
                break;
            }
        }
        if count < 2 {
            return None;
        }
        let base = self.get(ra);
        let ea = self.address(&Ea { base, plus: Plus::Imm(from), near: None });
        let (hit, entry) = self.lookup(ea, to - from, write);
        let f = self.state_flags();
        let add = self.b.ins().load(I64, f, entry, offset_of!(Fast, add) as i32);
        let host = self.b.ins().iadd(ea, add);
        let host = self.b.ins().iadd_imm_s(host, -from);
        let zero = self.imm(0);
        let host = self.b.ins().select(hit, host, zero);
        self.known.near.push(Near { ra, version, write, from, to, host });
        Some(host)
    }

    /// Whether `size` bytes at `ea` are in a page that can be used directly,
    /// and its entry.
    fn lookup(&mut self, ea: Value, size: i64, write: bool) -> (Value, Value) {
        let slot = self.b.ins().ushr_imm_u(ea, 12 - 5);
        let slot = self.b.ins().band_imm_u(slot, ((FAST_SIZE - 1) << 5) as i64);
        let entry = self.b.ins().iadd(self.fast, slot);
        let f = self.state_flags();
        let at = if write { offset_of!(Fast, write) } else { offset_of!(Fast, read) };
        let tag = self.b.ins().load(I64, f, entry, at as i32);
        // An access that runs into the next page has the wrong tag.
        let last = if size > 1 { self.b.ins().iadd_imm_u(ea, size - 1) } else { ea };
        let page = self.b.ins().band_imm_s(last, -0x1000);
        let want = self.b.ins().bor_imm_u(page, self.input.mode.fast_mode() as i64);
        (self.b.ins().icmp(IntCC::Equal, tag, want), entry)
    }

    /// Have the host fetch the 128 bytes around `ea`. Being about the wrong
    /// page does no harm, so nothing is checked.
    fn prefetch(&mut self, ea: &Ea) {
        if !cfg!(target_arch = "x86_64") {
            return;
        }
        let ea = self.address(ea);
        let (_, entry) = self.lookup(ea, 1, false);
        let f = self.state_flags();
        let add = self.b.ins().load(I64, f, entry, offset_of!(Fast, add) as i32);
        let host = self.b.ins().iadd(ea, add);
        let host = self.b.ins().band_imm_s(host, -128);
        for (at, mark) in [0, 64].into_iter().zip(PREFETCH) {
            self.b.set_srcloc(ir::SourceLoc::new(mark));
            self.b.ins().uload8(I64, MemFlagsData::new(), host, at);
        }
        self.b.set_srcloc(ir::SourceLoc::default());
    }

    /// The host address of `ea`. Leaves the current position in the block
    /// where the page is known, with the slow path's still to be filled:
    /// (host address, slow block).
    fn host(&mut self, ea: Value, size: u8, write: bool, cold: bool) -> (Value, ir::Block) {
        let (hit, entry) = self.lookup(ea, size as i64, write);
        let (yes, no) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(no);
        if cold {
            self.b.set_cold_block(yes);
        }
        self.b.ins().brif(hit, yes, &[], no, &[]);
        self.b.switch_to_block(yes);
        let f = self.state_flags();
        let add = self.b.ins().load(I64, f, entry, offset_of!(Fast, add) as i32);
        (self.b.ins().iadd(ea, add), no)
    }

    /// Call `access` with a host address and offset, and leave the current
    /// position where that is not known yet. Nothing if it never is.
    fn if_near(&mut self, ea: &Ea, access: impl FnOnce(&mut Self, Value, i32)) {
        let Some((host, at)) = ea.near else { return };
        let (yes, no) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(no);
        self.b.ins().brif(host, yes, &[], no, &[]);
        self.b.switch_to_block(yes);
        access(self, host, at);
        self.b.switch_to_block(no);
    }

    /// The bytes at `ea` as a zero-extended big-endian (or reversed) value.
    pub fn load(&mut self, ea: impl Into<Ea>, a: Access) -> Value {
        let v = self.load_bytes(ea.into(), a);
        match (a.size, a.sign) {
            (8, _) => v,
            (_, true) => self.sext(v),
            _ => self.zext(v),
        }
    }

    /// The same, but only as wide as it is in memory.
    fn load_bytes(&mut self, ea: Ea, a: Access) -> Value {
        let ty = int_type(a.size);
        let join = self.b.create_block();
        let out = self.b.append_block_param(join, ty);
        let fast = |t: &mut Self, host, at| {
            let raw = t.b.ins().load(ty, MemFlagsData::new().with_notrap(), host, at);
            let v = if a.size > 1 && !a.reversed { t.b.ins().bswap(raw) } else { raw };
            t.b.ins().jump(join, &[v.into()]);
        };
        self.if_near(&ea, fast);
        let at = self.address(&ea);
        let (host, slow) = self.host(at, a.size, false, ea.near.is_some());
        fast(self, host, 0);

        self.b.switch_to_block(slow);
        let zero = self.imm(0);
        self.slow(Symbol::Read, at, a, zero);
        let f = self.state_flags();
        let v = self.b.ins().load(ty, f, self.ctx, offset_of!(Ctx, value) as i32);
        self.b.ins().jump(join, &[v.into()]);
        self.b.switch_to_block(join);
        out
    }

    /// Store the low `size` bytes of `v`.
    pub fn store(&mut self, ea: impl Into<Ea>, a: Access, v: Value) {
        let ea = ea.into();
        let join = self.b.create_block();
        let fast = |t: &mut Self, host, at| {
            let ty = int_type(a.size);
            let x = if t.b.func.dfg.value_type(v) == ty { v } else { t.b.ins().ireduce(ty, v) };
            let x = if a.size > 1 && !a.reversed { t.b.ins().bswap(x) } else { x };
            t.b.ins().store(MemFlagsData::new().with_notrap(), x, host, at);
            t.b.ins().jump(join, &[]);
        };
        self.if_near(&ea, fast);
        let at = self.address(&ea);
        let (host, slow) = self.host(at, a.size, true, ea.near.is_some());
        fast(self, host, 0);
        self.b.switch_to_block(slow);
        let v = if self.b.func.dfg.value_type(v) == I64 { v } else { self.zext(v) };
        self.slow(Symbol::Write, at, a, v);
        self.b.ins().jump(join, &[]);
        self.b.switch_to_block(join);
    }

    /// 16 bytes in memory order from an aligned address.
    pub fn load_quad(&mut self, ea: Value) -> Value {
        let ea = self.address(&ea.into());
        let (host, slow) = self.host(ea, 1, false, false);
        let v = self.b.ins().load(I8X16, MemFlagsData::new().with_notrap(), host, 0);
        let join = self.b.create_block();
        let out = self.b.append_block_param(join, I8X16);
        self.b.ins().jump(join, &[v.into()]);
        self.b.switch_to_block(slow);
        let zero = self.imm(0);
        self.slow(Symbol::Read, ea, plain(16), zero);
        let f = self.state_flags();
        let v = self.b.ins().load(I8X16, f, self.ctx, offset_of!(Ctx, value) as i32);
        self.b.ins().jump(join, &[v.into()]);
        self.b.switch_to_block(join);
        out
    }

    pub fn store_quad(&mut self, ea: Value, v: Value) {
        let ea = self.address(&ea.into());
        let (host, slow) = self.host(ea, 1, true, false);
        self.b.ins().store(MemFlagsData::new().with_notrap(), v, host, 0);
        let join = self.b.create_block();
        self.b.ins().jump(join, &[]);
        self.b.switch_to_block(slow);
        let f = self.state_flags();
        self.b.ins().store(f, v, self.ctx, offset_of!(Ctx, value) as i32);
        let zero = self.imm(0);
        self.slow(Symbol::Write, ea, plain(16), zero);
        self.b.ins().jump(join, &[]);
        self.b.switch_to_block(join);
    }

    /// Store the `n` bytes (1 to 16) of `v` that begin at `from`. They must
    /// not cross a multiple of 16 in memory.
    pub fn store_part(&mut self, ea: Value, v: Value, from: Value, n: Value) {
        let ea = self.address(&ea.into());
        let state = self.state_flags();
        self.b.ins().store(state, v, self.ctx, offset_of!(Ctx, value) as i32);
        let (host, slow) = self.host(ea, 1, true, false);
        let join = self.b.create_block();
        let (at, value) = (self.b.ins().iadd(self.ctx, from), offset_of!(Ctx, value) as i32);
        // Two pieces that may overlap cover every length from the size of
        // one to that of both.
        for ty in [I64, I32] {
            let size = ty.bytes() as i64;
            let (fits, less) = (self.b.create_block(), self.b.create_block());
            let c = self.b.ins().icmp_imm_u(IntCC::UnsignedGreaterThanOrEqual, n, size);
            self.b.ins().brif(c, fits, &[], less, &[]);
            self.b.switch_to_block(fits);
            let last = self.b.ins().iadd_imm_s(n, -size);
            self.copy(ty, at, value, host, last);
            self.b.ins().jump(join, &[]);
            self.b.switch_to_block(less);
        }
        let last = self.b.ins().iadd_imm_s(n, -1);
        self.copy(I8, at, value, host, last);
        let middle = self.b.ins().ushr_imm_u(n, 1);
        self.copy(I8, at, value, host, middle);
        self.b.ins().jump(join, &[]);

        self.b.switch_to_block(slow);
        let how = self.b.ins().bor_imm_u(n, PART as i64);
        self.slow_as(Symbol::Write, ea, how, from);
        self.b.ins().jump(join, &[]);
        self.b.switch_to_block(join);
    }

    /// Copy one `ty` from the start of a buffer, and one from `other` bytes
    /// into it.
    fn copy(&mut self, ty: ir::Type, from: Value, disp: i32, to: Value, other: Value) {
        let (state, f) = (self.state_flags(), MemFlagsData::new().with_notrap());
        let (from2, to2) = (self.b.ins().iadd(from, other), self.b.ins().iadd(to, other));
        for (from, to) in [(from, to), (from2, to2)] {
            let x = self.b.ins().load(ty, state, from, disp);
            self.b.ins().store(f, x, to, 0);
        }
    }

    fn slow(&mut self, helper: Symbol, ea: Value, a: Access, v: Value) {
        let how = self.imm(a.size as i64 | (a.reversed as i64) << 8);
        self.slow_as(helper, ea, how, v);
    }

    fn slow_as(&mut self, helper: Symbol, ea: Value, how: Value, v: Value) {
        let f = self.symbol(helper);
        let call = self.b.ins().call_indirect(self.sig_mem, f, &[self.ctx, ea, how, v]);
        let failed = self.b.inst_results(call)[0];
        let (out, on) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(out);
        self.b.set_cold_block(on);
        self.b.ins().brif(failed, out, &[], on, &[]);
        self.b.switch_to_block(out);
        self.bail();
        self.b.switch_to_block(on);
    }

    fn gpr_load(&mut self, i: Insn, ea: Ea, a: Access, update: bool) -> bool {
        if update && (i.ra() == 0 || i.ra() == i.rt()) {
            return false;
        }
        let v = self.load(ea, a);
        self.set(i.rt(), v);
        if update {
            let ea = self.whole(&ea);
            self.set(i.ra(), ea);
        }
        true
    }

    fn gpr_store(&mut self, i: Insn, ea: Ea, a: Access, update: bool) -> bool {
        if update && i.ra() == 0 {
            return false;
        }
        let v = self.get(i.rt());
        self.store(ea, a, v);
        if update {
            let ea = self.whole(&ea);
            self.set(i.ra(), ea);
        }
        true
    }

    /// `op`: 48 lfs, 50 lfd, 52 stfs, 54 stfd.
    fn fpr_memory(&mut self, i: Insn, op: u32, ea: Ea, update: bool) -> bool {
        if !self.input.mode.fp() || update && i.ra() == 0 {
            return false;
        }
        match op {
            48 => {
                let w = self.load_bytes(ea, plain(4));
                let d = self.single_to_double(w);
                self.set(FPR + i.rt(), d);
                self.known.single[i.rt()] = Some(w);
            }
            50 => {
                let v = self.load(ea, plain(8));
                let d = self.b.ins().bitcast(F64, MemFlagsData::new(), v);
                self.set(FPR + i.rt(), d);
            }
            52 => {
                let w = match self.known.single[i.rt()] {
                    Some(s) if self.b.func.dfg.value_type(s) == F32 => self.b.ins().bitcast(I32, MemFlagsData::new(), s),
                    Some(w) => w,
                    None => {
                        let d = self.fpr(i.rt());
                        self.double_to_single(d)
                    }
                };
                self.store(ea, plain(4), w);
            }
            _ => {
                let d = self.fpr(i.rt());
                let v = self.b.ins().bitcast(I64, MemFlagsData::new(), d);
                self.store(ea, plain(8), v);
            }
        }
        if update {
            let ea = self.whole(&ea);
            self.set(i.ra(), ea);
        }
        true
    }

    /// lfs's conversion. A NaN keeps its bits, which a host conversion
    /// would not guarantee.
    fn single_to_double(&mut self, w: Value) -> Value {
        let s = self.b.ins().bitcast(F32, MemFlagsData::new(), w);
        let nan = self.b.ins().fcmp(FloatCC::Unordered, s, s);
        let d = self.b.ins().fpromote(F64, s);
        let (odd, join) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(odd);
        let out = self.b.append_block_param(join, F64);
        self.b.ins().brif(nan, odd, &[], join, &[d.into()]);
        self.b.switch_to_block(odd);
        let v = self.zext(w);
        let sign = self.b.ins().ushr_imm_u(v, 31);
        let sign = self.b.ins().ishl_imm_u(sign, 63);
        let frac = self.b.ins().band_imm_u(v, 0x7F_FFFF);
        let frac = self.b.ins().ishl_imm_u(frac, 29);
        let x = self.b.ins().bor(sign, frac);
        let exp = self.imm(0x7FF0_0000_0000_0000);
        let x = self.b.ins().bor(x, exp);
        let x = self.b.ins().bitcast(F64, MemFlagsData::new(), x);
        self.b.ins().jump(join, &[x.into()]);
        self.b.switch_to_block(join);
        out
    }

    /// stfs's conversion, which moves bits instead of rounding. The result
    /// is in the low half.
    fn double_to_single(&mut self, d: Value) -> Value {
        let d = self.b.ins().bitcast(I64, MemFlagsData::new(), d);
        let top = self.b.ins().ushr_imm_u(d, 32);
        let hi = self.b.ins().band_imm_u(top, 0xC000_0000);
        let lo = self.b.ins().ushr_imm_u(d, 29);
        let lo = self.b.ins().band_imm_u(lo, 0x3FFF_FFFF);
        let w = self.b.ins().bor(hi, lo);
        // Exponents 874..=896 become denormal singles.
        let exp = self.b.ins().ushr_imm_u(d, 52);
        let exp = self.b.ins().band_imm_u(exp, 0x7FF);
        let over = self.b.ins().iadd_imm_s(exp, -874);
        let small = self.b.ins().icmp_imm_u(IntCC::UnsignedLessThanOrEqual, over, 896 - 874);
        let (odd, join) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(odd);
        let out = self.b.append_block_param(join, I64);
        self.b.ins().brif(small, odd, &[], join, &[w.into()]);
        self.b.switch_to_block(odd);
        let sign = self.b.ins().band_imm_u(top, 0x8000_0000);
        let frac = self.b.ins().band_imm_u(d, 0x000F_FFFF_FFFF_FFFF);
        let one = self.imm(1 << 52);
        let frac = self.b.ins().bor(frac, one);
        let most = self.imm(29 + 897);
        let by = self.b.ins().isub(most, exp);
        let frac = self.b.ins().ushr(frac, by);
        let x = self.b.ins().bor(sign, frac);
        self.b.ins().jump(join, &[x.into()]);
        self.b.switch_to_block(join);
        out
    }

    /// dcbz: clear the 128-byte line holding `ea`.
    fn clear_line(&mut self, ea: Ea) {
        let ea = self.address(&ea);
        let ea = self.b.ins().band_imm_s(ea, -128);
        let (host, slow) = self.host(ea, 1, true, false);
        let zero = self.b.func.dfg.constants.insert(vec![0; 16].into());
        let zero = self.b.ins().vconst(I8X16, zero);
        for k in 0..8 {
            self.b.ins().store(MemFlagsData::new().with_notrap(), zero, host, 16 * k);
        }
        let join = self.b.create_block();
        self.b.ins().jump(join, &[]);
        self.b.switch_to_block(slow);
        let v = self.imm(0);
        self.slow(Symbol::Write, ea, plain(128), v);
        self.b.ins().jump(join, &[]);
        self.b.switch_to_block(join);
    }

    // ---- instructions --------------------------------------------------

    /// Translate one instruction. False if there is no translation; nothing
    /// has been emitted then that matters.
    fn insn(&mut self, i: Insn) -> bool {
        let (rt, ra) = (i.rt(), i.ra());
        match i.opcd() {
            4..=6 => return self.vmx(i),
            2 | 3 => {
                let word = i.opcd() == 3;
                let a = self.get(ra);
                let (a, b) = if word { (self.low(a), self.imm32(i.simm())) } else { (a, self.imm(i.simm())) };
                self.trap(rt as u32, a, b);
            }
            7 => {
                let a = self.get(ra);
                let r = self.b.ins().imul_imm_s(a, i.simm());
                self.set(rt, r);
            }
            8 => {
                // subfic
                let a = self.get(ra);
                let b = self.imm(i.simm());
                let a = self.b.ins().bnot(a);
                let one = self.imm32(1);
                let r = self.add_carry(a, b, Some(one));
                self.set(rt, r);
            }
            10 | 11 => {
                let signed = i.opcd() == 11;
                let imm = if signed { i.simm() } else { i.uimm() as i64 };
                let a = self.get(ra);
                let (a, b) = if i.cmp_l() { (a, self.imm(imm)) } else { (self.low(a), self.imm32(imm)) };
                self.compare(i.crfd() as usize, signed, a, b);
            }
            12 | 13 => {
                let a = self.get(ra);
                let b = self.imm(i.simm());
                let r = self.add_carry(a, b, None);
                self.set(rt, r);
                if i.opcd() == 13 {
                    self.record_always(r);
                }
            }
            14 | 15 => {
                let imm = if i.opcd() == 14 { i.simm() } else { i.simm() << 16 };
                let r = if ra == 0 {
                    self.imm(imm)
                } else {
                    let a = self.get(ra);
                    self.b.ins().iadd_imm_s(a, imm)
                };
                self.set(rt, r);
            }
            19 => return self.op19(i),
            20 | 21 | 23 => {
                let s = self.get(rt);
                let s = self.low(s);
                let r = if i.opcd() == 23 {
                    let n = self.get(i.rb());
                    let n = self.low(n);
                    let n = self.b.ins().band_imm_u(n, 31);
                    self.b.ins().rotl(s, n)
                } else {
                    self.b.ins().rotl_imm_u(s, i.sh5() as i64)
                };
                let r = self.zext(r);
                let m = mask64(i.mb5() + 32, i.me5() + 32);
                // A mask that wraps also takes in the copy of the word in
                // the upper half.
                let r = if m >> 32 != 0 {
                    let up = self.b.ins().ishl_imm_u(r, 32);
                    self.b.ins().bor(r, up)
                } else {
                    r
                };
                let mut r = self.b.ins().band_imm_s(r, m as i64);
                if i.opcd() == 20 {
                    let old = self.get(ra);
                    let old = self.b.ins().band_imm_s(old, !m as i64);
                    r = self.b.ins().bor(old, r);
                }
                self.set(ra, r);
                self.record(i, r);
            }
            24..=29 => {
                let imm = (i.uimm() << if i.opcd() & 1 != 0 { 16 } else { 0 }) as i64;
                let s = self.get(rt);
                let r = match i.opcd() {
                    24 | 25 => self.b.ins().bor_imm_u(s, imm),
                    26 | 27 => self.b.ins().bxor_imm_u(s, imm),
                    _ => self.b.ins().band_imm_u(s, imm),
                };
                self.set(ra, r);
                if i.opcd() >= 28 {
                    self.record_always(r);
                }
            }
            30 => return self.op30(i),
            31 => return self.op31(i),
            32..=45 => {
                let update = i.opcd() & 1 != 0;
                let Some((disp, size, write)) = displacement_form(i) else { return false };
                let ea = self.displaced(i, disp, size, write);
                return match i.opcd() & !1 {
                    32 => self.gpr_load(i, ea, plain(4), update),
                    34 => self.gpr_load(i, ea, plain(1), update),
                    40 => self.gpr_load(i, ea, plain(2), update),
                    42 => self.gpr_load(i, ea, Access { sign: true, ..plain(2) }, update),
                    36 => self.gpr_store(i, ea, plain(4), update),
                    38 => self.gpr_store(i, ea, plain(1), update),
                    _ => self.gpr_store(i, ea, plain(2), update),
                };
            }
            48..=55 => {
                if !self.input.mode.fp() {
                    return false;
                }
                let (disp, size, write) = displacement_form(i).unwrap();
                let ea = self.displaced(i, disp, size, write);
                return self.fpr_memory(i, i.opcd() & !1, ea, i.opcd() & 1 != 0);
            }
            58 | 62 => {
                let Some((disp, size, write)) = displacement_form(i) else { return false };
                let ea = self.displaced(i, disp, size, write);
                return match (i.opcd(), i.0 & 3) {
                    (58, 0) => self.gpr_load(i, ea, plain(8), false),
                    (58, 1) => self.gpr_load(i, ea, plain(8), true),
                    (58, 2) => self.gpr_load(i, ea, Access { sign: true, ..plain(4) }, false),
                    (62, 0) => self.gpr_store(i, ea, plain(8), false),
                    (62, 1) => self.gpr_store(i, ea, plain(8), true),
                    _ => false,
                };
            }
            59 | 63 => return self.op59_63(i),
            _ => return false,
        }
        true
    }

    /// A conditional trap: bail when it would be taken.
    fn trap(&mut self, to: u32, a: Value, b: Value) {
        let mut any = None;
        let all = [
            (0x10, IntCC::SignedLessThan),
            (0x08, IntCC::SignedGreaterThan),
            (0x04, IntCC::Equal),
            (0x02, IntCC::UnsignedLessThan),
            (0x01, IntCC::UnsignedGreaterThan),
        ];
        for (bit, cc) in all {
            if to & bit != 0 {
                let c = self.b.ins().icmp(cc, a, b);
                any = Some(match any {
                    Some(x) => self.b.ins().bor(x, c),
                    None => c,
                });
            }
        }
        if let Some(c) = any {
            self.bail_if(c);
        }
    }

    /// `a + b + carry` setting CA. `carry` is 0 or 1.
    fn add_carry(&mut self, a: Value, b: Value, carry: Option<Value>) -> Value {
        let c = carry.map(|c| self.zext(c));
        if !self.input.mode.sf() {
            let (al, bl) = (self.low(a), self.low(b));
            let (al, bl) = (self.zext(al), self.zext(bl));
            let mut wide = self.b.ins().iadd(al, bl);
            let mut r = self.b.ins().iadd(a, b);
            if let Some(c) = c {
                wide = self.b.ins().iadd(wide, c);
                r = self.b.ins().iadd(r, c);
            }
            let ca = self.b.ins().ushr_imm_u(wide, 32);
            let ca = self.low(ca);
            self.set(CA, ca);
            return r;
        }
        let r = self.b.ins().iadd(a, b);
        let ca = self.b.ins().icmp(IntCC::UnsignedLessThan, r, a);
        let Some(c) = c else {
            let ca = self.b.ins().uextend(I32, ca);
            self.set(CA, ca);
            return r;
        };
        let r2 = self.b.ins().iadd(r, c);
        let ca2 = self.b.ins().icmp(IntCC::UnsignedLessThan, r2, r);
        let ca = self.b.ins().bor(ca, ca2);
        let ca = self.b.ins().uextend(I32, ca);
        self.set(CA, ca);
        r2
    }

    fn op19(&mut self, i: Insn) -> bool {
        let x = i.xo10();
        if x == 0 {
            // mcrf
            let (from, to) = (i.crfs() as usize, i.crfd() as usize);
            let v = self.get(CR + from);
            let c = self.known.cmp[from];
            self.set(CR + to, v);
            self.known.cmp[to] = c;
            return true;
        }
        if !matches!(x, 257 | 449 | 193 | 225 | 33 | 289 | 129 | 417) {
            return false;
        }
        let bt = i.rt();
        let (a, b) = (self.cr_bit(i.ra()), self.cr_bit(i.rb()));
        let v = match x {
            257 | 225 => self.b.ins().band(a, b),
            449 | 33 => self.b.ins().bor(a, b),
            193 | 289 => self.b.ins().bxor(a, b),
            129 => {
                let b = self.b.ins().bxor_imm_u(b, 1);
                self.b.ins().band(a, b)
            }
            _ => {
                let b = self.b.ins().bxor_imm_u(b, 1);
                self.b.ins().bor(a, b)
            }
        };
        let v = if matches!(x, 225 | 33 | 289) { self.b.ins().bxor_imm_u(v, 1) } else { v };
        let sh = 3 - (bt % 4) as i64;
        let old = self.get(CR + bt / 4);
        let old = self.b.ins().band_imm_u(old, 0xF & !(1 << sh));
        let v = self.b.ins().ishl_imm_u(v, sh);
        let v = self.b.ins().bor(old, v);
        self.set(CR + bt / 4, v);
        true
    }

    fn op30(&mut self, i: Insn) -> bool {
        let (mb, sh) = (i.mb6(), i.sh6());
        let s = self.get(i.rt());
        let (n, m) = match (i.0 >> 2) & 7 {
            0 => (None, mask64(mb, 63)),
            1 => (None, mask64(0, mb)),
            2 | 3 => (None, mask64(mb, 63 - sh)),
            4 => {
                let n = self.get(i.rb());
                match (i.0 >> 1) & 0xF {
                    8 => (Some(n), mask64(mb, 63)),
                    9 => (Some(n), mask64(0, mb)),
                    _ => return false,
                }
            }
            _ => return false,
        };
        let r = match n {
            Some(n) => {
                let n = self.b.ins().band_imm_u(n, 63);
                self.b.ins().rotl(s, n)
            }
            None if sh == 0 => s,
            None => self.b.ins().rotl_imm_u(s, sh as i64),
        };
        let mut r = self.b.ins().band_imm_s(r, m as i64);
        if (i.0 >> 2) & 7 == 3 {
            let old = self.get(i.ra());
            let old = self.b.ins().band_imm_s(old, !m as i64);
            r = self.b.ins().bor(old, r);
        }
        self.set(i.ra(), r);
        self.record(i, r);
        true
    }

    fn op31(&mut self, i: Insn) -> bool {
        let (rt, ra, rb) = (i.rt(), i.ra(), i.rb());
        let x = i.xo10();
        if let Some(done) = self.arith(i) {
            return done;
        }
        let signed = |size| Access { sign: true, ..plain(size) };
        let reversed = |size| Access { reversed: true, ..plain(size) };
        match x {
            0 | 32 => {
                let (a, b) = (self.get(ra), self.get(rb));
                let (a, b) = if i.cmp_l() { (a, b) } else { (self.low(a), self.low(b)) };
                self.compare(i.crfd() as usize, x == 0, a, b);
            }
            4 | 68 => {
                let (a, b) = (self.get(ra), self.get(rb));
                let (a, b) = if x == 68 { (a, b) } else { (self.low(a), self.low(b)) };
                self.trap(rt as u32, a, b);
            }
            28 | 60 | 124 | 284 | 316 | 412 | 444 | 476 => {
                let (s, b) = (self.get(rt), self.get(rb));
                let r = match x {
                    28 => self.b.ins().band(s, b),
                    60 => self.b.ins().band_not(s, b),
                    124 => {
                        let r = self.b.ins().bor(s, b);
                        self.b.ins().bnot(r)
                    }
                    284 => {
                        let r = self.b.ins().bxor(s, b);
                        self.b.ins().bnot(r)
                    }
                    316 => self.b.ins().bxor(s, b),
                    412 => {
                        let b = self.b.ins().bnot(b);
                        self.b.ins().bor(s, b)
                    }
                    444 if rt == rb => s,
                    444 => self.b.ins().bor(s, b),
                    _ => {
                        let r = self.b.ins().band(s, b);
                        self.b.ins().bnot(r)
                    }
                };
                self.set(ra, r);
                self.record(i, r);
            }
            24 | 536 | 27 | 539 | 792 | 824 | 794 | 826 | 827 => {
                let r = self.shift(i, x);
                self.set(ra, r);
                self.record(i, r);
            }
            26 | 58 | 922 | 954 | 986 => {
                let s = self.get(rt);
                let r = match x {
                    26 => {
                        let s = self.low(s);
                        let n = self.b.ins().clz(s);
                        self.zext(n)
                    }
                    58 => self.b.ins().clz(s),
                    _ => {
                        let ty = match x {
                            922 => I16,
                            954 => I8,
                            _ => I32,
                        };
                        let s = self.b.ins().ireduce(ty, s);
                        self.sext(s)
                    }
                };
                self.set(ra, r);
                self.record(i, r);
            }
            19 => {
                let cr = self.whole_cr(self.dirty);
                let r = self.zext(cr);
                self.set(rt, r);
            }
            144 => {
                let v = self.get(rt);
                let v = self.low(v);
                for f in 0..8 {
                    if i.fxm() & (0x80 >> f) != 0 {
                        let x = self.cr_part(v, f);
                        self.set(CR + f, x);
                    }
                }
            }
            83 if !self.input.mode.pr() => {
                let v = self.thread_field(offset_of!(Thread, msr));
                self.set(rt, v);
            }
            // mtmsrd that sets EE and RI only
            178 if !self.input.mode.pr() => {
                const BITS: i64 = (msr::EE | msr::RI) as i64;
                let v = self.get(rt);
                let v = self.b.ins().band_imm_u(v, BITS);
                let old = self.thread_field(offset_of!(Thread, msr));
                let old = self.b.ins().band_imm_s(old, !BITS);
                let new = self.b.ins().bor(old, v);
                let f = self.state_flags();
                self.b.ins().store(f, new, self.thread, field(offset_of!(Thread, msr)));
                // Interrupts that EE held back may be due now. The timer of
                // the hypervisor, which never uses its own, is often pending
                // without being that: EE only holds it back there.
                let all = irq::EXTERNAL | irq::DECREMENTER | if self.input.mode.hv() { irq::HDECREMENTER } else { 0 };
                let irq = self.b.ins().load(I32, f, self.thread, field(offset_of!(Thread, irq)));
                let held = self.b.ins().band_imm_u(irq, all as i64);
                let none = self.imm32(0);
                let ee = self.b.ins().band_imm_u(v, msr::EE as i64);
                let due = self.b.ins().select(ee, held, none);
                let (out, on) = (self.b.create_block(), self.b.create_block());
                self.b.set_cold_block(out);
                self.b.ins().brif(due, out, &[], on, &[]);
                self.b.switch_to_block(out);
                let pc = self.imm(self.pc_of(self.at as i64 + 1) as i64);
                self.leave(pc, self.done + 1, 0);
                self.b.switch_to_block(on);
            }
            339 | 371 => return self.mfspr(i),
            467 => return self.mtspr(i),
            21 | 23 | 87 | 279 | 341 | 343 => {
                let ea = self.indexed(i);
                let a = match x {
                    21 => plain(8),
                    23 => plain(4),
                    87 => plain(1),
                    279 => plain(2),
                    341 => signed(4),
                    _ => signed(2),
                };
                return self.gpr_load(i, ea, a, false);
            }
            53 | 55 | 119 | 311 | 373 | 375 => {
                let ea = self.indexed(i);
                let a = match x {
                    53 => plain(8),
                    55 => plain(4),
                    119 => plain(1),
                    311 => plain(2),
                    373 => signed(4),
                    _ => signed(2),
                };
                return self.gpr_load(i, ea, a, true);
            }
            149 | 151 | 215 | 407 | 181 | 183 | 247 | 439 => {
                let ea = self.indexed(i);
                let a = plain(match x {
                    149 | 181 => 8,
                    151 | 183 => 4,
                    215 | 247 => 1,
                    _ => 2,
                });
                return self.gpr_store(i, ea, a, matches!(x, 181 | 183 | 247 | 439));
            }
            532 | 534 | 790 => {
                let ea = self.indexed(i);
                let a = reversed(match x {
                    532 => 8,
                    534 => 4,
                    _ => 2,
                });
                return self.gpr_load(i, ea, a, false);
            }
            660 | 662 | 918 => {
                let ea = self.indexed(i);
                let a = reversed(match x {
                    660 => 8,
                    662 => 4,
                    _ => 2,
                });
                return self.gpr_store(i, ea, a, false);
            }
            535 | 567 | 599 | 631 | 663 | 695 | 727 | 759 => {
                let ea = self.indexed(i);
                let op = match x {
                    535 | 567 => 48,
                    599 | 631 => 50,
                    663 | 695 => 52,
                    _ => 54,
                };
                return self.fpr_memory(i, op, ea, matches!(x, 567 | 631 | 695 | 759));
            }
            983 if self.input.mode.fp() => {
                let ea = self.indexed(i);
                let d = self.fpr(rt);
                let v = self.b.ins().bitcast(I64, MemFlagsData::new(), d);
                self.store(ea, plain(4), v);
            }
            // Only the heavy sync orders a load after a store, which the host
            // does not do by itself either.
            598 if i.0 >> 21 & 3 != 1 => {
                self.b.ins().fence();
            }
            246 | 278 => {
                let ea = self.indexed(i);
                self.prefetch(&ea);
            }
            54 | 86 | 598 | 854 => {}
            1014 => {
                let ea = self.indexed(i);
                self.clear_line(ea);
            }
            20 | 84 | 150 | 214 => {
                let ea = self.indexed(i);
                let ea = self.address(&ea);
                let size = self.imm(if matches!(x, 20 | 150) { 4 } else { 8 });
                let store = matches!(x, 150 | 214);
                let v = if store { self.get(rt) } else { self.imm(0) };
                self.slow_as(if store { Symbol::StoreReserved } else { Symbol::Reserve }, ea, size, v);
                let f = self.state_flags();
                let v = self.b.ins().load(I64, f, self.ctx, offset_of!(Ctx, value) as i32);
                if store {
                    let ok = self.low(v);
                    let ok = self.b.ins().ishl_imm_u(ok, 1);
                    let so = self.get(SO);
                    let c = self.b.ins().bor(ok, so);
                    self.set(CR, c);
                } else {
                    self.set(rt, v);
                }
            }
            _ => return self.op31_vmx(i, x),
        }
        true
    }

    fn shift(&mut self, i: Insn, x: u32) -> Value {
        let s = self.get(i.rt());
        match x {
            24 | 536 => {
                // slw, srw: shifting the zero-extended word by up to 63
                // gives zero past 31 by itself.
                let n = self.get(i.rb());
                let n = self.b.ins().band_imm_u(n, 63);
                let w = self.low(s);
                let w = self.zext(w);
                if x == 536 {
                    return self.b.ins().ushr(w, n);
                }
                let r = self.b.ins().ishl(w, n);
                self.b.ins().band_imm_u(r, 0xFFFF_FFFF)
            }
            27 | 539 => {
                let b = self.get(i.rb());
                let n = self.b.ins().band_imm_u(b, 63);
                let r = if x == 27 { self.b.ins().ishl(s, n) } else { self.b.ins().ushr(s, n) };
                let past = self.b.ins().band_imm_u(b, 64);
                let zero = self.imm(0);
                self.b.ins().select(past, zero, r)
            }
            _ => {
                // The algebraic right shifts: CA if a negative value lost
                // any ones.
                let v = if matches!(x, 792 | 824) {
                    let w = self.low(s);
                    self.sext(w)
                } else {
                    s
                };
                let (n, past) = match x {
                    824 => (self.imm(i.rb() as i64), None),
                    826 | 827 => (self.imm(i.sh6() as i64), None),
                    792 => {
                        let b = self.get(i.rb());
                        (self.b.ins().band_imm_u(b, 63), None)
                    }
                    _ => {
                        let b = self.get(i.rb());
                        let n = self.b.ins().band_imm_u(b, 63);
                        let past = self.b.ins().band_imm_u(b, 64);
                        let most = self.imm(63);
                        (self.b.ins().select(past, most, n), Some(past))
                    }
                };
                let r = self.b.ins().sshr(v, n);
                let back = self.b.ins().ishl(r, n);
                let mut lost = self.b.ins().icmp(IntCC::NotEqual, back, v);
                if let Some(past) = past {
                    let past = self.b.ins().icmp_imm_u(IntCC::NotEqual, past, 0);
                    lost = self.b.ins().bor(lost, past);
                }
                let neg = self.b.ins().icmp_imm_u(IntCC::SignedLessThan, v, 0);
                let ca = self.b.ins().band(neg, lost);
                let ca = self.b.ins().uextend(I32, ca);
                self.set(CA, ca);
                r
            }
        }
    }

    /// XO-form arithmetic. None if `i` is something else.
    fn arith(&mut self, i: Insn) -> Option<bool> {
        let xo = i.xo10() & 0x1FF;
        if !matches!(xo, 266 | 10 | 138 | 234 | 202 | 40 | 8 | 136 | 232 | 200 | 104 | 235 | 233 | 75 | 11 | 73 | 9 | 491 | 459 | 489 | 457)
        {
            return None;
        }
        if i.oe() {
            return Some(false);
        }
        let a = self.get(i.ra());
        let b = |t: &mut Self| t.get(i.rb());
        let r = match xo {
            266 => {
                let b = b(self);
                self.b.ins().iadd(a, b)
            }
            40 => {
                let b = b(self);
                self.b.ins().isub(b, a)
            }
            104 => self.b.ins().ineg(a),
            10 | 138 | 234 | 202 | 8 | 136 | 232 | 200 => {
                let b = match xo {
                    10 | 138 | 8 | 136 => b(self),
                    234 | 232 => self.imm(-1),
                    _ => self.imm(0),
                };
                let a = if matches!(xo, 8 | 136 | 232 | 200) { self.b.ins().bnot(a) } else { a };
                let c = match xo {
                    10 => None,
                    8 => Some(self.imm32(1)),
                    _ => Some(self.get(CA)),
                };
                self.add_carry(a, b, c)
            }
            235 | 75 | 11 => {
                let b = b(self);
                let (a, b) = (self.low(a), self.low(b));
                let (a, b) = if xo == 11 { (self.zext(a), self.zext(b)) } else { (self.sext(a), self.sext(b)) };
                let p = self.b.ins().imul(a, b);
                match xo {
                    235 => p,
                    75 => self.b.ins().sshr_imm_u(p, 32),
                    _ => self.b.ins().ushr_imm_u(p, 32),
                }
            }
            233 => {
                let b = b(self);
                self.b.ins().imul(a, b)
            }
            73 => {
                let b = b(self);
                self.b.ins().smulhi(a, b)
            }
            9 => {
                let b = b(self);
                self.b.ins().umulhi(a, b)
            }
            _ => {
                // Division: an impossible one gives 0.
                let b = b(self);
                let word = matches!(xo, 491 | 459);
                let signed = matches!(xo, 491 | 489);
                let (a, b) = if word { (self.low(a), self.low(b)) } else { (a, b) };
                let ty = if word { I32 } else { I64 };
                let mut bad = self.b.ins().icmp_imm_u(IntCC::Equal, b, 0);
                if signed {
                    let min = if word { i32::MIN as i64 } else { i64::MIN };
                    let x = self.b.ins().icmp_imm_s(IntCC::Equal, a, min);
                    let y = self.b.ins().icmp_imm_s(IntCC::Equal, b, -1);
                    let x = self.b.ins().band(x, y);
                    bad = self.b.ins().bor(bad, x);
                }
                let (zero, one) = (self.b.ins().iconst(ty, 0), self.b.ins().iconst(ty, 1));
                let b = self.b.ins().select(bad, one, b);
                let q = if signed { self.b.ins().sdiv(a, b) } else { self.b.ins().udiv(a, b) };
                let q = self.b.ins().select(bad, zero, q);
                match (word, signed) {
                    (false, _) => q,
                    (true, true) => self.sext(q),
                    (true, false) => self.zext(q),
                }
            }
        };
        self.set(i.rt(), r);
        self.record(i, r);
        Some(true)
    }

    fn thread_field(&mut self, at: usize) -> Value {
        let f = self.state_flags();
        self.b.ins().load(I64, f, self.thread, field(at))
    }

    fn sprs(&mut self) -> Value {
        let f = self.state_flags().with_readonly(true);
        self.b.ins().load(I64, f, self.thread, field(offset_of!(Thread, sprs)))
    }

    fn mfspr(&mut self, i: Insn) -> bool {
        let n = i.spr();
        if i.xo10() == 339 && n & 0x10 != 0 && self.input.mode.pr() {
            return false;
        }
        let v = match n {
            spr::LR => self.get(LR),
            spr::CTR => self.get(CTR),
            spr::TBL_RO | spr::TBL_WR => {
                if i.xo10() == 371 {
                    let (f, none) = (self.symbol(Symbol::Clock), self.imm(0));
                    self.b.ins().call_indirect(self.sig_mem, f, &[self.ctx, none, none, none]);
                }
                self.thread_field(offset_of!(Thread, tb))
            }
            spr::SPRG3_RO | spr::PIR | spr::PVR => {
                let p = self.sprs();
                let n = if n == spr::SPRG3_RO { spr::SPRG3 } else { n };
                let f = self.state_flags();
                self.b.ins().load(I64, f, p, 8 * n as i32)
            }
            _ if spr_storage(n) => {
                let p = self.sprs();
                let f = self.state_flags();
                self.b.ins().load(I64, f, p, 8 * n as i32)
            }
            _ => return false,
        };
        self.set(i.rt(), v);
        true
    }

    fn mtspr(&mut self, i: Insn) -> bool {
        let n = i.spr();
        if n & 0x10 != 0 && self.input.mode.pr() {
            return false;
        }
        let v = self.get(i.rt());
        match n {
            spr::LR => self.set(LR, v),
            spr::CTR => self.set(CTR, v),
            _ if spr_storage(n) => {
                let p = self.sprs();
                let f = self.state_flags();
                self.b.ins().store(f, v, p, 8 * n as i32);
            }
            _ => return false,
        }
        true
    }

    // ---- floating point ------------------------------------------------

    fn op59_63(&mut self, i: Insn) -> bool {
        if !self.input.mode.fp() || i.rc() {
            return false;
        }
        let single = i.opcd() == 59;
        let xo5 = (i.0 >> 1) & 31;
        let frt = FPR + i.rt();
        if xo5 >= 16 {
            return self.fp_arith(i, xo5, single);
        }
        if single {
            return false;
        }
        match i.xo10() {
            0 | 32 => {
                let (a, b) = (self.fpr(i.ra()), self.fpr(i.rb()));
                let nan = self.b.ins().fcmp(FloatCC::Unordered, a, b);
                self.bail_if(nan);
                let lt = self.b.ins().fcmp(FloatCC::LessThan, a, b);
                let gt = self.b.ins().fcmp(FloatCC::GreaterThan, a, b);
                let c = self.three_way(lt, gt);
                self.set(CR + i.crfd() as usize, c);
                self.known.cmp[i.crfd() as usize] = Some(Cmp::Float { a, b });
                // This leaves the class bit from before.
                self.settle();
                self.pend(Fprf::Compared(c));
            }
            12 => {
                let b = self.fpr(i.rb());
                self.fp_result(i, b, true);
            }
            15 | 815 => {
                // fctiwz, fctidz
                let word = i.xo10() == 15;
                let b = self.fpr(i.rb());
                let end = if word { 31 } else { 63 };
                let (lo, hi) = (self.b.ins().f64const(-(2f64.powi(end))), self.b.ins().f64const(2f64.powi(end)));
                let r = self.b.ins().trunc(b);
                let low = self.b.ins().fcmp(FloatCC::UnorderedOrLessThan, r, lo);
                let high = self.b.ins().fcmp(FloatCC::GreaterThanOrEqual, r, hi);
                let out = self.b.ins().bor(low, high);
                self.bail_if(out);
                // Inexact: nothing changes once the sticky bit is set.
                let inexact = self.b.ins().fcmp(FloatCC::NotEqual, r, b);
                let old = self.get(FPSCR);
                let xx = self.b.ins().band_imm_u(old, 1 << 25);
                let clear = self.b.ins().icmp_imm_u(IntCC::Equal, xx, 0);
                let first = self.b.ins().band(inexact, clear);
                self.bail_if(first);
                let v = self.b.ins().fcvt_to_sint_sat(I64, r);
                let v = if word { self.b.ins().band_imm_u(v, 0xFFFF_FFFF) } else { v };
                let v = self.b.ins().bitcast(F64, MemFlagsData::new(), v);
                self.set(frt, v);
                let new = self.b.ins().band_imm_u(old, !0x0007_F000u32 as i64);
                self.set(FPSCR, new);
            }
            846 => {
                let b = self.fpr(i.rb());
                let b = self.b.ins().bitcast(I64, MemFlagsData::new(), b);
                let r = self.b.ins().fcvt_from_sint(F64, b);
                self.set(frt, r);
                self.fp_class(r);
            }
            40 => {
                let b = self.fpr(i.rb());
                let r = self.b.ins().fneg(b);
                self.set(frt, r);
            }
            72 => {
                let b = self.fpr(i.rb());
                let single = self.known.single[i.rb()];
                self.set(frt, b);
                self.known.single[i.rt()] = single;
            }
            264 | 136 => {
                let b = self.fpr(i.rb());
                let mut r = self.b.ins().fabs(b);
                if i.xo10() == 136 {
                    r = self.b.ins().fneg(r);
                }
                self.set(frt, r);
            }
            _ => return false,
        }
        true
    }

    fn fp_arith(&mut self, i: Insn, xo: u32, single: bool) -> bool {
        let (a, b, c) = (i.ra(), i.rb(), i.rc_reg());
        let r = match xo {
            18 | 20 | 21 => {
                let (x, y) = (self.fpr(a), self.fpr(b));
                match xo {
                    18 => self.b.ins().fdiv(x, y),
                    20 => self.b.ins().fsub(x, y),
                    _ => self.b.ins().fadd(x, y),
                }
            }
            22 | 24 | 26 => {
                let y = self.fpr(b);
                let y = if xo == 24 { y } else { self.b.ins().sqrt(y) };
                if xo == 22 {
                    y
                } else {
                    let one = self.b.ins().f64const(1.0);
                    self.b.ins().fdiv(one, y)
                }
            }
            23 => {
                let (x, y, z) = (self.fpr(a), self.fpr(b), self.fpr(c));
                let zero = self.b.ins().f64const(0.0);
                let ge = self.b.ins().fcmp(FloatCC::GreaterThanOrEqual, x, zero);
                let r = self.b.ins().select(ge, z, y);
                self.set(FPR + i.rt(), r);
                return true;
            }
            25 => {
                let (x, z) = (self.fpr(a), self.fpr(c));
                self.b.ins().fmul(x, z)
            }
            28..=31 => {
                let (x, y, z) = (self.fpr(a), self.fpr(b), self.fpr(c));
                let y = if matches!(xo, 28 | 30) { self.b.ins().fneg(y) } else { y };
                let r = self.b.ins().fma(x, z, y);
                if xo >= 30 {
                    // Rounding to nearest, so negating first is the same.
                    self.b.ins().fneg(r)
                } else {
                    r
                }
            }
            _ => return false,
        };
        self.fp_result(i, r, single);
        true
    }

    /// Finish an arithmetic result. Normal numbers and zero are all that is
    /// handled here; they set no exception bits.
    fn fp_result(&mut self, i: Insn, r: Value, single: bool) {
        // Normal: an exponent that is neither the least nor the most.
        let (r, s, mag, normal) = if single {
            let s = self.b.ins().fdemote(F32, r);
            let r = self.b.ins().fpromote(F64, s);
            let bits = self.b.ins().bitcast(I32, MemFlagsData::new(), s);
            let mag = self.b.ins().ishl_imm_u(bits, 1);
            let off = self.b.ins().iadd_imm_s(mag, -(1 << 24));
            (r, Some(s), mag, self.b.ins().icmp_imm_u(IntCC::UnsignedLessThan, off, 254 << 24))
        } else {
            let bits = self.b.ins().bitcast(I64, MemFlagsData::new(), r);
            let mag = self.b.ins().ishl_imm_u(bits, 1);
            let low = self.imm(1 << 53);
            let off = self.b.ins().isub(mag, low);
            let span = self.imm(0x7FE << 53);
            (r, None, mag, self.b.ins().icmp(IntCC::UnsignedLessThan, off, span))
        };
        let (odd, on) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(odd);
        self.b.ins().brif(normal, on, &[], odd, &[]);
        self.b.switch_to_block(odd);
        let out = self.b.create_block();
        self.b.set_cold_block(out);
        self.b.ins().brif(mag, out, &[], on, &[]);
        self.b.switch_to_block(out);
        self.bail();
        self.b.switch_to_block(on);
        self.set(FPR + i.rt(), r);
        self.known.single[i.rt()] = s;
        self.fp_class(r);
    }

    /// Set FPRF for a normal number or zero, clearing FR and FI.
    fn fp_class(&mut self, r: Value) {
        self.pend(Fprf::Class(r));
    }

    fn pend(&mut self, f: Fprf) {
        self.touched |= 1 << FPSCR;
        self.dirty |= 1 << FPSCR;
        self.fprf = Some(f);
    }

    /// FPRF for a normal number or zero.
    fn class(&mut self, r: Value) -> Value {
        let bits = self.b.ins().bitcast(I64, MemFlagsData::new(), r);
        let sign = self.b.ins().ushr_imm_u(bits, 63);
        let sign = self.low(sign);
        let four = self.imm32(4);
        let normal = self.b.ins().ishl(four, sign);
        let zero = self.b.ins().ishl_imm_u(sign, 4);
        let two = self.imm32(2);
        let zero = self.b.ins().bor(zero, two);
        let mag = self.b.ins().ishl_imm_u(bits, 1);
        self.b.ins().select(mag, normal, zero)
    }
}

/// The displacement and size of a load or store that has them, and whether
/// it is a store.
fn displacement_form(i: Insn) -> Option<(i64, i64, bool)> {
    let (size, write) = match i.opcd() {
        32 | 33 | 48 | 49 => (4, false),
        34 | 35 => (1, false),
        40..=43 => (2, false),
        50 | 51 => (8, false),
        36 | 37 | 52 | 53 => (4, true),
        38 | 39 => (1, true),
        44 | 45 => (2, true),
        54 | 55 => (8, true),
        58 if i.0 & 3 < 2 => (8, false),
        58 if i.0 & 3 == 2 => (4, false),
        62 if i.0 & 3 < 2 => (8, true),
        _ => return None,
    };
    Some((if i.opcd() >= 58 { i.ds() } else { i.simm() }, size, write))
}

/// Whether an instruction could change a general register. Saying so in vain
/// only costs speed.
fn may_change(i: Insn, r: usize) -> bool {
    match i.opcd() {
        2..=6 | 10 | 11 | 16..=19 | 59 | 63 => false,
        7 | 8 | 12..=15 => i.rt() == r,
        20..=30 => i.ra() == r,
        36..=39 | 44 | 45 | 48..=55 => i.opcd() & 1 != 0 && i.ra() == r,
        62 => i.0 & 3 == 1 && i.ra() == r,
        32..=35 | 40..=43 | 58 => i.rt() == r || i.ra() == r && (i.opcd() & 1 != 0 || i.0 & 3 == 1),
        31 => i.rt() == r || i.ra() == r,
        _ => true,
    }
}

fn int_type(size: u8) -> ir::Type {
    match size {
        1 => I8,
        2 => I16,
        4 => I32,
        _ => I64,
    }
}

/// The registers an instruction run by the interpreter may change.
fn clobbers(i: Insn) -> Set {
    const OTHER: Set = 1 << CA | 1 << SO | CR_SET | 1 << FPSCR;
    let from = |r: usize| (!0u32 << r) as Set;
    let target = 1 << i.rt() | 1 << i.ra() | 1 << (FPR + i.rt()) | OTHER;
    match i.opcd() {
        // VMX only reports to CR6.
        4..=6 => 1 << (CR + 6),
        46 => from(i.rt()),
        31 if matches!(i.xo10(), 533 | 597) => u32::MAX as Set,
        _ => target,
    }
}
