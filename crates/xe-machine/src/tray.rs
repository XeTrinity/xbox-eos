//! The DVD drive's tray, which the SMC moves and watches.

/// What the SMC answers when asked for the tray's state, and the second
/// byte of the events it sends when that changes.
pub mod state {
    pub const OPEN: u8 = 0x60;
    pub const CLOSED: u8 = 0x62;
    pub const OPENING: u8 = 0x63;
    pub const CLOSING: u8 = 0x64;
}

/// Ticks the tray takes to move: half a second.
const TRAVEL: u64 = 25_000_000;

pub struct Tray {
    pub state: u8,
    wait: u64,
}

impl Default for Tray {
    fn default() -> Self {
        Tray { state: state::CLOSED, wait: 0 }
    }
}

impl Tray {
    /// Start opening or closing. The new state, if the tray was not already
    /// there or on its way.
    pub fn drive(&mut self, open: bool) -> Option<u8> {
        let (done, moving) = if open { (state::OPEN, state::OPENING) } else { (state::CLOSED, state::CLOSING) };
        if self.state == done || self.state == moving {
            return None;
        }
        self.state = moving;
        self.wait = TRAVEL;
        Some(moving)
    }

    pub fn next_event(&self) -> Option<u64> {
        (self.wait > 0).then_some(self.wait)
    }

    /// The new state, if the tray has just arrived.
    pub fn tick(&mut self, ticks: u64) -> Option<u8> {
        if self.wait == 0 {
            return None;
        }
        self.wait = self.wait.saturating_sub(ticks);
        if self.wait > 0 {
            return None;
        }
        self.state = if self.state == state::OPENING { state::OPEN } else { state::CLOSED };
        Some(self.state)
    }
}

xe_state::state!(Tray { state, wait });
