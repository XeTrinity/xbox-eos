//! Display controller timing: where scan-out is in the frame, and the line
//! and blanking interrupts that follow from it.
//!
//! The registers are the ones the Xenos shares with the Radeon X1000
//! family. Both interrupts arrive on one line, which the kernel handles on
//! hardware thread 2.

pub const V_TOTAL: u32 = 0x6010 / 4;
/// First blanked line in the low half, first visible line in the high half.
pub const V_BLANK: u32 = 0x6014 / 4;
/// The line on screen. The Xenia project calls it D1MODE_V_COUNTER.
pub const V_COUNTER: u32 = 0x6530 / 4;
pub const VBLANK_ACK: u32 = 0x6534 / 4;
pub const VLINE_POS: u32 = 0x6538 / 4;
pub const VLINE_ACK: u32 = 0x653C / 4;
pub const INT_MASK: u32 = 0x6540 / 4;
pub const INT_STATUS: u32 = 0x6544 / 4;

/// Thread the display interrupt is delivered to.
pub const IRQ_THREAD: usize = 2;

/// Time base ticks per frame: 59.94 Hz. The pixel clock comes from the
/// video encoder, whose PLL is not modelled, so every mode runs at this
/// rate.
pub const FRAME: u64 = 834_167;

const VBLANK: u32 = 1;
const VLINE: u32 = 0x1_0000;

#[derive(Debug, Default)]
pub struct Display {
    /// Ticks since line 0 of the current frame.
    pos: u64,
    status: u32,
    /// The interrupt line's level.
    line: bool,
    pub frames: u64,
    /// Ticks that have passed but are not counted yet: threads that run in
    /// real time look at the display in between.
    pub ahead: u64,
}

impl Display {
    /// When in the frame each interrupt becomes due. None while the
    /// controller has no timing programmed.
    fn events(regs: &[u32]) -> Option<[(u64, u32); 2]> {
        let total = regs[V_TOTAL as usize] as u64 + 1;
        if total == 1 {
            return None;
        }
        let blank = regs[V_BLANK as usize];
        let (start, visible) = ((blank & 0x1FFF) as u64, (blank >> 16 & 0x1FFF) as u64);
        let line = visible + (regs[VLINE_POS as usize] & 0x1FFF) as u64;
        Some([(line, VLINE), (start, VBLANK)].map(|(l, s)| (l.min(total - 1) * FRAME / total, s)))
    }

    /// Ticks until the next interrupt condition.
    pub fn next_event(&self, regs: &[u32]) -> Option<u64> {
        let wait = |at: u64| if at > self.pos { at - self.pos } else { at + FRAME - self.pos };
        Self::events(regs)?.iter().map(|e| wait(e.0)).min()
    }

    /// Advance scan-out. True when the interrupt line goes up.
    pub fn tick(&mut self, regs: &[u32], ticks: u64) -> bool {
        let Some(events) = Self::events(regs) else { return false };
        let end = self.pos + ticks;
        for (at, bit) in events {
            if self.pos < at && at <= end || at + FRAME <= end {
                self.status |= bit;
            }
        }
        self.frames += end / FRAME;
        self.pos = end % FRAME;
        self.update(regs)
    }

    /// React to a register write. True when the interrupt line goes up.
    pub fn write(&mut self, regs: &[u32], r: u32, v: u32) -> bool {
        match r {
            VBLANK_ACK if v & 0x10 != 0 => self.status &= !VBLANK,
            VLINE_ACK if v & 0x10 != 0 => self.status &= !VLINE,
            INT_MASK => {}
            _ => return false,
        }
        self.update(regs)
    }

    /// What [`V_COUNTER`] reads: lines since the first one shown, the dark ones
    /// after the last one and before the next picture included. Direct3D's
    /// raster status, which is part of the games, takes a picture to be over
    /// once this is the height of the screen, and until it is less again.
    pub fn shown(&self, regs: &[u32]) -> u32 {
        let total = regs[V_TOTAL as usize] as u64 + 1;
        if total == 1 {
            return 0;
        }
        // The last line that began by now, where `events` has them begin.
        let line = (((self.pos + self.ahead) % FRAME + 1) * total - 1) / FRAME;
        let first = (regs[V_BLANK as usize] >> 16 & 0x1FFF) as u64 % total;
        ((line + total - first) % total) as u32
    }

    /// Ticks since scan-out began.
    pub fn now(&self) -> u64 {
        self.frames * FRAME + self.pos
    }

    pub fn status(&self) -> u32 {
        self.status
    }

    fn update(&mut self, regs: &[u32]) -> bool {
        let mask = regs[INT_MASK as usize];
        let level = mask & 1 != 0 && self.status & VBLANK != 0 || mask & 0x10 != 0 && self.status & VLINE != 0;
        let rose = level && !self.line;
        self.line = level;
        rose
    }
}

xe_state::state!(Display { pos, status, line, frames } skip { ahead });

#[cfg(test)]
mod tests {
    use super::*;

    /// 525 lines, 480 visible from line 38, line interrupt at line 452.
    fn vga() -> Vec<u32> {
        let mut r = vec![0; 0x8000];
        r[V_TOTAL as usize] = 524;
        r[V_BLANK as usize] = 38 << 16 | 518;
        r[VLINE_POS as usize] = 452;
        r[INT_MASK as usize] = 0x4000_0011;
        r
    }

    #[test]
    fn one_line_and_one_blank_interrupt_each_frame() {
        let r = vga();
        let mut d = Display::default();
        let mut seen = Vec::new();
        for _ in 0..4 {
            let n = d.next_event(&r).unwrap();
            assert!(!d.tick(&r, n - 1));
            assert!(d.tick(&r, 1));
            seen.push((d.pos * 525 / FRAME + 1, d.status()));
            d.write(&r, VBLANK_ACK, 0x10);
            d.write(&r, VLINE_ACK, 0x10);
        }
        assert_eq!(seen, [(490, VLINE), (518, VBLANK), (490, VLINE), (518, VBLANK)]);
        assert_eq!(d.frames, 1);
    }

    #[test]
    fn unmasking_with_a_condition_pending_interrupts_again() {
        let mut r = vga();
        let mut d = Display::default();
        assert!(d.tick(&r, FRAME - 1));
        r[INT_MASK as usize] = 0;
        assert!(!d.write(&r, INT_MASK, 0));
        d.write(&r, VLINE_ACK, 0x10);
        r[INT_MASK as usize] = 0x4000_0011;
        assert!(d.write(&r, INT_MASK, 0x4000_0011), "vertical blank was not acknowledged");
        assert!(!d.tick(&r, 1), "the line is still up, not going up");
    }

    #[test]
    fn lines_count_from_the_first_one_shown_to_the_end_of_the_dark_ones() {
        let r = vga();
        let mut d = Display::default();
        let mut seen = vec![d.shown(&r)];
        for _ in 0..FRAME {
            d.tick(&r, 1);
            let line = d.shown(&r);
            if line != seen[seen.len() - 1] {
                seen.push(line);
            }
            if d.status() & VBLANK != 0 {
                assert_eq!(line, 480, "the interrupt comes with the first dark line");
                d.write(&r, VBLANK_ACK, 0x10);
            }
        }
        let whole: Vec<u32> = (487..525).chain(0..525).collect();
        assert_eq!(seen, whole[..=525]);
    }

    #[test]
    fn no_timing_no_interrupts() {
        let mut d = Display::default();
        let r = vec![0; 0x8000];
        assert_eq!(d.next_event(&r), None);
        assert!(!d.tick(&r, 10 * FRAME));
        assert_eq!(d.shown(&r), 0);
    }
}
