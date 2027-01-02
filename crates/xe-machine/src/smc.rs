//! The SMC (system management controller) as the CPU sees it: two 16-byte
//! message FIFOs in the southbridge.
//!
//! Protocol (Free60 / libxenon): TX status at +0x84 has bit 0x4 set when
//! the SMC can take a message; the CPU writes 4 to it, four 32-bit words to
//! +0x80, then 0. RX status at +0x94 has bit 0x4 set when a reply waits;
//! the CPU writes 4, reads four words from +0x90, then writes 0. Byte 0 of
//! every message is the command id, echoed in replies.

use std::collections::VecDeque;

use crate::hle::CHIP_READY;
use crate::screen;

pub const BASE: u64 = 0x200_EA00_1000;
pub const TX_DATA: u64 = BASE + 0x80;
pub const TX_STATUS: u64 = BASE + 0x84;
pub const RX_DATA: u64 = BASE + 0x90;
pub const RX_STATUS: u64 = BASE + 0x94;
/// Interrupt status: 0x1000_0000 while a reply waits in the RX FIFO. The
/// SMC raises PCI bridge interrupt 3 (priority SMM) when it sets it; the
/// handler writes the bits it saw to INT_ACK to clear them (as the Linux
/// port's handler does).
pub const INT_STATUS: u64 = BASE + 0x50;
pub const INT_ACK: u64 = BASE + 0x58;
pub const INT_REPLY: u32 = 0x1000_0000;
/// The bridge interrupt line the SMC drives.
pub const IRQ: u64 = 3;

/// What can turn the console on (Free60 wiki, "SMC Command 0x01").
const POWER_BUTTON: u8 = 0x11;
pub const EJECT_BUTTON: u8 = 0x12;

/// The kernel takes this for a VGA cable (observed). With HDMI, the other one
/// tried with a picture of up to 1080 lines, it does not start.
const VGA_CABLE: u8 = 0x5B;

/// Pins beside the SMC. Writing 1 to the first makes a pin an output (libxenon), and
/// the others put outputs high, put them low and tell how pins are.
const PINS_OUT: u64 = 0x200_EA00_1020;
const PINS_SET: u64 = 0x200_EA00_1034;
const PINS_CLEAR: u64 = 0x200_EA00_1038;
const PINS: u64 = 0x200_EA00_1040;

/// Versions of the video chip, in its register [`VIDEO_VERSION`]. libxenon tells
/// a Corona from a Trinity by it. Of the 32 bits only 0 to 3 and 16 to 19 are
/// known: a system update has them in a table for each board (observed, 17559).
pub mod video {
    pub const TRINITY: u32 = 0x1_0001;
    pub const CORONA: u32 = 0x2_0003;
}
const VIDEO_VERSION: u8 = 0xFE;

/// The power LED is to be off, whatever the SMC would show (libxenon).
const LED_OFF: u8 = 3;

/// What the SMC does with the console's power.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Power {
    Off,
    /// Off and on again. The number is what the SMC then says turned the
    /// console on.
    Restart(u8),
}

/// The kernel still sends a message after the one about the power (observed),
/// so that has to come through. How long a console really takes is not known.
const POWER_DELAY: u64 = 10 * MILLISECOND;

const READY: u32 = 0x4;

/// One exchanged message, for logs and the viewer.
#[derive(Debug, Clone, Default)]
pub struct SmcMessage {
    pub to_smc: bool,
    pub bytes: [u8; 16],
}

impl SmcMessage {
    pub fn describe(&self) -> String {
        let name = command_name(self.bytes[0]);
        let hex: Vec<String> = self.bytes.iter().map(|b| format!("{b:02x}")).collect();
        format!("{} {:<24} {}", if self.to_smc { "CPU->SMC" } else { "SMC->CPU" }, name, hex.join(" "))
    }
}

pub fn command_name(id: u8) -> &'static str {
    match id {
        0x01 => "query power-on reason",
        0x04 => "query RTC",
        0x07 => "query temperatures",
        0x0A => "query tray state",
        0x0F => "query AV pack",
        0x11 => "ANA / I2C access",
        0x12 => "query SMC version",
        0x16 => "query IR address",
        0x17 => "query tilt",
        0x82 => "power control",
        0x83 => "event",
        0x85 => "set RTC",
        0x88 => "set fan algorithm",
        0x89 | 0x94 => "set fan speed",
        0x8B => "set DVD tray",
        0x8C => "set power LED",
        0x8D => "set audio mute",
        0x95 => "set IR address",
        0x98 => "set DVD tray secure",
        0x90 => "radio module",
        0x99 => "set ring LEDs",
        0x9A => "report boot/error code",
        _ => "unknown",
    }
}

#[derive(Default)]
pub struct Smc {
    tx: Vec<u8>,
    tx_open: bool,
    rx: VecDeque<[u8; 16]>,
    rx_pos: usize,
    rx_open: bool,
    pub log: Vec<SmcMessage>,
    /// When the power goes: the reason to turn it on again, if it is to, and
    /// the time base ticks until then.
    power: Option<(Option<u8>, u64)>,
    pub int_status: u32,
    /// Set when the SMC wants to interrupt the CPU; the SoC raises the
    /// bridge interrupt and clears it.
    pub irq_request: bool,
    /// Another reply followed the one just read: announce it once the
    /// current interrupt is acknowledged.
    more: bool,
    pub tray: crate::tray::Tray,
    /// Time base ticks since [`EPOCH`], once someone has set the clock.
    clock: Option<u64>,
    /// What turned the console on, if not the power button.
    pub cause: Option<u8>,
    /// The version of the video chip, one of [`video`].
    pub video: u32,
    pins_out: u32,
    pins_high: u32,
    pub(crate) screen: screen::Reader,
}

/// Where the clock counts from: 2001-11-15 00:00 UTC, in Unix milliseconds.
const EPOCH: u64 = 1_005_782_400_000;
const MILLISECOND: u64 = 1000 * crate::ata::MICROSECOND;
/// The clock is sent as five bytes of milliseconds.
const CLOCK_MAX: u64 = (1 << 40) - 1;

impl Smc {
    pub fn handles(addr: u64) -> bool {
        matches!(addr, TX_DATA | RX_DATA) || Smc::is_status(addr)
    }

    pub fn is_status(addr: u64) -> bool {
        matches!(addr, TX_STATUS | RX_STATUS | INT_STATUS | INT_ACK | PINS_OUT | PINS_SET | PINS_CLEAR | PINS)
    }

    pub fn read32(&mut self, addr: u64) -> u32 {
        match addr {
            TX_STATUS => READY,
            INT_STATUS => self.int_status,
            PINS_OUT => self.pins_out,
            PINS => self.pins_out & self.pins_high | !self.pins_out & CHIP_READY,
            RX_STATUS => {
                if self.rx.is_empty() {
                    0
                } else {
                    READY
                }
            }
            RX_DATA => {
                let Some(msg) = self.rx.front() else { return 0 };
                let w = u32::from_be_bytes(msg[self.rx_pos..self.rx_pos + 4].try_into().unwrap());
                self.rx_pos += 4;
                if self.rx_pos == 16 {
                    // Fully read; it is popped when the CPU closes the read.
                    self.rx_pos = 0;
                }
                w
            }
            _ => 0,
        }
    }

    pub fn write32(&mut self, addr: u64, v: u32) {
        match addr {
            TX_STATUS => {
                if v & READY != 0 {
                    self.tx.clear();
                    self.tx_open = true;
                } else if self.tx_open {
                    self.tx_open = false;
                    let mut msg = [0u8; 16];
                    let n = self.tx.len().min(16);
                    msg[..n].copy_from_slice(&self.tx[..n]);
                    self.command(msg);
                }
            }
            TX_DATA => self.tx.extend_from_slice(&v.to_be_bytes()),
            PINS_OUT => self.pins_out = v,
            PINS_SET => self.pins_high |= v,
            PINS_CLEAR => self.pins_high &= !v,
            INT_ACK => {
                self.int_status &= !v;
                if self.more && self.int_status & INT_REPLY == 0 {
                    self.announce();
                }
            }
            RX_STATUS => {
                if v & READY != 0 {
                    self.rx_open = true;
                    self.rx_pos = 0;
                } else if self.rx_open {
                    self.rx_open = false;
                    self.rx.pop_front();
                    self.rx_pos = 0;
                    self.more = !self.rx.is_empty();
                    if self.more && self.int_status & INT_REPLY == 0 {
                        self.announce();
                    }
                }
            }
            _ => {}
        }
    }

    fn reply(&mut self, bytes: &[u8]) {
        let mut m = [0u8; 16];
        m[..bytes.len()].copy_from_slice(bytes);
        self.log.push(SmcMessage { to_smc: false, bytes: m });
        self.rx.push_back(m);
        self.announce();
    }

    fn announce(&mut self) {
        self.more = false;
        self.int_status |= INT_REPLY;
        self.irq_request = true;
    }

    pub fn move_tray(&mut self, open: bool) {
        if let Some(state) = self.tray.drive(open) {
            self.reply(&[0x83, state]);
        }
    }

    /// Set the clock to a time in Unix milliseconds. After that it runs with
    /// the machine, not with the host.
    pub fn set_clock(&mut self, unix_ms: u64) {
        self.clock = Some(unix_ms.saturating_sub(EPOCH).min(CLOCK_MAX) * MILLISECOND);
    }

    pub fn tick(&mut self, ticks: u64) {
        if let Some(clock) = &mut self.clock {
            *clock += ticks;
        }
        if let Some(state) = self.tray.tick(ticks) {
            self.reply(&[0x83, state]);
        }
        if let Some((_, wait)) = &mut self.power {
            *wait = wait.saturating_sub(ticks);
        }
    }

    pub fn next_event(&self) -> Option<u64> {
        self.tray.next_event().into_iter().chain(self.power.map(|p| p.1).filter(|&w| w > 0)).min()
    }

    /// What happens to the console's power now.
    pub fn power(&self) -> Option<Power> {
        self.power.filter(|p| p.1 == 0).map(|p| p.0.map_or(Power::Off, Power::Restart))
    }

    fn command(&mut self, msg: [u8; 16]) {
        self.log.push(SmcMessage { to_smc: true, bytes: msg });
        match msg[0] {
            0x01 => self.reply(&[0x01, self.cause.unwrap_or(POWER_BUTTON)]),
            0x04 => {
                // The kernel only takes the time when bit 0 of the last byte
                // says the clock is set, and starts in 2005 otherwise.
                let mut r = [0x04, 0, 0, 0, 0, 0, self.clock.is_some() as u8];
                let ms = self.clock.unwrap_or(0) / MILLISECOND;
                r[1..6].copy_from_slice(&ms.to_le_bytes()[..5]);
                self.reply(&r)
            }
            // Four little-endian 16-bit temperatures (CPU, GPU, memory,
            // board), 8.8 fixed point around 45 C.
            0x07 => self.reply(&[0x07, 0x00, 0x2D, 0x00, 0x2D, 0x00, 0x2D, 0x00, 0x2D]),
            0x0A => self.reply(&[0x0A, self.tray.state]),
            0x0F => self.reply(&[0x0F, VGA_CABLE]),
            // Reading a register of the video chip (libxenon's
            // `xenon_smc_ana_read`). The rest only say that it went well.
            0x11 if msg[1..4] == [0x10, 5, 0xF0] && msg[6] == VIDEO_VERSION => {
                let mut r = [0x11, 0, 0, 0, 0, 0, 0, 0];
                r[4..].copy_from_slice(&self.video.to_le_bytes());
                self.reply(&r)
            }
            0x11 if msg[3] == screen::CHIP => self.ask_screen(msg),
            0x11 => self.reply(&[0x11, 0x00]),
            0x12 => self.reply(&[0x12, 0x41, 0x02, 0x03]),
            0x16 => self.reply(&[0x16, 0x0F]),
            0x17 => self.reply(&[0x17, 0x00]),
            // The radio module's self test: event 0x44 carries the result
            // (no fault bits). The kernel waits for it before it starts
            // the first title.
            0x90 => self.reply(&[0x83, 0x44, 0x00, 0x00]),
            0x8B if matches!(msg[1], 0x60 | 0x62) => self.move_tray(msg[1] == 0x60),
            0x85 => {
                let mut ms = [0; 8];
                ms[..5].copy_from_slice(&msg[1..6]);
                self.clock = Some(u64::from_le_bytes(ms) * MILLISECOND);
            }
            // 0x01 turns it off, 0x04 restarts it for the reason in the next
            // byte (libxenon).
            0x82 => self.power = Some(((msg[1] == 0x04).then_some(msg[2]), POWER_DELAY)),
            // The dashboard turns the console off by a restart with the power
            // LED off (observed). A console then downloads things before it is
            // really off.
            0x8C if msg[1] == LED_OFF && self.power.is_some() => self.power = Some((None, POWER_DELAY)),
            id if id & 0x80 != 0 => {} // settings: no reply
            id => self.reply(&[id]),
        }
    }

    /// Registers of the HDMI chip (libxenon's `xenon_smc_i2c_read` and `xenon_smc_i2c_write`).
    /// The high digit says what to do, the low one that it is about the wires to the screen.
    fn ask_screen(&mut self, msg: [u8; 16]) {
        let mut r = [0x11; 16];
        r[1..].fill(0);
        let register = |i: usize| screen::next(msg[6], i as u8);
        match msg[1] >> 4 {
            1 => (0..13.min(msg[2] as usize)).for_each(|i| r[3 + i] = self.screen.read(register(i))),
            2 => self.screen.write(register(0), msg[7]),
            // The seven registers that start a reading (observed).
            8 => (0..7).for_each(|i| self.screen.write(register(i), msg[7 + i])),
            _ => {}
        }
        self.reply(&r)
    }
}

xe_state::state!(SmcMessage { to_smc, bytes });
xe_state::state!(Smc {
    tx,
    tx_open,
    rx,
    rx_pos,
    rx_open,
    log,
    power,
    int_status,
    irq_request,
    more,
    tray,
    clock,
    cause,
    video,
    pins_out,
    pins_high,
} skip { screen });

#[cfg(test)]
mod tests {
    use super::*;

    fn send(s: &mut Smc, bytes: [u8; 16]) {
        assert_eq!(s.read32(TX_STATUS) & READY, READY);
        s.write32(TX_STATUS, 4);
        for c in bytes.chunks(4) {
            s.write32(TX_DATA, u32::from_be_bytes(c.try_into().unwrap()));
        }
        s.write32(TX_STATUS, 0);
    }

    fn recv(s: &mut Smc) -> Option<[u8; 16]> {
        if s.read32(RX_STATUS) & READY == 0 {
            return None;
        }
        s.write32(RX_STATUS, 4);
        let mut out = [0u8; 16];
        for i in 0..4 {
            out[4 * i..4 * i + 4].copy_from_slice(&s.read32(RX_DATA).to_be_bytes());
        }
        s.write32(RX_STATUS, 0);
        Some(out)
    }

    #[test]
    fn query_and_reply() {
        let mut s = Smc::default();
        let mut q = [0u8; 16];
        q[0] = 0x12;
        send(&mut s, q);
        let r = recv(&mut s).unwrap();
        assert_eq!(&r[..4], &[0x12, 0x41, 0x02, 0x03]);
        assert!(recv(&mut s).is_none());
        assert_eq!(s.log.len(), 2);
    }

    #[test]
    fn says_which_button_turned_the_console_on() {
        for (cause, reason) in [(None, 0x11), (Some(EJECT_BUTTON), 0x12)] {
            let mut s = Smc { cause, ..Default::default() };
            let mut q = [0u8; 16];
            q[0] = 0x01;
            send(&mut s, q);
            assert_eq!(recv(&mut s).unwrap()[..2], [0x01, reason]);
        }
    }

    #[test]
    fn tells_the_version_of_the_video_chip() {
        let mut s = Smc { video: video::CORONA, ..Default::default() };
        for (register, answer) in [(VIDEO_VERSION, [3, 0, 2, 0]), (0, [0; 4])] {
            send(&mut s, [0x11, 0x10, 5, 0xF0, 0, 0xF0, register, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            assert_eq!(recv(&mut s).unwrap()[..8], [[0x11, 0, 0, 0], answer].concat());
        }
    }

    #[test]
    fn a_console_reads_what_its_screen_says_about_itself() {
        let mut s = Smc::default();
        let ask = |s: &mut Smc, bytes: &[u8]| {
            let mut q = [0; 16];
            q[..bytes.len()].copy_from_slice(bytes);
            send(s, q);
            recv(s).unwrap()
        };
        let register = |s: &mut Smc, r: u8| ask(s, &[0x11, 0x11, 1, 0xB9, 0, 0xB9, r])[3];
        // As the kernel does: forget what was before, then address, place, count, state and command.
        ask(&mut s, &[0x11, 0x03]);
        ask(&mut s, &[0x11, 0x21, 0, 0xB9, 0, 0, 0xF3, 9]);
        assert_eq!(ask(&mut s, &[0x11, 0x81, 0, 0xB9, 0, 0, 0xED, 0xA0, 0, 0, 0x80, 0, 0, 2])[..2], [0x11, 0]);
        assert_eq!(register(&mut s, 0xF5), 16);
        let mut got = Vec::new();
        while register(&mut s, 0xF5) > 0 {
            got.extend_from_slice(&ask(&mut s, &[0x11, 0x11, 8, 0xB9, 0, 0xB9, 0xF4])[3..11]);
        }
        assert_eq!((got.len(), &got[..8]), (128, &[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0][..]));
        assert_eq!(got.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)), 0);
    }

    #[test]
    fn a_pin_reads_as_what_the_console_puts_on_it() {
        let mut s = Smc::default();
        s.write32(PINS_SET, 0x40C0);
        assert_eq!(s.read32(PINS), CHIP_READY, "none is an output yet");
        s.write32(PINS_OUT, 0x40F0);
        assert_eq!([s.read32(PINS), s.read32(PINS_OUT)], [0x40C0 | CHIP_READY, 0x40F0]);
        s.write32(PINS_CLEAR, 0x4000);
        s.write32(PINS_SET, 0x10);
        assert_eq!(s.read32(PINS), 0xD0 | CHIP_READY);
    }

    #[test]
    fn a_second_queued_reply_interrupts_again() {
        let mut s = Smc::default();
        let mut q = [0u8; 16];
        for id in [0x07, 0x12] {
            q[0] = id;
            send(&mut s, q);
        }
        s.irq_request = false; // both raises coalesced into one interrupt
        assert_eq!(recv(&mut s).unwrap()[0], 0x07);
        s.write32(INT_ACK, INT_REPLY);
        assert!(s.irq_request && s.int_status & INT_REPLY != 0);
        s.irq_request = false;
        assert_eq!(recv(&mut s).unwrap()[0], 0x12);
        s.write32(INT_ACK, INT_REPLY);
        assert!(!s.irq_request && s.int_status == 0);
    }

    #[test]
    fn the_radio_self_test_answers_with_an_event() {
        let mut s = Smc::default();
        let mut q = [0u8; 16];
        q[..2].copy_from_slice(&[0x90, 0x81]);
        send(&mut s, q);
        assert_eq!(recv(&mut s).unwrap()[..4], [0x83, 0x44, 0, 0]);
    }

    #[test]
    fn the_tray_reports_each_step() {
        let mut s = Smc::default();
        let state = |s: &mut Smc| {
            send(s, [0x0A, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            recv(s).unwrap()[1]
        };
        assert_eq!(state(&mut s), 0x62);
        for (command, moving, done) in [(0x60, 0x63, 0x60), (0x62, 0x64, 0x62)] {
            let mut q = [0u8; 16];
            q[..2].copy_from_slice(&[0x8B, command]);
            send(&mut s, q);
            assert_eq!(recv(&mut s).unwrap()[..2], [0x83, moving]);
            send(&mut s, q);
            assert!(recv(&mut s).is_none(), "already on its way");
            s.tick(s.tray.next_event().unwrap());
            assert_eq!(recv(&mut s).unwrap()[..2], [0x83, done]);
            assert_eq!(state(&mut s), done);
        }
    }

    #[test]
    fn the_clock_is_trusted_once_set_and_runs_with_the_console() {
        let mut s = Smc::default();
        let ask = |s: &mut Smc| {
            send(s, [4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
            let r = recv(s).unwrap();
            (u64::from_le_bytes([r[1], r[2], r[3], r[4], r[5], 0, 0, 0]), r[6] & 1)
        };
        assert_eq!(ask(&mut s).1, 0);
        send(&mut s, [0x85, 0xFF, 0xFF, 0x34, 0x12, 0xB8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(ask(&mut s), (0xB8_1234_FFFF, 1));
        for _ in 0..3 {
            s.tick(25_000);
        }
        assert_eq!(ask(&mut s), (0xB8_1235_0000, 1));
    }

    #[test]
    fn settings_have_no_reply() {
        let mut s = Smc::default();
        let mut q = [0u8; 16];
        q[0] = 0x99;
        send(&mut s, q);
        assert!(recv(&mut s).is_none());
    }

    #[test]
    fn the_power_goes_a_moment_after_the_message() {
        let light_off = [0x8C, 3, 0];
        let cases: [(&[[u8; 3]], Power); 4] = [
            (&[[0x82, 0x01, 0]], Power::Off),
            (&[[0x82, 0x04, 0x30]], Power::Restart(0x30)),
            (&[[0x82, 0x04, 0x33], light_off], Power::Off),
            (&[light_off, [0x82, 0x04, 0x33]], Power::Restart(0x33)),
        ];
        for (messages, what) in cases {
            let mut s = Smc::default();
            for m in messages {
                let mut q = [0; 16];
                q[..3].copy_from_slice(m);
                send(&mut s, q);
            }
            assert_eq!(s.power(), None);
            s.tick(s.next_event().unwrap());
            assert_eq!((s.power(), s.next_event()), (Some(what), None));
        }
    }
}
