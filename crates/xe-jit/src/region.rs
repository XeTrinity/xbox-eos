//! Which instructions to compile together: everything reachable from an
//! entry point by direct branches inside its 4 KB page, up to a limit and to
//! where code that has been compiled often enough goes on.

use xe_cpu::insn::Insn;

/// Instructions in one page.
pub const PAGE: usize = 1024;
const MAX_INSNS: usize = 96;
/// Each block needs the budget for all of it, so long runs are split.
const MAX_BLOCK: usize = 32;

/// Where control goes after an instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Next,
    /// `b`: always to this word of the page, if it is in the page.
    Jump(Option<usize>),
    /// `bc`: there or on.
    Branch(Option<usize>),
    /// `bclr`, `bcctr` that may fall through.
    MaybeLeave,
    /// Never on to the next instruction inside the region.
    Leave,
}

/// A direct branch's target as an offset from the branch (or an absolute
/// address when AA is set).
pub fn displacement(i: Insn) -> i64 {
    if i.opcd() == 18 { i.li() } else { i.bd() }
}

pub fn flow(at: usize, w: u32, real_mode_fetch: bool) -> Flow {
    let i = Insn(w);
    let target = || {
        let t = at as i64 + displacement(i) / 4;
        (!i.aa() && !i.lk() && (0..PAGE as i64).contains(&t)).then_some(t as usize)
    };
    let always = i.bo() & 0x14 == 0x14;
    match i.opcd() {
        0 | 17 => Flow::Leave,
        18 => Flow::Jump(target()),
        16 if always => Flow::Jump(target()),
        16 => Flow::Branch(target()),
        19 => match i.xo10() {
            16 | 528 if always => Flow::Leave,
            16 | 528 => Flow::MaybeLeave,
            18 | 274 => Flow::Leave,
            // Instruction fetch may see a new HRMOR from here on.
            150 if real_mode_fetch => Flow::Leave,
            _ => Flow::Next,
        },
        31 => match i.xo10() {
            // MSR and translation changes.
            // The spin-wait hints: the scheduler takes over.
            444 if matches!(w & 0xFFFF_F800, 0x7C21_0800 | 0x7FFF_F800) => Flow::Leave,
            146 | 306 | 274 | 370 | 402 | 434 | 498 => Flow::Leave,
            178 if w >> 16 & 1 == 0 => Flow::Leave,
            467 if !crate::translate::mtspr_is_plain(i.spr()) => Flow::Leave,
            _ => Flow::Next,
        },
        _ => Flow::Next,
    }
}

/// A run of instructions entered only at the top.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub start: usize,
    pub len: usize,
}

#[derive(Debug, Default)]
pub struct Region {
    /// The entry block first, then in address order.
    pub blocks: Vec<Block>,
    /// The block starting at each word of the page.
    pub at: Vec<Option<u16>>,
    /// The 128-byte lines of the page the code came from.
    pub lines: u32,
}

impl Region {
    /// `stop(i)`: whether word `i` has to be left to the interpreter.
    /// `elsewhere(i)`: whether to go on at `i` in code of its own.
    pub fn find(words: &[u32; PAGE], entry: usize, real_mode_fetch: bool, stop: impl Fn(usize) -> bool, elsewhere: impl Fn(usize) -> bool) -> Region {
        let mut seen = [false; PAGE];
        let mut leader = [false; PAGE];
        let mut queue = std::collections::VecDeque::from([entry]);
        leader[entry] = true;
        let mut total = 0;
        while let Some(start) = queue.pop_front() {
            let mut i = start;
            while i < PAGE && !seen[i] && total < MAX_INSNS && !stop(i) && (i == entry || !elsewhere(i)) {
                seen[i] = true;
                total += 1;
                let f = flow(i, words[i], real_mode_fetch);
                let target = match f {
                    Flow::Jump(t) | Flow::Branch(t) => t,
                    _ => None,
                };
                if matches!(f, Flow::Branch(_) | Flow::MaybeLeave) && i + 1 < PAGE {
                    leader[i + 1] = true;
                }
                if let Some(t) = target {
                    leader[t] = true;
                    queue.push_back(t);
                }
                if matches!(f, Flow::Leave | Flow::Jump(_)) {
                    break;
                }
                i += 1;
            }
        }
        let mut r = Region { at: vec![None; PAGE], ..Default::default() };
        let starts = std::iter::once(entry).chain((0..PAGE).filter(|&i| leader[i] && i != entry));
        for start in starts.filter(|&i| seen[i]).collect::<Vec<_>>() {
            let mut s = start;
            let mut i = start;
            loop {
                r.lines |= 1 << (i / 32);
                let ends = flow(i, words[i], real_mode_fetch) != Flow::Next;
                i += 1;
                let out = ends || i == PAGE || !seen[i] || leader[i];
                if out || i - s == MAX_BLOCK {
                    r.at[s] = Some(r.blocks.len() as u16);
                    r.blocks.push(Block { start: s, len: i - s });
                    s = i;
                }
                if out {
                    break;
                }
            }
        }
        r
    }

    /// How many ways lead to each block, being entered from outside included.
    pub fn ways_in(&self, words: &[u32; PAGE], real_mode_fetch: bool) -> Vec<u32> {
        let mut n = vec![0; self.blocks.len()];
        n[0] = 1;
        let mut lead = |to: Option<usize>| {
            if let Some(k) = to.and_then(|w| *self.at.get(w)?) {
                n[k as usize] += 1;
            }
        };
        for b in &self.blocks {
            let end = b.start + b.len;
            let (on, to) = match flow(end - 1, words[end - 1], real_mode_fetch) {
                Flow::Next | Flow::MaybeLeave => (true, None),
                Flow::Jump(t) => (false, t),
                Flow::Branch(t) => (true, t),
                Flow::Leave => (false, None),
            };
            lead(on.then_some(end));
            lead(to);
        }
        n
    }
}
