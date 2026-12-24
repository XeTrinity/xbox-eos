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

/// The word of the page a direct branch leads to, if it is in the page.
fn target(at: usize, i: Insn) -> Option<usize> {
    let t = at as i64 + displacement(i) / 4;
    (!i.aa() && (0..PAGE as i64).contains(&t)).then_some(t as usize)
}

pub fn flow(at: usize, w: u32, real_mode_fetch: bool) -> Flow {
    let i = Insn(w);
    // Calls are not followed.
    let target = || target(at, i).filter(|_| !i.lk());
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

/// The units an instruction needs enabled, as bits of [`Mode`](crate::Mode).
/// Only a guess at what is worth compiling.
pub fn units(w: u32) -> u8 {
    let i = Insn(w);
    match (i.opcd(), i.xo10()) {
        (48..=55 | 59 | 63, _) | (31, 535 | 567 | 599 | 631 | 663 | 695 | 727 | 759 | 983) => 32,
        (4..=6, _) | (31, 6 | 7 | 38 | 39 | 71 | 103 | 135 | 167 | 199 | 231 | 359 | 487) => 64,
        _ => 0,
    }
}

/// A run of instructions entered only at the top.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Block {
    pub start: usize,
    pub len: usize,
}

/// The 128-byte lines of the page `blocks` come from.
pub fn lines(blocks: &[Block]) -> u32 {
    blocks.iter().flat_map(|b| b.start / 32..=(b.start + b.len - 1) / 32).fold(0, |l, n| l | 1 << n)
}

#[derive(Debug, Default)]
pub struct Region {
    /// The entry block first, then in address order.
    pub blocks: Vec<Block>,
    /// The block starting at each word of the page.
    pub at: Vec<Option<u16>>,
}

impl Region {
    /// The region [`Region::find`] made `blocks` of.
    pub fn of(blocks: Vec<Block>) -> Region {
        let mut r = Region { at: vec![None; PAGE], blocks };
        r.blocks.iter().enumerate().for_each(|(n, b)| r.at[b.start] = Some(n as u16));
        r
    }

    /// `stop(i)`: whether word `i` has to be left to the interpreter.
    /// `elsewhere(i)`: whether to go on at `i` in code of its own.
    pub fn find(
        words: &[u32; PAGE],
        entry: usize,
        real_mode_fetch: bool,
        stop: impl Fn(usize) -> bool,
        elsewhere: impl Fn(usize) -> bool,
    ) -> Region {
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

    /// The blocks that lead to each block, for each way there. Calls count:
    /// what they call may be in the region for another reason.
    pub fn sources(&self, words: &[u32; PAGE], real_mode_fetch: bool) -> Vec<Vec<usize>> {
        let mut from = vec![Vec::new(); self.blocks.len()];
        for (k, b) in self.blocks.iter().enumerate() {
            let end = b.start + b.len;
            let (on, to) = match flow(end - 1, words[end - 1], real_mode_fetch) {
                Flow::Next | Flow::MaybeLeave => (true, None),
                Flow::Jump(_) => (false, target(end - 1, Insn(words[end - 1]))),
                Flow::Branch(_) => (true, target(end - 1, Insn(words[end - 1]))),
                Flow::Leave => (false, None),
            };
            for w in on.then_some(end).into_iter().chain(to) {
                if let Some(&Some(n)) = self.at.get(w) {
                    from[n as usize].push(k);
                }
            }
        }
        from
    }
}

/// Where the budget is looked at. It has to cover everything up to the next
/// such place, and no more than [`MAX_BLOCK`] instructions, as callers try
/// small budgets.
pub struct Budget {
    /// Instructions since the last such place, 0 in blocks that are one.
    pub before: Vec<usize>,
    /// What it has to cover from there.
    pub cover: Vec<usize>,
}

impl Budget {
    pub fn new(blocks: &[Block], sources: &[Vec<usize>]) -> Budget {
        fn before(k: usize, blocks: &[Block], sources: &[Vec<usize>], done: &mut [Option<(usize, usize)>]) -> (usize, usize) {
            if let Some(b) = done[k] {
                return b;
            }
            let b = match sources[k][..] {
                [from] if k != 0 => {
                    let (root, n) = before(from, blocks, sources, done);
                    let n = n + blocks[from].len;
                    if n + blocks[k].len <= MAX_BLOCK { (root, n) } else { (k, 0) }
                }
                _ => (k, 0),
            };
            done[k] = Some(b);
            b
        }
        let mut done = vec![None; blocks.len()];
        let mut r = Budget { before: Vec::new(), cover: vec![0; blocks.len()] };
        for (k, b) in blocks.iter().enumerate() {
            let (root, n) = before(k, blocks, sources, &mut done);
            r.before.push(n);
            r.cover[root] = r.cover[root].max(n + b.len);
        }
        r
    }
}
