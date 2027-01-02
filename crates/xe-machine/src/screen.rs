//! What the console learns from its screen: a description of 128 bytes that each screen has had
//! since the nineties, which the HDMI chip reads over two wires of the cable (DDC). A VGA cable
//! has them too.
//!
//! The chip's registers are those of other HDMI chips from Silicon Image, as Linux names them
//! (`sil-sii8620.h`), and libxenon reads a screen through them on a console (`xenos_edid.c`).
//! The description is laid out as VESA's E-EDID standard says, version 1.3. Nothing here takes the
//! time it does on a console, about 10 ms for a description.

/// The chip's address, on the bus that the SMC reaches.
pub const CHIP: u8 = 0xB9;

/// Registers of the part that reads from the screen.
mod reg {
    pub const FIRST: u8 = 0xEC;
    /// Whom to ask, and from where on. A description of more than 256 bytes has segments.
    pub const ADDRESS: u8 = 0xED;
    pub const SEGMENT: u8 = 0xEE;
    pub const OFFSET: u8 = 0xEF;
    /// How many bytes, low part first.
    pub const COUNT: [u8; 2] = [0xF0, 0xF1];
    pub const STATUS: u8 = 0xF2;
    pub const COMMAND: u8 = 0xF3;
    pub const DATA: u8 = 0xF4;
    /// Bytes that have come and nobody has taken.
    pub const WAITING: u8 = 0xF5;
}

mod status {
    pub const EMPTY: u8 = 1 << 2;
    pub const FULL: u8 = 1 << 3;
    pub const BUSY: u8 = 1 << 4;
    /// Nobody has the address.
    pub const NO_ANSWER: u8 = 1 << 5;
}

/// Commands, in the low four bits. To read, the kernel gives the first (observed), and libxenon and
/// Linux the other, which tells the screen the segment too.
mod command {
    pub const READ: u8 = 0x2;
    pub const READ_SEGMENT: u8 = 0x4;
    pub const FORGET: u8 = 0x9;
    pub const STOP: u8 = 0xF;
}

/// The register that the byte `i` of a longer message is for. All that is read of [`reg::DATA`]
/// comes from there.
pub fn next(first: u8, i: u8) -> u8 {
    if first == reg::DATA { first } else { first.wrapping_add(i) }
}

/// Where a screen has its description, on its own bus.
const DESCRIPTION: u8 = 0xA0;
/// The chip takes so many bytes, and goes on when some of them have been read.
const ROOM: usize = 16;

/// The part of the HDMI chip that reads from the screen.
#[derive(Default)]
pub struct Reader {
    registers: [u8; (reg::WAITING - reg::FIRST + 1) as usize],
    /// What is still to come.
    left: Vec<u8>,
    no_answer: bool,
}

impl Reader {
    fn register(&self, r: u8) -> u8 {
        r.checked_sub(reg::FIRST).and_then(|i| self.registers.get(i as usize)).copied().unwrap_or(0)
    }

    pub fn read(&mut self, r: u8) -> u8 {
        match r {
            reg::STATUS => {
                let state = match self.left.len() {
                    0 => status::EMPTY,
                    n if n > ROOM => status::FULL | status::BUSY,
                    ROOM => status::FULL,
                    _ => 0,
                };
                state | if self.no_answer { status::NO_ANSWER } else { 0 }
            }
            reg::DATA if !self.left.is_empty() => self.left.remove(0),
            reg::WAITING => self.left.len().min(ROOM) as u8,
            _ => self.register(r),
        }
    }

    pub fn write(&mut self, r: u8, v: u8) {
        match r {
            reg::STATUS => self.no_answer &= v & status::NO_ANSWER == 0,
            reg::COMMAND => self.command(v & 0xF),
            _ => {}
        }
        if let Some(i) = r.checked_sub(reg::FIRST).filter(|&i| (i as usize) < self.registers.len()) {
            self.registers[i as usize] = v;
        }
    }

    fn command(&mut self, c: u8) {
        if c == command::FORGET || c == command::STOP {
            self.left.clear();
        } else if c == command::READ || c == command::READ_SEGMENT {
            let count = u16::from_le_bytes(reg::COUNT.map(|r| self.register(r))) as usize;
            let from = self.register(reg::OFFSET) as usize;
            let elsewhere = c == command::READ_SEGMENT && self.register(reg::SEGMENT) != 0;
            self.no_answer = self.register(reg::ADDRESS) != DESCRIPTION || elsewhere;
            self.left.clear();
            if !self.no_answer {
                // After its end a screen's memory begins again.
                self.left.extend(description().iter().cycle().skip(from).take(count));
            }
        }
    }
}

/// One way to draw a picture: millions of pixels a second, and for columns and lines how many are
/// seen, how many are not, how many of those come before the pulse, and how long it is.
struct Timing {
    megahertz: f64,
    columns: [u16; 4],
    lines: [u16; 4],
}

/// How large the screen is, in millimetres: 24 inches, and wide.
const SIZE: [u16; 2] = [531, 299];

/// The timing of VESA's standard for monitors (DMT) for the largest picture of the console, which
/// is the one the screen likes best.
const BEST: Timing = Timing { megahertz: 148.5, columns: [1920, 280, 88, 44], lines: [1080, 45, 4, 5] };
/// From the same. The short list of sizes below cannot name this one.
const WIDE_768: Timing = Timing { megahertz: 85.5, columns: [1360, 432, 64, 112], lines: [768, 27, 3, 6] };

impl Timing {
    /// With both pulses high, and nothing interlaced.
    fn bytes(&self) -> [u8; 18] {
        const SEPARATE_PULSES: u8 = 0x1E;
        let clock = ((self.megahertz * 100.0).round() as u16).to_le_bytes();
        let low = |n: u16| n as u8;
        let highs = |a: u16, b: u16| (a >> 8 << 4 | b >> 8) as u8;
        let ([c, c_gap, c_before, c_pulse], [l, l_gap, l_before, l_pulse]) = (self.columns, self.lines);
        #[rustfmt::skip]
        let bytes = [
            clock[0], clock[1],
            low(c), low(c_gap), highs(c, c_gap),
            low(l), low(l_gap), highs(l, l_gap),
            low(c_before), low(c_pulse), (l_before << 4 | l_pulse) as u8, 0,
            low(SIZE[0]), low(SIZE[1]), highs(SIZE[0], SIZE[1]),
            0, 0, SEPARATE_PULSES,
        ];
        bytes
    }
}

/// A screen on a VGA cable that takes every size the console has for one.
fn description() -> [u8; 128] {
    /// Three letters of five bits, and made up.
    const MAKER: u16 = letters(*b"XEO");
    /// The colours of most screens (sRGB), as the standard packs them.
    const COLOURS: [u8; 10] = [0xEE, 0x91, 0xA3, 0x54, 0x4C, 0x99, 0x26, 0x0F, 0x50, 0x54];
    /// 640x480, 800x600 and 1024x768, 60 times a second.
    const OLD_SIZES: [u8; 3] = [0x21, 0x08, 0];
    /// Others with 60 pictures a second: columns / 8 - 31, and the format in the two highest bits.
    const SIZES: [[u8; 2]; 8] =
        [short(1920, WIDE), short(1680, LESS_WIDE), short(1440, LESS_WIDE), short(1280, WIDE), short(1280, FIVE_TO_FOUR), NONE, NONE, NONE];
    const LESS_WIDE: u8 = 0;
    const FIVE_TO_FOUR: u8 = 2;
    const WIDE: u8 = 3;
    const NONE: [u8; 2] = [1, 1];
    /// From 50 to 76 pictures and from 30,000 to 83,000 lines a second, and 170 million pixels.
    const LIMITS: [u8; 18] = [0, 0, 0, 0xFD, 0, 50, 76, 30, 83, 17, 0, b'\n', 0x20, 0x20, 0x20, 0x20, 0x20, 0x20];
    const NAME: [u8; 18] = *b"\0\0\0\xFC\0xbox-eos\n    ";

    let mut d = Vec::with_capacity(128);
    d.extend([0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0]);
    d.extend(MAKER.to_be_bytes());
    // Its model and number, the week and year it was made (2010), and the version of the standard.
    d.extend([1, 0, 1, 0, 0, 0, 1, 20, 1, 3]);
    // Analog with separate pulses, its size in centimetres, a gamma of 2.2, colours, and that the
    // best timing comes first and others between the limits are fine too.
    d.extend([0x08, (SIZE[0] / 10) as u8, (SIZE[1] / 10) as u8, 120, 0x0B]);
    d.extend(COLOURS);
    d.extend(OLD_SIZES);
    d.extend(SIZES.as_flattened());
    d.extend([BEST.bytes(), WIDE_768.bytes(), LIMITS, NAME].as_flattened());
    // Nothing follows.
    d.push(0);
    let sum = d.iter().fold(0u8, |sum, b| sum.wrapping_add(*b));
    d.push(sum.wrapping_neg());
    d.try_into().unwrap()
}

const fn letters([a, b, c]: [u8; 3]) -> u16 {
    ((a - b'@') as u16) << 10 | ((b - b'@') as u16) << 5 | (c - b'@') as u16
}

const fn short(columns: u16, format: u8) -> [u8; 2] {
    [(columns / 8 - 31) as u8, format << 6]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_description_is_whole() {
        let d = description();
        assert_eq!(d.iter().fold(0u8, |sum, b| sum.wrapping_add(*b)), 0);
        assert_eq!(d[54..72], [0x02, 0x3A, 0x80, 0x18, 0x71, 0x38, 0x2D, 0x40, 0x58, 0x2C, 0x45, 0, 0x13, 0x2B, 0x21, 0, 0, 0x1E]);
        assert_eq!(&d[113..121], b"xbox-eos");
    }

    fn ask(r: &mut Reader, address: u8, from: u8, count: u8) {
        for (reg, v) in [(0xED, address), (0xEE, 0), (0xEF, from), (0xF0, count), (0xF1, 0), (0xF2, 0), (0xF3, 2)] {
            r.write(reg, v);
        }
    }

    #[test]
    fn a_description_comes_in_pieces() {
        let mut r = Reader::default();
        assert_eq!([0xF2, 0xF5].map(|n| r.read(n)), [status::EMPTY, 0]);
        ask(&mut r, 0xA0, 0, 128);
        let mut got = Vec::new();
        while r.read(0xF2) & status::EMPTY == 0 {
            assert_eq!(r.read(0xF2) & status::BUSY != 0, got.len() + 16 < 128);
            let n = r.read(0xF5);
            got.extend((0..n).map(|_| r.read(0xF4)));
        }
        assert_eq!(got, description());
        assert_eq!(r.read(0xF4), 0);
    }

    #[test]
    fn it_can_be_asked_for_a_part_and_forgotten() {
        let mut r = Reader::default();
        ask(&mut r, 0xA0, 113, 4);
        assert_eq!([0; 3].map(|_| r.read(0xF4)), *b"xbo");
        r.write(0xF3, 9);
        assert_eq!([0xF2, 0xF5].map(|n| r.read(n)), [status::EMPTY, 0]);
    }

    #[test]
    fn nobody_answers_at_another_address() {
        let mut r = Reader::default();
        ask(&mut r, 0x74, 0, 5);
        assert_eq!([0xF2, 0xF5].map(|n| r.read(n)), [status::EMPTY | status::NO_ANSWER, 0]);
        ask(&mut r, 0xA0, 0, 1);
        assert_eq!(r.read(0xF2), 0);
    }

    #[test]
    fn a_plain_reading_has_no_segment() {
        let mut r = Reader::default();
        ask(&mut r, 0xA0, 0, 1);
        r.write(0xEE, 1);
        r.write(0xF3, 4);
        assert_eq!(r.read(0xF2), status::EMPTY | status::NO_ANSWER);
        r.write(0xF3, 2);
        assert_eq!(r.read(0xF2), 0);
    }
}
