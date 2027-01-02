//! Xenos GPU: register file and command processor.
//!
//! The CPU reaches the GPU through a 128 KB register window (PCI BAR0,
//! programmed to 0xEC80_0000): big-endian 32-bit registers at index * 4.
//! Work is submitted through a ring buffer of PM4 packets in DRAM. The
//! command processor here interprets the packets directly (the real chip
//! runs microcode the driver uploads; that microcode is stored and read
//! back but not executed). Packets run to completion as soon as the
//! write pointer moves, so the GPU looks infinitely fast; a wait packet
//! whose condition is not met parks the processor until the next poll.
//!
//! Register numbers follow the ATI Yamato/Adreno 2xx family the Xenos
//! belongs to; the ring-buffer and display offsets are the ones the
//! Free60 Linux drivers program.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use xe_gpu::scanout::Front;
use xe_gpu::{Graphics, Indices};

use crate::display::{self, Display};
use crate::edram_link::{Link, Port};
use crate::menu::Watch;

pub const BASE: u64 = 0x200_EC80_0000;
pub const SIZE: u64 = 0x2_0000;

/// Register indices (dword offsets).
pub mod reg {
    pub const RBBM_SOFT_RESET: u32 = 0x003C;
    pub const CP_RB_BASE: u32 = 0x01C0;
    pub const CP_RB_CNTL: u32 = 0x01C1;
    pub const CP_RB_RPTR_ADDR: u32 = 0x01C3;
    pub const CP_RB_RPTR: u32 = 0x01C4;
    pub const CP_RB_WPTR: u32 = 0x01C5;
    pub const CP_RB_RPTR_WR: u32 = 0x01C7;
    pub const SCRATCH_UMSK: u32 = 0x01DC;
    pub const SCRATCH_ADDR: u32 = 0x01DD;
    pub const CP_INT_CNTL: u32 = 0x01F2;
    pub const CP_INT_STATUS: u32 = 0x01F3;
    pub const CP_INT_ACK: u32 = 0x01F4;
    pub const CP_ME_CNTL: u32 = 0x01F6;
    pub const CP_ME_RAM_WADDR: u32 = 0x01F8;
    pub const CP_ME_RAM_RADDR: u32 = 0x01F9;
    pub const CP_ME_RAM_DATA: u32 = 0x01FA;
    pub const CP_PFP_UCODE_ADDR: u32 = 0x045F;
    pub const CP_PFP_UCODE_DATA: u32 = 0x0460;
    pub const SCRATCH_REG0: u32 = 0x0578;
    pub const SCRATCH_REG7: u32 = 0x057F;
    pub const WAIT_UNTIL: u32 = 0x05C8;
    pub const RBBM_STATUS: u32 = 0x05D0;
    /// Indirect access to the embedded DRAM die: read address, data.
    pub const EDRAM_READ: u32 = 0x3C44 / 4;
    pub const EDRAM_DATA: u32 = 0x3C48 / 4;
    /// Link signatures seen by the GPU, towards the die and back.
    pub const LINK_SIG_OUT: u32 = 0x3CA4 / 4;
    pub const LINK_SIG_IN: u32 = 0x3CA8 / 4;
    /// Status word polled during display bring-up (meaning of the other
    /// bits unknown).
    pub const DISPLAY_STATUS: u32 = 0x0A07;
    pub const RB_MODECONTROL: u32 = 0x2208;
    pub const RB_SAMPLE_COUNT_ADDR: u32 = 0x2325;
    pub const D1CRTC_6028: u32 = 0x6028 / 4;
    pub const LUT_AUTOFILL: u32 = 0x64A0 / 4;
    /// Video encoder (ANA) indirect access: address, then data. The
    /// address register changes once a transfer completes.
    pub const ANA_ADDR: u32 = 0x7950 / 4;
    pub const ANA_DATA: u32 = 0x7954 / 4;
    /// Display controller, primary graphics surface.
    pub const D1GRPH_ENABLE: u32 = 0x6100 / 4;
    pub const D1GRPH_CONTROL: u32 = 0x6104 / 4;
    pub const D1GRPH_PRIMARY_SURFACE_ADDRESS: u32 = 0x6110 / 4;
    pub const D1GRPH_PITCH: u32 = 0x6120 / 4;
    pub const D1GRPH_X_END: u32 = 0x6134 / 4;
    pub const D1GRPH_Y_END: u32 = 0x6138 / 4;
    /// The part of the surface that is on screen: width in the high half, height in the low.
    pub const D1MODE_VIEWPORT_SIZE: u32 = 0x6584 / 4;
}

/// PM4 type-3 opcodes.
pub mod op {
    pub const NOP: u8 = 0x10;
    pub const REG_RMW: u8 = 0x21;
    pub const DRAW_INDX: u8 = 0x22;
    pub const VIZ_QUERY: u8 = 0x23;
    pub const SET_STATE: u8 = 0x25;
    pub const WAIT_FOR_IDLE: u8 = 0x26;
    pub const IM_LOAD: u8 = 0x27;
    pub const IM_LOAD_IMMEDIATE: u8 = 0x2B;
    pub const SET_CONSTANT: u8 = 0x2D;
    pub const LOAD_CONSTANT_CONTEXT: u8 = 0x2E;
    pub const LOAD_ALU_CONSTANT: u8 = 0x2F;
    pub const DRAW_INDX_2: u8 = 0x36;
    pub const INDIRECT_BUFFER_PFD: u8 = 0x37;
    pub const INVALIDATE_STATE: u8 = 0x3B;
    pub const WAIT_REG_MEM: u8 = 0x3C;
    pub const MEM_WRITE: u8 = 0x3D;
    pub const REG_TO_MEM: u8 = 0x3E;
    pub const INDIRECT_BUFFER: u8 = 0x3F;
    pub const COND_WRITE: u8 = 0x45;
    pub const EVENT_WRITE: u8 = 0x46;
    pub const ME_INIT: u8 = 0x48;
    pub const SET_SHADER_BASES: u8 = 0x4A;
    pub const MEM_WRITE_CNTR: u8 = 0x4F;
    pub const SET_BIN_MASK: u8 = 0x50;
    pub const SET_BIN_SELECT: u8 = 0x51;
    pub const WAIT_REG_EQ: u8 = 0x52;
    pub const WAIT_REG_GTE: u8 = 0x53;
    pub const INTERRUPT: u8 = 0x54;
    pub const SET_CONSTANT2: u8 = 0x55;
    pub const SET_SHADER_CONSTANTS: u8 = 0x56;
    pub const EVENT_WRITE_SHD: u8 = 0x58;
    pub const EVENT_WRITE_EXT: u8 = 0x5A;
    pub const EVENT_WRITE_ZPD: u8 = 0x5B;
    pub const WAIT_UNTIL_READ: u8 = 0x5C;
    pub const WAIT_IB_PFD_COMPLETE: u8 = 0x5D;
    pub const CONTEXT_UPDATE: u8 = 0x5E;
    pub const SET_BIN_MASK_LO: u8 = 0x60;
    pub const SET_BIN_MASK_HI: u8 = 0x61;
    pub const SET_BIN_SELECT_LO: u8 = 0x62;
    pub const SET_BIN_SELECT_HI: u8 = 0x63;

    pub fn name(o: u8) -> &'static str {
        match o {
            NOP => "NOP",
            REG_RMW => "REG_RMW",
            DRAW_INDX => "DRAW_INDX",
            VIZ_QUERY => "VIZ_QUERY",
            SET_STATE => "SET_STATE",
            WAIT_FOR_IDLE => "WAIT_FOR_IDLE",
            IM_LOAD => "IM_LOAD",
            IM_LOAD_IMMEDIATE => "IM_LOAD_IMMEDIATE",
            SET_CONSTANT => "SET_CONSTANT",
            LOAD_CONSTANT_CONTEXT => "LOAD_CONSTANT_CONTEXT",
            LOAD_ALU_CONSTANT => "LOAD_ALU_CONSTANT",
            DRAW_INDX_2 => "DRAW_INDX_2",
            INDIRECT_BUFFER_PFD => "INDIRECT_BUFFER_PFD",
            INVALIDATE_STATE => "INVALIDATE_STATE",
            WAIT_REG_MEM => "WAIT_REG_MEM",
            MEM_WRITE => "MEM_WRITE",
            REG_TO_MEM => "REG_TO_MEM",
            INDIRECT_BUFFER => "INDIRECT_BUFFER",
            COND_WRITE => "COND_WRITE",
            EVENT_WRITE => "EVENT_WRITE",
            ME_INIT => "ME_INIT",
            SET_SHADER_BASES => "SET_SHADER_BASES",
            MEM_WRITE_CNTR => "MEM_WRITE_CNTR",
            SET_BIN_MASK => "SET_BIN_MASK",
            SET_BIN_SELECT => "SET_BIN_SELECT",
            WAIT_REG_EQ => "WAIT_REG_EQ",
            WAIT_REG_GTE => "WAIT_REG_GTE",
            INTERRUPT => "INTERRUPT",
            SET_CONSTANT2 => "SET_CONSTANT2",
            SET_SHADER_CONSTANTS => "SET_SHADER_CONSTANTS",
            EVENT_WRITE_SHD => "EVENT_WRITE_SHD",
            EVENT_WRITE_EXT => "EVENT_WRITE_EXT",
            EVENT_WRITE_ZPD => "EVENT_WRITE_ZPD",
            WAIT_UNTIL_READ => "WAIT_UNTIL_READ",
            WAIT_IB_PFD_COMPLETE => "WAIT_IB_PFD_COMPLETE",
            CONTEXT_UPDATE => "CONTEXT_UPDATE",
            SET_BIN_MASK_LO => "SET_BIN_MASK_LO",
            SET_BIN_MASK_HI => "SET_BIN_MASK_HI",
            SET_BIN_SELECT_LO => "SET_BIN_SELECT_LO",
            SET_BIN_SELECT_HI => "SET_BIN_SELECT_HI",
            _ => "?",
        }
    }
}

/// Register file size: control registers, context registers (0x2000+)
/// and the shader constant banks (0x4000+). Covers the whole window.
const REGS: usize = 0x8000;
const ME_HALT: u32 = 0x1000_0000;
const RAM_MASK: u32 = 0x1FFF_FFFF;

/// Where the command processor is reading.
#[derive(Debug, Clone, Copy, Default)]
struct Frame {
    /// Base address (bytes) and size (dwords) of the buffer.
    base: u32,
    size: u32,
    /// Next dword to read.
    pos: u32,
    /// True for the ring buffer (positions wrap; the end is WPTR).
    ring: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Draw {
    pub prim: u32,
    pub count: u32,
    pub indexed: bool,
}

/// What the next packet is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    Draw,
    /// Only the command processor knows.
    Quiet,
    /// CPUs could notice.
    Loud,
}

/// Everything a draw depends on besides memory, kept for `--draws`.
#[derive(Debug, Clone)]
pub struct DrawState {
    pub initiator: u32,
    pub regs: Vec<u32>,
    pub shaders: [Vec<u32>; 2],
    /// The colour target afterwards, when asked for: size and RGBA.
    pub image: Option<(u32, u32, Vec<u8>)>,
}

#[derive(Debug)]
pub struct Gpu {
    pub regs: Vec<u32>,
    me_ram: Vec<u32>,
    pfp_ram: Vec<u32>,
    pfp_addr: usize,
    /// Indirect-buffer stack under the ring buffer frame.
    stack: Vec<Frame>,
    /// Set while a wait packet's condition is false.
    pub stalled: bool,
    /// Shader microcode loaded with IM_LOAD(_IMMEDIATE): vertex, pixel.
    pub shaders: [Vec<u32>; 2],
    pub packet_counts: BTreeMap<u8, u64>,
    pub reg_reads: BTreeMap<u32, u64>,
    pub reg_writes: BTreeMap<u32, u64>,
    pub log: VecDeque<String>,
    pub draws: u64,
    pub last_draws: VecDeque<Draw>,
    pub renderer: Graphics,
    /// Leave new commands until [`Gpu::catch_up`]: they may take pages of
    /// memory away from CPU threads that are running.
    pub defer: bool,
    kicked: bool,
    /// Commands were left for [`Gpu::step_beside`].
    behind: bool,
    /// Whether to leave any.
    beside: bool,
    /// How far into the ring the CPUs had put commands when it last looked.
    announced: u32,
    link: Link,
    /// Leave draws and resolves out: much faster, and nothing on screen
    /// changes. For looking at what the CPUs do later on.
    pub blind: bool,
    /// Records the state of every draw when set.
    pub capture: Option<Vec<DrawState>>,
    pub capture_images: bool,
    /// The kernel does not test EDRAM, so that nothing has to be drawn as
    /// exactly as the test wants it.
    pub untested: bool,
    /// Interrupts to deliver: threads the command processor asked for, and
    /// the display's.
    pub cp_irq: u32,
    pub display_irq: bool,
    pub display: Display,
    pub swaps: u64,
    /// When each new picture came, and the console's time then, if anyone
    /// wants to know.
    pub flips: Option<Vec<(std::time::Instant, u64)>>,
    pub menu: Option<Watch>,
    /// Tile predication: packets with the predicate bit run only while
    /// these share a bit.
    bin_mask: u64,
    bin_select: u64,
    /// Video encoder registers written through ANA_ADDR/ANA_DATA.
    pub ana: BTreeMap<u32, u32>,
}

impl Default for Gpu {
    fn default() -> Self {
        Gpu {
            regs: vec![0; REGS],
            me_ram: vec![0; 0x1000],
            pfp_ram: vec![0; 0x1000],
            pfp_addr: 0,
            stack: Vec::new(),
            stalled: false,
            shaders: [Vec::new(), Vec::new()],
            packet_counts: BTreeMap::new(),
            reg_reads: BTreeMap::new(),
            reg_writes: BTreeMap::new(),
            log: VecDeque::new(),
            draws: 0,
            last_draws: VecDeque::new(),
            renderer: Graphics::default(),
            defer: false,
            kicked: false,
            behind: false,
            beside: false,
            announced: 0,
            link: Link::default(),
            blind: false,
            capture: None,
            capture_images: false,
            untested: false,
            cp_irq: 0,
            display_irq: false,
            display: Display::default(),
            swaps: 0,
            flips: None,
            menu: None,
            bin_mask: !0,
            bin_select: !0,
            ana: BTreeMap::new(),
        }
    }
}

/// Apply a PM4 endian-swap mode (low two bits of an address).
fn swap(v: u32, mode: u32) -> u32 {
    match mode & 3 {
        0 => v,
        1 => ((v & 0x00FF_00FF) << 8) | ((v >> 8) & 0x00FF_00FF),
        2 => v.swap_bytes(),
        _ => v.rotate_left(16),
    }
}

fn rd(ram: &[u8], addr: u32) -> u32 {
    let a = (addr & RAM_MASK & !3) as usize;
    u32::from_be_bytes(ram[a..a + 4].try_into().unwrap())
}

fn wr(ram: &mut [u8], addr: u32, v: u32) {
    let a = (addr & RAM_MASK & !3) as usize;
    ram[a..a + 4].copy_from_slice(&v.to_be_bytes());
}

/// Memory write with the address's endian mode. DRAM holds bytes in CPU
/// (big-endian) order; the GPU is little-endian, so mode 2 (8-in-32)
/// lands a value the CPU reads back unchanged.
fn wr_swapped(ram: &mut [u8], addr: u32, v: u32) {
    let le = swap(v, addr);
    let a = (addr & RAM_MASK & !3) as usize;
    let p = ram[a..a + 4].as_mut_ptr() as *mut u32;
    assert!(p.is_aligned());
    // CPUs may be reading it.
    // SAFETY: it is a dword of `ram`, and aligned.
    unsafe { AtomicU32::from_ptr(p) }.store(le.to_le(), Relaxed);
}

fn rd_swapped(ram: &[u8], addr: u32) -> u32 {
    let a = (addr & RAM_MASK & !3) as usize;
    swap(u32::from_le_bytes(ram[a..a + 4].try_into().unwrap()), addr)
}

/// The vertex indices a draw initiator asks for: read from memory, carried
/// in the packet, or counted up from zero.
fn draw_indices(args: &[u32], ram: &[u8]) -> Indices {
    let at = |i: usize| args.get(i).copied().unwrap_or(0);
    let (count, wide) = (at(0) >> 16, at(0) >> 11 & 1 != 0);
    let halves = |w: u32, n: u32| if n & 1 == 0 { w & 0xFFFF } else { w >> 16 };
    match at(0) >> 6 & 3 {
        0 => {
            let (base, mode) = (at(1), at(2) >> 30);
            Indices::List(
                (0..count)
                    .map(|n| {
                        if wide {
                            rd_swapped(ram, (base & !3).wrapping_add(4 * n) | mode)
                        } else {
                            let a = (base & !1).wrapping_add(2 * n);
                            halves(rd_swapped(ram, a & !3 | mode), a >> 1)
                        }
                    })
                    .collect(),
            )
        }
        1 => Indices::List((0..count).map(|n| if wide { at(1 + n as usize) } else { halves(at(1 + n as usize / 2), n) }).collect()),
        _ => Indices::Auto(count),
    }
}

impl Gpu {
    pub fn handles(addr: u64) -> bool {
        (BASE..BASE + SIZE).contains(&addr)
    }

    fn note(&mut self, s: String) {
        if self.log.len() == 400 {
            self.log.pop_front();
        }
        self.log.push_back(s);
    }

    pub fn read(&mut self, addr: u64) -> u32 {
        let r = ((addr - BASE) >> 2) as u32;
        *self.reg_reads.entry(r).or_default() += 1;
        match r {
            reg::RBBM_STATUS => {
                // Busy while a wait packet holds the command processor too.
                if self.stalled || self.kicked || self.behind { 0x8000_0000 } else { 0 }
            }
            reg::DISPLAY_STATUS => {
                // Bit 1 follows the display enable the kernel sets in
                // D1CRTC 0x6028 bit 24 (it waits for it after setting).
                let crtc = self.regs[reg::D1CRTC_6028 as usize];
                self.regs[r as usize] | if crtc & 0x0100_0000 != 0 { 2 } else { 0 }
            }
            display::INT_STATUS => self.display.status(),
            display::V_COUNTER => self.display.shown(&self.regs),
            // The gamma table fills itself at once: bit 1 is "done".
            reg::LUT_AUTOFILL => (self.regs[r as usize] & 1) * 3,
            reg::EDRAM_DATA => match self.regs[reg::EDRAM_READ as usize] {
                0x0041 => self.signature(Port::DieIn),
                0x1041 => self.signature(Port::DieOut),
                _ => self.regs[r as usize],
            },
            reg::LINK_SIG_OUT => self.signature(Port::GpuOut),
            reg::LINK_SIG_IN => self.signature(Port::GpuIn),
            reg::ANA_DATA => {
                let a = self.regs[reg::ANA_ADDR as usize] & 0x7FFF_FFFF;
                self.ana.get(&a).copied().unwrap_or(0)
            }
            reg::CP_ME_RAM_DATA => {
                let a = self.regs[reg::CP_ME_RAM_RADDR as usize] as usize;
                self.regs[reg::CP_ME_RAM_RADDR as usize] += 1;
                self.me_ram.get(a).copied().unwrap_or(0)
            }
            reg::CP_PFP_UCODE_DATA => {
                let v = self.pfp_ram.get(self.pfp_addr).copied().unwrap_or(0);
                self.pfp_addr += 1;
                v
            }
            _ => self.regs[r as usize],
        }
    }

    pub fn display_tick(&mut self, ticks: u64) {
        self.display_irq |= self.display.tick(&self.regs, ticks);
    }

    pub fn next_display_event(&self) -> Option<u64> {
        self.display.next_event(&self.regs)
    }

    /// The surface on screen. None before the display is set up.
    pub fn front(&self) -> Option<Front> {
        let r = |n: u32| self.regs[n as usize];
        let base = r(reg::D1GRPH_PRIMARY_SURFACE_ADDRESS);
        // The console's kernel gives the surface its width in memory, a multiple of 32: 864 for
        // the guide, whose picture has 852 (observed).
        let viewport = match r(reg::D1MODE_VIEWPORT_SIZE) >> 16 {
            0 => u32::MAX,
            width => width,
        };
        let f = Front {
            base,
            pitch: r(reg::D1GRPH_PITCH),
            width: r(reg::D1GRPH_X_END).min(viewport),
            height: r(reg::D1GRPH_Y_END),
            deep: r(reg::D1GRPH_CONTROL) >> 8 & 7 == 1,
        };
        (r(reg::D1GRPH_ENABLE) & 1 != 0 && base != 0 && (1..=4096).contains(&f.width) && (1..=4096).contains(&f.height)).then_some(f)
    }

    fn signature(&mut self, port: Port) -> u32 {
        let (word, done) = self.link.read(port, *self.renderer.hash());
        if done {
            *self.renderer.hash() = 0;
        }
        word
    }

    /// Whether the kernel's EDRAM test is still to come or going on. Each
    /// of its five passes reads the three words of the GPU's signature
    /// before and after it draws.
    fn testing(&self) -> bool {
        let n = self.reg_reads.get(&reg::LINK_SIG_IN).copied().unwrap_or(0);
        !self.untested && (n == 0 || n % 30 != 0)
    }

    /// Memory write by a packet; see [`wr_swapped`].
    fn store(&mut self, addr: u32, v: u32, ram: &mut [u8]) {
        self.renderer.before_write((addr & RAM_MASK & !3) as usize, 4, ram);
        wr_swapped(ram, addr, v);
    }

    fn before_read(&mut self, addr: u32, dwords: u32, ram: &mut [u8]) {
        self.renderer.before_read((addr & RAM_MASK & !3) as usize, dwords as usize * 4, ram);
    }

    pub fn write(&mut self, addr: u64, v: u32, ram: &mut [u8]) {
        let r = ((addr - BASE) >> 2) as u32;
        *self.reg_writes.entry(r).or_default() += 1;
        match r {
            reg::CP_ME_RAM_DATA => {
                let a = self.regs[reg::CP_ME_RAM_WADDR as usize] as usize;
                if a < self.me_ram.len() {
                    self.me_ram[a] = v;
                }
                self.regs[reg::CP_ME_RAM_WADDR as usize] += 1;
            }
            reg::CP_PFP_UCODE_ADDR => {
                self.pfp_addr = v as usize;
                self.regs[r as usize] = v;
            }
            reg::CP_PFP_UCODE_DATA => {
                if self.pfp_addr < self.pfp_ram.len() {
                    self.pfp_ram[self.pfp_addr] = v;
                }
                self.pfp_addr += 1;
            }
            reg::CP_INT_ACK => self.regs[reg::CP_INT_STATUS as usize] &= !v,
            reg::ANA_DATA => {
                let a = self.regs[reg::ANA_ADDR as usize];
                self.ana.insert(a, v);
                self.regs[r as usize] = v;
                self.regs[reg::ANA_ADDR as usize] = a | 0x8000_0000;
            }
            reg::CP_RB_RPTR_WR => {
                self.regs[r as usize] = v;
                if self.regs[reg::CP_RB_CNTL as usize] & 0x8000_0000 != 0 {
                    self.regs[reg::CP_RB_RPTR as usize] = v;
                    self.stack.clear();
                    self.stalled = false;
                }
            }
            reg::CP_RB_WPTR | reg::CP_ME_CNTL => {
                self.regs[r as usize] = v;
                self.kicked = true;
                if !self.defer {
                    self.catch_up(false, ram);
                }
            }
            reg::CP_RB_BASE | reg::CP_RB_CNTL => {
                self.regs[r as usize] = v;
                self.stack.clear();
                self.stalled = false;
            }
            _ => self.write_reg(r, v, ram),
        }
    }

    /// A register write from a packet or the CPU, with its side effects.
    fn write_reg(&mut self, r: u32, v: u32, ram: &mut [u8]) {
        let Some(slot) = self.regs.get_mut(r as usize) else { return };
        *slot = v;
        if (reg::SCRATCH_REG0..=reg::SCRATCH_REG7).contains(&r) {
            // Scratch registers enabled in SCRATCH_UMSK are mirrored to
            // memory at SCRATCH_ADDR: the driver's fences.
            let n = r - reg::SCRATCH_REG0;
            if self.regs[reg::SCRATCH_UMSK as usize] & (1 << n) != 0 {
                let a = self.regs[reg::SCRATCH_ADDR as usize] + 4 * n;
                self.renderer.before_write((a & RAM_MASK & !3) as usize, 4, ram);
                wr(ram, a, v);
            }
        }
        if r == reg::D1GRPH_PRIMARY_SURFACE_ADDRESS {
            self.swaps += 1;
            let now = self.display.now();
            if let Some(f) = &mut self.flips {
                f.push((std::time::Instant::now(), now));
            }
            if let Some(t) = &mut self.renderer.trace {
                t.swap();
            }
        }
        self.display_irq |= self.display.write(&self.regs, r, v);
    }

    fn ring_size(&self) -> u32 {
        2u32 << (self.regs[reg::CP_RB_CNTL as usize] & 0x3F).min(24)
    }

    /// Read the next packet dword from the current frame.
    fn fetch(&mut self, ram: &[u8]) -> u32 {
        let size = self.ring_size();
        let f = self.stack.last_mut().unwrap();
        let a = f.base.wrapping_add(4 * f.pos);
        f.pos += 1;
        if f.ring && f.pos >= size {
            f.pos = 0;
        }
        rd(ram, a)
    }

    /// Dwords left in the current frame.
    fn avail(&self) -> u32 {
        let f = self.stack.last().unwrap();
        if f.ring {
            let size = self.ring_size();
            let w = self.announced % size;
            (w + size - f.pos) % size
        } else {
            f.size - f.pos
        }
    }

    /// Dwords the packet at the current position takes, header included.
    fn packet_len(&self, ram: &[u8]) -> u32 {
        let f = self.stack.last().unwrap();
        let h = rd(ram, f.base.wrapping_add(4 * f.pos));
        match h >> 30 {
            0 | 3 => ((h >> 16) & 0x3FFF) + 2,
            1 => 3,
            _ => 1,
        }
    }

    /// Carry out the commands the CPUs have announced, if any. With `beside`,
    /// only up to the next draw: CPU threads are about to run, and
    /// [`Gpu::step_beside`] can go on next to them.
    pub fn catch_up(&mut self, beside: bool, ram: &mut [u8]) {
        self.beside = beside;
        if std::mem::take(&mut self.kicked) || self.behind {
            self.run(ram);
        }
    }

    /// Whether commands can be carried out while CPU threads run. The
    /// software renderer reads memory when it gets to it.
    pub fn can_go_beside(&self) -> bool {
        self.renderer.can_go_beside() && !self.testing() && self.capture.is_none()
    }

    pub fn kicked(&self) -> bool {
        self.kicked
    }

    /// Whether there are commands for [`Gpu::step_beside`].
    pub fn behind(&self) -> bool {
        self.behind
    }

    /// Run packets until the ring is drained or a wait blocks, or as far as
    /// [`Gpu::catch_up`] was told.
    pub fn run(&mut self, ram: &mut [u8]) {
        self.behind = false;
        // The micro engine is halted while the driver loads its microcode.
        if self.regs[reg::CP_ME_CNTL as usize] & ME_HALT == 0 {
            self.packets(ram);
        }
        if !self.behind {
            self.renderer.flush(ram);
        }
    }

    fn packets(&mut self, ram: &mut [u8]) {
        if self.stack.is_empty() {
            self.stack.push(Frame {
                base: self.regs[reg::CP_RB_BASE as usize],
                size: self.ring_size(),
                pos: self.regs[reg::CP_RB_RPTR as usize],
                ring: true,
            });
        }
        self.stack[0].base = self.regs[reg::CP_RB_BASE as usize];
        self.announced = self.regs[reg::CP_RB_WPTR as usize];
        self.before_read(self.stack[0].base, self.ring_size(), ram);
        self.stalled = false;
        // The CPUs may have written anything since the last run.
        self.renderer.memory_changed(ram);
        let mut budget = 1_000_000u32;
        loop {
            budget -= 1;
            if budget == 0 {
                self.note("command processor: packet budget exhausted".into());
                break;
            }
            if self.beside && self.next(ram) == Next::Draw {
                self.behind = true;
                break;
            }
            if !self.step(ram) {
                break;
            }
        }
        self.publish_rptr(ram);
    }

    /// Carry out one packet while CPU threads run. False if there is none, or
    /// if they could notice what it does: that has to wait for
    /// [`Gpu::catch_up`], when they have stopped and know which pages of
    /// memory are in use here.
    pub fn step_beside(&mut self, ram: &mut [u8]) -> bool {
        self.behind && self.next(ram) != Next::Loud && self.step(ram)
    }

    fn next(&self, ram: &[u8]) -> Next {
        if self.stack.is_empty() || self.avail() == 0 {
            return Next::Quiet;
        }
        let f = self.stack.last().unwrap();
        let word = |n: u32| {
            let pos = f.pos + n;
            rd(ram, f.base.wrapping_add(4 * if f.ring { pos % self.ring_size() } else { pos }))
        };
        let h = word(0);
        let count = (h >> 16 & 0x3FFF) + 1;
        // Writes to registers past these have no side effects, and neither
        // has one to WAIT_UNTIL alone, which comes with many draws.
        let quiet = |r: u32, n: u32| if r >= 0x2000 || r == reg::WAIT_UNTIL && n == 1 { Next::Quiet } else { Next::Loud };
        let mode = self.regs[reg::RB_MODECONTROL as usize] & 7;
        let [vertex, pixel] = &self.shaders;
        match h >> 30 {
            0 => quiet(h & 0x7FFF, count),
            1 => Next::Loud,
            2 => Next::Quiet,
            _ => match (h >> 8 & 0x7F) as u8 {
                op::DRAW_INDX | op::DRAW_INDX_2
                    if mode != 6 && !xe_gpu::shader::stores(vertex) && !(mode == 4 && xe_gpu::shader::stores(pixel)) =>
                {
                    Next::Draw
                }
                op::SET_CONSTANT2 | op::SET_SHADER_CONSTANTS => quiet(word(1) & 0xFFFF, count - 1),
                op::NOP
                | op::INDIRECT_BUFFER
                | op::INDIRECT_BUFFER_PFD
                | op::SET_CONSTANT
                | op::LOAD_ALU_CONSTANT
                | op::IM_LOAD
                | op::IM_LOAD_IMMEDIATE
                | op::INVALIDATE_STATE
                | op::WAIT_FOR_IDLE
                | op::CONTEXT_UPDATE
                | op::EVENT_WRITE
                // It writes to memory, but nobody can tell from that which
                // memory the draws before it are done with.
                | op::EVENT_WRITE_EXT
                | op::SET_BIN_MASK
                | op::SET_BIN_SELECT
                | op::SET_BIN_MASK_LO
                | op::SET_BIN_MASK_HI
                | op::SET_BIN_SELECT_LO
                | op::SET_BIN_SELECT_HI => Next::Quiet,
                _ => Next::Loud,
            },
        }
    }

    /// Carry out one packet. False if there is none, or a wait blocks.
    fn step(&mut self, ram: &mut [u8]) -> bool {
        // Moving the read pointer empties the stack.
        if self.stack.is_empty() {
            return false;
        }
        if self.avail() == 0 {
            if self.stack.len() == 1 {
                return false;
            }
            self.stack.pop();
            return true;
        }
        if self.avail() < self.packet_len(ram) {
            if self.stack.len() == 1 {
                // The rest has not been submitted yet.
                return false;
            }
            self.note("packet runs past the end of its indirect buffer".into());
            self.stack.pop();
            return true;
        }
        let start = self.stack.last().unwrap().pos;
        if !self.packet(ram) {
            // Wait not satisfied: rewind to the packet and park.
            self.stack.last_mut().unwrap().pos = start;
            self.stalled = true;
            return false;
        }
        true
    }

    fn publish_rptr(&mut self, ram: &mut [u8]) {
        let rptr = self.stack.first().map(|f| f.pos).unwrap_or(0);
        self.regs[reg::CP_RB_RPTR as usize] = rptr;
        let cntl = self.regs[reg::CP_RB_CNTL as usize];
        let addr = self.regs[reg::CP_RB_RPTR_ADDR as usize];
        if cntl & 0x0800_0000 == 0 && addr & !3 != 0 {
            self.store(addr, rptr, ram);
        }
    }

    fn register(&self, r: u32) -> u32 {
        match r & 0x7FFF {
            display::V_COUNTER => self.display.shown(&self.regs),
            r => self.regs[r as usize],
        }
    }

    /// Compare for the wait/conditional packets. Low three bits of `info`
    /// pick the function; bit 4 selects memory (else a register).
    fn poll(&mut self, info: u32, addr: u32, reference: u32, mask: u32, ram: &mut [u8]) -> bool {
        let v = if info & 0x10 != 0 {
            self.before_read(addr, 1, ram);
            rd_swapped(ram, addr)
        } else {
            self.register(addr)
        } & mask;
        match info & 7 {
            0 => true,
            1 => v < reference,
            2 => v <= reference,
            3 => v == reference,
            4 => v != reference,
            5 => v >= reference,
            6 => v > reference,
            _ => false,
        }
    }

    /// Execute one packet. False if it is a wait whose condition is false
    /// (the caller rewinds).
    fn packet(&mut self, ram: &mut [u8]) -> bool {
        let h = self.fetch(ram);
        match h >> 30 {
            0 => {
                let count = ((h >> 16) & 0x3FFF) + 1;
                let base = h & 0x7FFF;
                let one = h & 0x8000 != 0;
                for n in 0..count {
                    let v = self.fetch(ram);
                    self.write_reg(if one { base } else { base + n }, v, ram);
                }
                true
            }
            1 => {
                let (r0, r1) = (h & 0x7FF, (h >> 11) & 0x7FF);
                let (a, b) = (self.fetch(ram), self.fetch(ram));
                self.write_reg(r0, a, ram);
                self.write_reg(r1, b, ram);
                true
            }
            2 => true,
            _ => {
                let opc = ((h >> 8) & 0x7F) as u8;
                let count = ((h >> 16) & 0x3FFF) + 1;
                let data: Vec<u32> = (0..count).map(|_| self.fetch(ram)).collect();
                // Bit 0: skip unless the current bin is selected.
                if h & 1 != 0 && self.bin_mask & self.bin_select == 0 {
                    return true;
                }
                let ok = self.type3(opc, &data, ram);
                if ok {
                    *self.packet_counts.entry(opc).or_default() += 1;
                }
                ok
            }
        }
    }

    fn set_constants(&mut self, offset_type: u32, data: &[u32], ram: &mut [u8]) {
        let index = offset_type & 0x7FF;
        let base = match (offset_type >> 16) & 0xFF {
            0 => 0x4000, // ALU constants
            1 => 0x4800, // fetch constants
            2 => 0x4900, // boolean constants
            3 => 0x4908, // loop constants
            4 => 0x2000, // context registers
            t => {
                self.note(format!("SET_CONSTANT type {t}"));
                return;
            }
        };
        for (n, &v) in data.iter().enumerate() {
            self.write_reg(base + index + n as u32, v, ram);
        }
    }

    fn type3(&mut self, opc: u8, d: &[u32], ram: &mut [u8]) -> bool {
        let at = |i: usize| d.get(i).copied().unwrap_or(0);
        if matches!(opc, op::MEM_WRITE | op::REG_TO_MEM | op::COND_WRITE | op::EVENT_WRITE_SHD | op::EVENT_WRITE_EXT) {
            self.renderer.memory_changed(ram);
        }
        match opc {
            op::ME_INIT
            | op::NOP
            | op::INVALIDATE_STATE
            | op::WAIT_FOR_IDLE
            | op::CONTEXT_UPDATE
            | op::WAIT_UNTIL_READ
            | op::WAIT_IB_PFD_COMPLETE
            | op::SET_SHADER_BASES
            | op::VIZ_QUERY
            | op::SET_STATE => {}
            op::SET_BIN_MASK => self.bin_mask = (at(0) as u64) << 32 | at(1) as u64,
            op::SET_BIN_SELECT => self.bin_select = (at(0) as u64) << 32 | at(1) as u64,
            op::SET_BIN_MASK_LO => self.bin_mask = self.bin_mask >> 32 << 32 | at(0) as u64,
            op::SET_BIN_MASK_HI => self.bin_mask = (at(0) as u64) << 32 | self.bin_mask & 0xFFFF_FFFF,
            op::SET_BIN_SELECT_LO => self.bin_select = self.bin_select >> 32 << 32 | at(0) as u64,
            op::SET_BIN_SELECT_HI => self.bin_select = (at(0) as u64) << 32 | self.bin_select & 0xFFFF_FFFF,
            op::INDIRECT_BUFFER | op::INDIRECT_BUFFER_PFD => {
                let size = at(1) & 0xF_FFFF;
                if size != 0 {
                    if self.stack.len() >= 4 {
                        self.note("indirect buffers nested too deep".into());
                    } else {
                        self.before_read(at(0), size, ram);
                        self.stack.push(Frame { base: at(0) & !3, size, pos: 0, ring: false });
                    }
                }
            }
            op::WAIT_REG_MEM => {
                return self.poll(at(0), at(1), at(2), at(3), ram);
            }
            op::WAIT_REG_EQ | op::WAIT_REG_GTE => {
                let v = self.register(at(0)) & at(2);
                return if opc == op::WAIT_REG_EQ { v == at(1) } else { v >= at(1) };
            }
            op::REG_RMW => {
                let info = at(0);
                let r = info & 0x1FFF;
                let and = if info >> 31 != 0 { self.regs[(at(1) & 0x1FFF) as usize] } else { at(1) };
                let or = if (info >> 30) & 1 != 0 { self.regs[(at(2) & 0x1FFF) as usize] } else { at(2) };
                let v = (self.regs[r as usize] & and) | or;
                self.write_reg(r, v, ram);
            }
            op::COND_WRITE => {
                let info = at(0);
                if self.poll(info, at(1), at(2), at(3), ram) {
                    if info & 0x100 != 0 {
                        self.store(at(4), at(5), ram);
                    } else {
                        self.write_reg(at(4) & 0x7FFF, at(5), ram);
                    }
                }
            }
            op::MEM_WRITE => {
                let a = at(0);
                for (n, &v) in d[1..].iter().enumerate() {
                    self.store(((a & !3) + 4 * n as u32) | (a & 3), v, ram);
                }
            }
            op::REG_TO_MEM => {
                self.store(at(1), self.register(at(0)), ram);
            }
            op::EVENT_WRITE => {}
            op::EVENT_WRITE_SHD => {
                // Event then a memory write: the driver's GPU fence.
                let v = if at(0) >> 31 != 0 { self.swaps as u32 } else { at(2) };
                self.store(at(1), v, ram);
            }
            op::EVENT_WRITE_EXT => {
                // Screen extents of the last draws, as halfwords min x,
                // max x, min y, max y (in 8-pixel units), min z, max z.
                // Reports the full range.
                let a = at(1);
                let ext: [u16; 6] = [0, 0x400, 0, 0x400, 0, 1];
                for (n, pair) in ext.chunks(2).enumerate() {
                    let v = (pair[1] as u32) << 16 | pair[0] as u32;
                    self.store(((a & !3) + 4 * n as u32) | (a & 3), v, ram);
                }
            }
            op::EVENT_WRITE_ZPD => {
                let at = self.regs[reg::RB_SAMPLE_COUNT_ADDR as usize] & RAM_MASK & !31;
                self.renderer.report_passed(at as usize, ram);
            }
            op::SET_CONSTANT => self.set_constants(at(0), &d[1..], ram),
            op::SET_CONSTANT2 | op::SET_SHADER_CONSTANTS => {
                let index = at(0) & 0xFFFF;
                for (n, &v) in d[1..].iter().enumerate() {
                    self.write_reg(index + n as u32, v, ram);
                }
            }
            op::LOAD_ALU_CONSTANT => {
                let addr = at(0) & 0x3FFF_FFFF;
                let size = at(2) & 0xFFF;
                self.before_read(addr, size, ram);
                let words: Vec<u32> = (0..size).map(|n| rd(ram, addr + 4 * n)).collect();
                self.set_constants(at(1), &words, ram);
            }
            op::IM_LOAD => {
                let kind = (at(0) & 3) as usize;
                let addr = at(0) & !3;
                let size = at(1) & 0xFFFF;
                self.before_read(addr, size, ram);
                if kind < 2 {
                    self.shaders[kind] = (0..size).map(|n| rd(ram, addr + 4 * n)).collect();
                }
            }
            op::IM_LOAD_IMMEDIATE => {
                let kind = (at(0) & 3) as usize;
                let size = (at(1) & 0xFFFF) as usize;
                if kind < 2 {
                    self.shaders[kind] = d[2..(2 + size).min(d.len())].to_vec();
                }
            }
            op::DRAW_INDX | op::DRAW_INDX_2 => {
                // VGT_DRAW_INITIATOR: primitive type in bits 0-5, source
                // select in 6-7, index count in 16-31.
                let args = if opc == op::DRAW_INDX { d.get(1..).unwrap_or(&[]) } else { d };
                let init = args.first().copied().unwrap_or(0);
                self.draws += 1;
                if let Some(c) = &mut self.capture {
                    c.push(DrawState { initiator: init, regs: self.regs.clone(), shaders: self.shaders.clone(), image: None });
                }
                if self.last_draws.len() == 32 {
                    self.last_draws.pop_front();
                }
                self.last_draws.push_back(Draw { prim: init & 0x3F, count: init >> 16, indexed: (init >> 6) & 3 == 0 });
                if let Some(menu) = &mut self.menu {
                    menu.draw(&self.regs, init, self.swaps, ram);
                }
                if self.blind {
                    return true;
                }
                // Halo 3 has the card compute the factors of its patches.
                // Waiting for them would be of no use. A copy needs its
                // corners, whatever its primitive type.
                let copies = self.regs[reg::RB_MODECONTROL as usize] & 7 == 6;
                let unused = !copies && !xe_gpu::draw::draws(init & 0x3F) && !xe_gpu::shader::stores(&self.shaders[0]);
                if init >> 6 & 3 == 0 && !unused {
                    let base = args.get(1).copied().unwrap_or(0);
                    let halves = (init >> 16) << (init >> 11 & 1);
                    self.before_read(base, halves.div_ceil(2) + 1, ram);
                }
                let indices = if unused { Indices::Auto(0) } else { draw_indices(args, ram) };
                self.renderer.exact = self.testing();
                self.renderer.draw(&self.regs, &self.shaders, init & 0x3F, indices, ram);
                if self.capture_images
                    && let Some(d) = self.capture.as_mut().and_then(|c| c.last_mut())
                {
                    d.image = Some(self.renderer.target(&self.regs, ram));
                }
            }
            op::INTERRUPT => {
                // Raise the graphics interrupt on the CPUs in the mask.
                self.regs[reg::CP_INT_STATUS as usize] |= 0x8000_0000;
                self.cp_irq |= at(0) & 0x3F;
            }
            op::MEM_WRITE_CNTR => {
                self.store(at(0), self.swaps as u32, ram);
            }
            _ => {
                self.note(format!("unknown PM4 opcode {opc:#04x} ({} dwords)", d.len()));
            }
        }
        true
    }

    /// One-line summary per register touched, for reports.
    pub fn register_report(&self) -> Vec<String> {
        let mut keys: Vec<u32> = self.reg_reads.keys().chain(self.reg_writes.keys()).copied().collect();
        keys.sort();
        keys.dedup();
        keys.iter()
            .map(|&r| {
                format!(
                    "  reg {r:#06x} (+{:#06x})  reads {:>8}  writes {:>8}  value {:#010x}",
                    r * 4,
                    self.reg_reads.get(&r).copied().unwrap_or(0),
                    self.reg_writes.get(&r).copied().unwrap_or(0),
                    self.regs[r as usize]
                )
            })
            .collect()
    }
}

xe_state::state!(Frame { base, size, pos, ring });
xe_state::state!(Gpu {
    regs, me_ram, pfp_ram, pfp_addr, stack, stalled, shaders, packet_counts, reg_reads, reg_writes, log, draws, renderer, link,
    cp_irq, display_irq, display, swaps, bin_mask, bin_select, ana,
} skip { last_draws, blind, capture, capture_images, untested, defer, kicked, behind, beside, announced, flips, menu });

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_beside_the_picture_in_memory_is_not_shown() {
        let mut g = Gpu::default();
        let set = [
            (reg::D1GRPH_ENABLE, 1),
            (reg::D1GRPH_PRIMARY_SURFACE_ADDRESS, 0x10_0000),
            (reg::D1GRPH_PITCH, 864),
            (reg::D1GRPH_X_END, 864),
            (reg::D1GRPH_Y_END, 480),
        ];
        for (r, v) in set {
            g.write(BASE + 4 * r as u64, v, &mut []);
        }
        let size = |g: &Gpu| g.front().map(|f| (f.width, f.height, f.pitch));
        assert_eq!(size(&g), Some((864, 480, 864)), "our own kernel sets no viewport");
        g.write(BASE + 4 * reg::D1MODE_VIEWPORT_SIZE as u64, 852 << 16 | 480, &mut []);
        assert_eq!(size(&g), Some((852, 480, 864)));
        g.write(BASE + 4 * reg::D1MODE_VIEWPORT_SIZE as u64, 1280 << 16 | 720, &mut []);
        assert_eq!(size(&g), Some((864, 480, 864)));
    }

    #[test]
    fn a_copy_from_edram_works_with_any_primitive_type() {
        const VERTS: u32 = 0x4000;
        const DEST: u32 = 0x8000;
        for prim in [8, 17] {
            let mut ram = vec![0u8; 0x10000];
            ram[DEST as usize..][..0x1000].fill(0xFF);
            for (n, v) in [-0.5f32, -0.5, 31.5, -0.5, 31.5, 31.5].into_iter().enumerate() {
                wr(&mut ram, VERTS + 4 * n as u32, v.to_bits());
            }
            let mut g = ring(&mut ram, 6);
            // Fetch x and y, and export them as the position.
            g.shaders[0] = vec![0x0001_2001, 0x2000, 0, 0x0008_1000, 0x0025_0B08, 2, 0xC80F_803E, 0, 0xE201_0100];
            for (r, v) in [
                (0x2000, 80),
                (0x2082, 32 << 16 | 32),
                (0x2204, 0x9_0000),
                (0x2206, 0x300),
                (0x2208, 6),
                (0x2318, 1 << 20 | 6 << 4),
                (0x2319, DEST),
                (0x231A, 32 << 16 | 32),
                (0x231B, 6 << 7),
                (0x4800, VERTS | 3),
                (0x4801, 6 << 2 | 2),
            ] {
                g.regs[r] = v;
            }
            submit(&mut g, &mut ram, 0, &[0xC000_0000 | (op::DRAW_INDX_2 as u32) << 8, 3 << 16 | 2 << 6 | prim]);
            assert!(ram[DEST as usize..][..0x1000].iter().all(|&b| b == 0), "primitive type {prim}");
        }
    }

    #[test]
    fn ring_packets_and_fences() {
        let mut ram = vec![0u8; 0x10000];
        let mut g = Gpu::default();
        let ring = 0x1000u32;
        // Ring of 2 << 6 = 128 dwords.
        g.write(BASE + 4 * reg::CP_RB_CNTL as u64, 6, &mut ram);
        g.write(BASE + 4 * reg::CP_RB_BASE as u64, ring, &mut ram);
        g.write(BASE + 4 * reg::CP_RB_RPTR_ADDR as u64, 0x2002, &mut ram);
        g.write(BASE + 4 * reg::SCRATCH_UMSK as u64, 1, &mut ram);
        g.write(BASE + 4 * reg::SCRATCH_ADDR as u64, 0x3000, &mut ram);
        let pkts = [
            // type 0: SCRATCH_REG0 = 0x1234
            reg::SCRATCH_REG0,
            0x1234,
            // type 3 EVENT_WRITE_SHD: write 7 to 0x4000 (8-in-32 swap)
            0xC000_0000 | (2 << 16) | ((op::EVENT_WRITE_SHD as u32) << 8),
            0,
            0x4002,
            7,
        ];
        for (n, w) in pkts.iter().enumerate() {
            wr(&mut ram, ring + 4 * n as u32, *w);
        }
        g.write(BASE + 4 * reg::CP_RB_WPTR as u64, pkts.len() as u32, &mut ram);
        assert_eq!(rd(&ram, 0x3000), 0x1234);
        assert_eq!(rd(&ram, 0x4000), 7);
        assert_eq!(rd(&ram, 0x2000), pkts.len() as u32);
        assert_eq!(g.regs[reg::CP_RB_RPTR as usize], pkts.len() as u32);
    }

    fn ring(ram: &mut [u8], cntl: u32) -> Gpu {
        let mut g = Gpu::default();
        g.write(BASE + 4 * reg::CP_RB_CNTL as u64, cntl, ram);
        g.write(BASE + 4 * reg::CP_RB_BASE as u64, 0x1000, ram);
        g
    }

    fn submit(g: &mut Gpu, ram: &mut [u8], at: u32, words: &[u32]) {
        for (n, w) in words.iter().enumerate() {
            wr(ram, 0x1000 + 4 * (at + n as u32), *w);
        }
        g.write(BASE + 4 * reg::CP_RB_WPTR as u64, at + words.len() as u32, ram);
    }

    #[test]
    fn moving_the_read_pointer_restarts_the_parser_there() {
        let mut ram = vec![0u8; 0x10000];
        let mut g = ring(&mut ram, 0x8000_0006);
        submit(&mut g, &mut ram, 0, &[0x2000, 1, 0x2000, 2, 0x2000, 3]);
        assert_eq!(g.regs[0x2000], 3);
        g.write(BASE + 4 * reg::CP_RB_WPTR as u64, 6, &mut ram);
        g.write(BASE + 4 * reg::CP_RB_RPTR_WR as u64, 0, &mut ram);
        submit(&mut g, &mut ram, 0, &[0x2001, 9]);
        assert_eq!((g.regs[0x2000], g.regs[0x2001]), (3, 9));
        assert_eq!(g.regs[reg::CP_RB_RPTR as usize], 2);
    }

    #[test]
    fn a_partly_submitted_packet_waits_for_the_rest() {
        let mut ram = vec![0u8; 0x10000];
        let mut g = ring(&mut ram, 6);
        wr(&mut ram, 0x1004, 0xBAD);
        submit(&mut g, &mut ram, 0, &[0x2000]);
        assert_eq!((g.regs[0x2000], g.regs[reg::CP_RB_RPTR as usize]), (0, 0));
        submit(&mut g, &mut ram, 1, &[5]);
        assert_eq!((g.regs[0x2000], g.regs[reg::CP_RB_RPTR as usize]), (5, 2));
    }

    #[test]
    fn predicated_packets_follow_the_bin_select() {
        let set = |v: u32, pred: u32| [0xC000_0000 | 1 << 16 | (op::SET_CONSTANT as u32) << 8 | pred, 0x4_0000, v];
        let select = |v: u32| [0xC000_0000 | (op::SET_BIN_SELECT_LO as u32) << 8, v];
        let mask = |v: u32| [0xC000_0000 | (op::SET_BIN_MASK_LO as u32) << 8, v];
        let hi = [0xC000_0000 | (op::SET_BIN_SELECT_HI as u32) << 8, 0];
        let mut ram = vec![0u8; 0x10000];
        let mut g = ring(&mut ram, 6);
        let mut w: Vec<u32> = Vec::new();
        w.extend(hi);
        w.extend(select(1));
        w.extend(mask(2));
        w.extend(set(7, 1));
        submit(&mut g, &mut ram, 0, &w);
        assert_eq!(g.regs[0x2000], 0);
        let at = w.len() as u32;
        let mut w: Vec<u32> = mask(1).to_vec();
        w.extend(set(7, 1));
        submit(&mut g, &mut ram, at, &w);
        assert_eq!(g.regs[0x2000], 7);
    }

    #[test]
    fn screen_extents_are_halfwords_min_first() {
        let mut ram = vec![0u8; 0x10000];
        let mut g = ring(&mut ram, 6);
        submit(&mut g, &mut ram, 0, &[0xC000_0000 | 1 << 16 | (op::EVENT_WRITE_EXT as u32) << 8, 0, 0x4001]);
        let half: Vec<u16> = ram[0x4000..0x400C].chunks(2).map(|b| u16::from_be_bytes([b[0], b[1]])).collect();
        assert_eq!(half, [0, 0x400, 0, 0x400, 0, 1]);
    }

    #[test]
    fn a_sample_count_replaces_what_the_driver_left() {
        let mut ram = vec![0xEEu8; 0x10000];
        let mut g = ring(&mut ram, 6);
        let set = [0xC000_0000 | 1 << 16 | (op::SET_CONSTANT as u32) << 8, 4 << 16 | 0x325, 0x4020];
        submit(&mut g, &mut ram, 0, &[&set[..], &[0xC000_0000 | (op::EVENT_WRITE_ZPD as u32) << 8, 0x15]].concat());
        assert_eq!(ram[0x4020..0x4040], [0; 32], "nothing has been drawn");
        assert_eq!((ram[0x401F], ram[0x4040]), (0xEE, 0xEE));
    }

    #[test]
    fn beside_the_cpus_it_stops_at_what_they_could_notice() {
        let mut ram = vec![0u8; 0x10000];
        let mut g = ring(&mut ram, 6);
        (g.defer, g.blind) = (true, true);
        let draw = [0xC000_0000 | (op::DRAW_INDX_2 as u32) << 8, 3 << 16 | 2 << 6 | 4];
        let fence = |v: u32| [0xC000_0000 | 2 << 16 | (op::EVENT_WRITE_SHD as u32) << 8, 0, 0x4002, v];
        let status = BASE + 4 * reg::RBBM_STATUS as u64;
        let words = [&[0x2000, 1][..], &fence(1), &[0x2000, 2], &draw, &[0x2000, 3], &fence(2), &draw].concat();
        submit(&mut g, &mut ram, 0, &words);
        assert_eq!(g.regs[0x2000], 0);
        assert_ne!(g.read(status), 0, "there is work");

        // Between rounds it goes as far as the first draw.
        g.catch_up(true, &mut ram);
        assert_eq!((g.regs[0x2000], rd(&ram, 0x4000), g.draws), (2, 1, 0));
        // More commands do not count before the next round.
        submit(&mut g, &mut ram, words.len() as u32, &[0x2000, 4]);
        while g.step_beside(&mut ram) {}
        assert_eq!((g.regs[0x2000], rd(&ram, 0x4000), g.draws), (3, 1, 1));
        assert_eq!(g.regs[reg::CP_RB_RPTR as usize], 8, "not told yet");
        g.catch_up(true, &mut ram);
        assert_eq!((g.regs[0x2000], rd(&ram, 0x4000), g.draws), (3, 2, 1));
        while g.step_beside(&mut ram) {}
        assert_eq!((g.regs[0x2000], g.draws), (4, 2));
        g.catch_up(true, &mut ram);
        assert_eq!(g.regs[reg::CP_RB_RPTR as usize], words.len() as u32 + 2);
        assert_eq!(g.read(status), 0);

        // What comes with every draw does not keep the next one.
        let extents = [0xC000_0000 | 1 << 16 | (op::EVENT_WRITE_EXT as u32) << 8, 0, 0x5002];
        let at = g.regs[reg::CP_RB_WPTR as usize];
        submit(&mut g, &mut ram, at, &[&draw[..], &extents, &[reg::WAIT_UNTIL, 0], &draw, &fence(3)].concat());
        g.catch_up(true, &mut ram);
        while g.step_beside(&mut ram) {}
        assert_eq!((g.draws, rd(&ram, 0x5000), rd(&ram, 0x4000)), (4, 0x400_0000, 2));

        // A packet that starts there and goes on to others does.
        let at = g.regs[reg::CP_RB_WPTR as usize];
        submit(&mut g, &mut ram, at, &[&draw[..], &[1 << 16 | reg::WAIT_UNTIL, 0, 0], &draw].concat());
        g.catch_up(true, &mut ram);
        while g.step_beside(&mut ram) {}
        assert_eq!(g.draws, 5);

        // Nor does a draw go beside them whose vertices or pixels write to
        // memory: that shader has an allocation of type 3.
        g.catch_up(true, &mut ram);
        g.regs[reg::RB_MODECONTROL as usize] = 4;
        while g.step_beside(&mut ram) {}
        for (kind, draws) in [(0, 7), (1, 8)] {
            g.shaders = Default::default();
            g.shaders[kind] = vec![0, 12 << 12 | 3 << 9, 0];
            let at = g.regs[reg::CP_RB_WPTR as usize];
            submit(&mut g, &mut ram, at, &draw);
            g.catch_up(true, &mut ram);
            assert!(!g.step_beside(&mut ram), "shader {kind}");
            assert_eq!(g.draws, draws);
        }
    }

    #[test]
    fn wait_parks_until_memory_changes() {
        let mut ram = vec![0u8; 0x10000];
        let mut g = Gpu::default();
        g.write(BASE + 4 * reg::CP_RB_CNTL as u64, 6, &mut ram);
        g.write(BASE + 4 * reg::CP_RB_BASE as u64, 0x1000, &mut ram);
        let pkts = [
            0xC000_0000 | (4 << 16) | ((op::WAIT_REG_MEM as u32) << 8),
            0x13, // memory, equal
            0x5002,
            1,
            0xFFFF_FFFF,
            10,
        ];
        for (n, w) in pkts.iter().enumerate() {
            wr(&mut ram, 0x1000 + 4 * n as u32, *w);
        }
        g.write(BASE + 4 * reg::CP_RB_WPTR as u64, 6, &mut ram);
        assert!(g.stalled);
        assert_eq!(g.regs[reg::CP_RB_RPTR as usize], 0);
        wr(&mut ram, 0x5000, 1);
        g.run(&mut ram);
        assert!(!g.stalled);
        assert_eq!(g.regs[reg::CP_RB_RPTR as usize], 6);
    }

    #[test]
    fn packets_see_the_line_on_screen() {
        let mut ram = vec![0u8; 0x10000];
        let mut g = ring(&mut ram, 6);
        g.write(BASE + 4 * display::V_TOTAL as u64, 749, &mut ram);
        g.write(BASE + 4 * display::V_BLANK as u64, 25 << 16 | 745, &mut ram);
        let wait = [0xC000_0000 | 4 << 16 | (op::WAIT_REG_MEM as u32) << 8, 5, display::V_COUNTER, 720, u32::MAX, 10];
        let store = [0xC000_0000 | 1 << 16 | (op::REG_TO_MEM as u32) << 8, display::V_COUNTER, 0x5002];
        // Scan-out begins among the dark lines.
        g.display_tick(display::FRAME / 2);
        submit(&mut g, &mut ram, 0, &[&wait[..], &store].concat());
        assert!(g.stalled, "line {}", g.display.shown(&g.regs));
        g.display_tick(display::FRAME / 2 - 1);
        g.run(&mut ram);
        assert!(!g.stalled);
        assert!((720..750).contains(&rd(&ram, 0x5000)), "{}", rd(&ram, 0x5000));
    }
}
