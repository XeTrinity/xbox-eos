//! The XMA decoder: 320 contexts in memory, each a stream being decoded
//! from up to two input buffers into a ring of 16-bit big-endian samples.
//!
//! The registers are little-endian and come in three banks 0x100 apart: a
//! read of the first gives the value, a write to the second sets bits and a
//! write to the third clears them. The context layout and what the decoder
//! does with it follow Xenia's description and what the boot animation's
//! audio library reads back.
//!
//! What differs from the hardware:
//! - A context is decoded as far as it goes the moment it is started, so
//!   the decoder is never seen busy.
//! - The hardware keeps the overlap between frames in the context's work
//!   buffer, in a form that is not known. It is kept here instead, and the
//!   work buffer only gets a mark that says which overlap belongs to it. A
//!   program that clears the buffer to start a stream thus gets silence to
//!   overlap with, as it expects.
//! - A frame that only partly fits in the ring is decoded again later. The
//!   context then stays on that frame and counts the parts already written
//!   in its start field, which is how that field is understood.
//! - The interrupts a context can ask for are not raised, nor are its
//!   error fields filled in: a damaged frame plays as silence.

use crate::dma::Dma;
use std::collections::BTreeMap;

use xe_xma::{FRAME, Format, HEADER_BITS, Header, LENGTH_BITS, PACKET_BITS, PACKET_BYTES, Tail, decode};

pub const BASE: u64 = 0x200_EA00_1800;
const BANK: u64 = 0x100;

/// Word numbers within a bank.
mod reg {
    pub const CONTEXTS: usize = 0;
    pub const CONTROL: usize = 1;
    /// Context in work and a busy bit: always idle here.
    pub const CURRENT: usize = 6;
    /// No context has this number. Kernel 9199 waits until the one it wants
    /// to change is not in work, without a look at the busy bit.
    pub const NO_CONTEXT: u32 = 0x1FF;
    pub const ACTIVE: usize = 16;
    pub const ACTIVE_WORDS: usize = 10;
}

const ENABLED: u32 = 3;
const CONTEXT_BYTES: u32 = 64;
const BLOCK_BYTES: u32 = 256;
/// Parts of a frame that can be written on their own; one block of the
/// ring per channel.
const PARTS: u32 = 4;
const PART: usize = FRAME / PARTS as usize;
const RATES: [u32; 4] = [24_000, 32_000, 44_100, 48_000];

/// A bit field of a context: word, lowest bit, width.
#[derive(Clone, Copy)]
pub struct Field(pub usize, pub u32, pub u32);

pub mod field {
    use super::Field;
    pub const PACKETS: [Field; 2] = [Field(0, 0, 12), Field(1, 0, 12)];
    pub const LOOPS: Field = Field(0, 12, 8);
    pub const VALID: [Field; 2] = [Field(0, 20, 1), Field(0, 21, 1)];
    pub const BLOCKS: Field = Field(0, 22, 5);
    pub const WRITE: Field = Field(0, 27, 5);
    pub const LOOP_LAST_PART: Field = Field(1, 12, 2);
    pub const LOOP_START_PART: Field = Field(1, 17, 3);
    /// Parts of a frame to decode before the stream is looked at again.
    pub const AT_A_TIME: Field = Field(1, 20, 4);
    pub const START_PART: Field = Field(1, 24, 3);
    pub const RATE: Field = Field(1, 27, 2);
    pub const STEREO: Field = Field(1, 29, 1);
    pub const ROOM: Field = Field(1, 31, 1);
    pub const POSITION: Field = Field(2, 0, 26);
    pub const LOOP_START: Field = Field(3, 0, 26);
    pub const LOOP_END: Field = Field(4, 0, 26);
    /// What a packet's header says for the program that made it.
    pub const METADATA: Field = Field(4, 26, 5);
    pub const BUFFER: Field = Field(4, 31, 1);
    pub const INPUT: [Field; 2] = [Field(5, 0, 32), Field(6, 0, 32)];
    pub const OUTPUT: Field = Field(7, 0, 32);
    pub const WORK: Field = Field(8, 0, 32);
    pub const READ: Field = Field(9, 0, 5);
}

struct Context([u32; 16]);

impl Context {
    fn load(ram: &[u8], at: usize) -> Self {
        Context(std::array::from_fn(|i| word(ram, at + 4 * i)))
    }

    fn store(&self, ram: &mut [u8], at: usize) {
        for (i, w) in self.0.iter().enumerate() {
            put_word(ram, at + 4 * i, *w);
        }
    }

    fn get(&self, Field(w, low, width): Field) -> u32 {
        self.0[w] >> low & (u32::MAX >> (32 - width))
    }

    fn set(&mut self, Field(w, low, width): Field, v: u32) {
        let mask = u32::MAX >> (32 - width);
        self.0[w] = self.0[w] & !(mask << low) | (v & mask) << low;
    }
}

fn index(ram: &[u8], at: usize) -> usize {
    at & (ram.len() - 1) & !3
}

fn word(ram: &[u8], at: usize) -> u32 {
    let a = index(ram, at);
    u32::from_be_bytes(ram[a..a + 4].try_into().unwrap())
}

fn put_word(ram: &mut [u8], at: usize, v: u32) {
    let a = index(ram, at);
    ram[a..a + 4].copy_from_slice(&v.to_be_bytes());
}

/// Tell memory's other users about a range before it is used.
fn claim(ram: &mut dyn Dma, at: usize, len: usize, write: bool) {
    let size = ram.raw().len();
    let at = at & (size - 1) & !3;
    let range = at..(at + len).min(size);
    if write {
        ram.get_mut(range);
    } else {
        ram.get(range);
    }
}

/// A place in a stream.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Place {
    buffer: usize,
    packet: u32,
    bit: usize,
}

/// Why there is no frame to decode.
enum Dry {
    /// No more frames begin in what has been provided; the stream goes on
    /// here.
    Finished(Place),
    /// A frame runs on into a buffer that has not been provided yet.
    Cut,
}

struct Frame {
    data: Vec<u8>,
    start: usize,
    len: usize,
    /// The packet it ends in, if it is not the one it begins in.
    ends: Option<Place>,
}

impl Context {
    fn packet_at(&self, p: Place) -> usize {
        self.get(field::INPUT[p.buffer]) as usize + p.packet as usize * PACKET_BYTES
    }

    fn header(&self, ram: &[u8], p: Place) -> Header {
        Header::parse(word(ram, self.packet_at(p)))
    }

    /// The packet's frames, from the byte that holds bit `p.bit`.
    fn payload<'a>(&self, ram: &'a [u8], p: Place) -> &'a [u8] {
        let at = self.packet_at(p) & (ram.len() - 1);
        &ram[(at + p.bit / 8).min(ram.len())..(at + PACKET_BYTES).min(ram.len())]
    }

    /// The start of the stream's packet after `p`; as an error if it has
    /// not been provided yet.
    fn after(&self, ram: &[u8], p: Place) -> Result<Place, Place> {
        let packet = p.packet + 1 + self.header(ram, p).skip as u32;
        let count = self.get(field::PACKETS[p.buffer]);
        if packet < count {
            return Ok(Place { packet, bit: HEADER_BITS, ..p });
        }
        let next = Place { buffer: p.buffer ^ 1, packet: packet - count, bit: HEADER_BITS };
        let current = self.get(field::BUFFER) as usize;
        let there =
            next.buffer != current && self.get(field::VALID[next.buffer]) != 0 && next.packet < self.get(field::PACKETS[next.buffer]);
        if there { Ok(next) } else { Err(next) }
    }

    /// The first frame at or after `p`.
    fn seek(&self, ram: &[u8], mut p: Place) -> Result<Place, Dry> {
        loop {
            if let Some(first) = self.header(ram, p).first {
                let bit = p.bit.max(first);
                if bit < PACKET_BITS {
                    return Ok(Place { bit, ..p });
                }
            }
            p = self.after(ram, p).map_err(Dry::Finished)?;
        }
    }

    /// The bits of the frame at `p`; nothing if the packet's frames end
    /// before it.
    fn frame(&self, ram: &[u8], p: Place) -> Result<Option<Frame>, Dry> {
        let start = p.bit % 8;
        let mut last = p;
        let mut data = self.payload(ram, p).to_vec();
        while 8 * data.len() < start + LENGTH_BITS {
            last = self.after(ram, last).map_err(|_| Dry::Cut)?;
            data.extend_from_slice(self.payload(ram, last));
        }
        let top = data.iter().chain(&[0; 4]).take(4).fold(0u32, |v, b| v << 8 | *b as u32);
        let len = (top << start >> (32 - LENGTH_BITS)) as usize;
        if len <= LENGTH_BITS || len == (1 << LENGTH_BITS) - 1 {
            return Ok(None);
        }
        while 8 * data.len() < start + len {
            last = self.after(ram, last).map_err(|_| Dry::Cut)?;
            data.extend_from_slice(self.payload(ram, last));
        }
        Ok(Some(Frame { data, start, len, ends: (last != p).then_some(last) }))
    }

    fn place(&self) -> Place {
        let at = self.get(field::POSITION) as usize;
        Place { buffer: self.get(field::BUFFER) as usize, packet: (at / PACKET_BITS) as u32, bit: (at % PACKET_BITS).max(HEADER_BITS) }
    }

    /// Continue at `p`, giving back the buffer it has left.
    fn go(&mut self, p: Place) {
        let current = self.get(field::BUFFER) as usize;
        if p.buffer != current {
            self.set(field::VALID[current], 0);
            self.set(field::BUFFER, p.buffer as u32);
        }
        self.set(field::POSITION, p.packet * PACKET_BITS as u32 + p.bit as u32);
    }

    /// Blocks of the ring that can be written.
    fn room(&self) -> u32 {
        let (blocks, read, write) = (self.get(field::BLOCKS), self.get(field::READ), self.get(field::WRITE));
        if self.get(field::ROOM) == 0 || read >= blocks || write >= blocks {
            0
        } else if read > write {
            read - write
        } else {
            blocks - write + read
        }
    }

    fn write(&mut self, ram: &mut [u8], samples: &[[i16; FRAME]; 2], part: u32) {
        let channels = 1 + self.get(field::STEREO) as usize;
        let from = part as usize * PART;
        let mut bytes = (from..from + PART).flat_map(|i| (0..channels).flat_map(move |c| samples[c][i].to_be_bytes()));
        for _ in 0..channels {
            let write = self.get(field::WRITE);
            let at = self.get(field::OUTPUT).wrapping_add(write * BLOCK_BYTES) as usize & (ram.len() - 1) & !3;
            ram[at..at + BLOCK_BYTES as usize].iter_mut().zip(&mut bytes).for_each(|(to, b)| *to = b);
            self.set(field::WRITE, if write + 1 == self.get(field::BLOCKS) { 0 } else { write + 1 });
        }
        if self.get(field::WRITE) == self.get(field::READ) {
            self.set(field::ROOM, 0);
        }
    }
}

/// What is kept for a context between runs.
#[derive(Debug, Default)]
struct Voice {
    mark: u32,
    tail: Tail,
}

#[derive(Debug)]
pub struct Xma {
    regs: [u32; 64],
    voices: BTreeMap<u32, Voice>,
    marks: u32,
    /// Frames decoded, and those that could not be.
    pub frames: u64,
    pub damaged: u64,
}

xe_state::state!(Voice { mark, tail });
xe_state::state!(Xma { regs, voices, marks, frames, damaged });

impl Default for Xma {
    fn default() -> Self {
        Xma { regs: [0; 64], voices: BTreeMap::new(), marks: 0, frames: 0, damaged: 0 }
    }
}

impl Xma {
    pub fn handles(addr: u64) -> bool {
        (BASE..BASE + 3 * BANK).contains(&addr)
    }

    pub fn read(&self, addr: u64) -> u32 {
        match (addr - BASE) as usize / 4 {
            reg::CURRENT => reg::NO_CONTEXT,
            r => self.regs.get(r).copied().unwrap_or(0),
        }
    }

    pub fn write(&mut self, addr: u64, v: u32, ram: &mut dyn Dma) {
        let off = addr - BASE;
        let r = &mut self.regs[(off % BANK) as usize / 4];
        match off / BANK {
            0 => *r = v,
            1 => *r |= v,
            _ => *r &= !v,
        }
        if self.regs[reg::CONTROL] & ENABLED != ENABLED {
            return;
        }
        for w in 0..reg::ACTIVE_WORDS {
            let mut active = std::mem::take(&mut self.regs[reg::ACTIVE + w]);
            while active != 0 {
                self.run(32 * w as u32 + active.trailing_zeros(), ram);
                active &= active - 1;
            }
        }
    }

    /// Decode a context until its ring is full or its input runs out.
    fn run(&mut self, n: u32, ram: &mut dyn Dma) {
        let at = self.regs[reg::CONTEXTS].wrapping_add(n * CONTEXT_BYTES) as usize;
        claim(ram, at, CONTEXT_BYTES as usize, true);
        let mut c = Context::load(ram.raw(), at);
        claim(ram, c.get(field::WORK) as usize, 4, true);
        claim(ram, c.get(field::OUTPUT) as usize, (c.get(field::BLOCKS) * BLOCK_BYTES) as usize, true);
        for b in 0..2 {
            claim(ram, c.get(field::INPUT[b]) as usize, c.get(field::PACKETS[b]) as usize * PACKET_BYTES, false);
        }
        let ram = ram.raw();
        let voice = self.voices.entry(n).or_default();
        let work = c.get(field::WORK) as usize;
        if work != 0 && (voice.mark == 0 || word(ram, work) != voice.mark) {
            self.marks = self.marks % 0xFF_FFFF + 1;
            *voice = Voice { mark: 0x5800_0000 | self.marks, tail: Tail::default() };
            put_word(ram, work, voice.mark);
        }

        let channels = 1 + c.get(field::STEREO);
        let format = Format { channels: channels as usize, rate: RATES[c.get(field::RATE) as usize] };
        // A loop whose parts to play are none would never fill the ring.
        let mut quiet = 0;
        while c.room() >= channels && quiet < 64 {
            quiet += 1;
            let current = c.get(field::BUFFER) as usize;
            if c.get(field::VALID[current]) == 0 {
                if c.get(field::VALID[current ^ 1]) == 0 {
                    break;
                }
                c.set(field::BUFFER, current as u32 ^ 1);
                c.set(field::POSITION, HEADER_BITS as u32);
            }
            let from = c.place();
            let next = if from.packet < c.get(field::PACKETS[from.buffer]) {
                c.seek(ram, from)
            } else {
                Err(Dry::Finished(Place { buffer: from.buffer ^ 1, packet: 0, bit: HEADER_BITS }))
            };
            let frame = next.and_then(|p| Ok((p, c.frame(ram, p)?)));
            let (p, frame) = match frame {
                Ok(f) => f,
                Err(Dry::Cut) => break,
                Err(Dry::Finished(next)) => {
                    // It may have gone through the other buffer as well.
                    c.go(Place { buffer: from.buffer ^ 1, ..next });
                    c.go(next);
                    continue;
                }
            };
            c.go(p);
            let Some(frame) = frame else {
                c.go(c.after(ram, p).unwrap_or_else(|next| next));
                continue;
            };

            let decoded = decode(&frame.data, frame.start, frame.len, format, &voice.tail);
            let damaged = decoded.is_err();
            let (samples, tail) = decoded.map_or_else(|_| ([[0; FRAME]; 2], Tail::default()), |d| (d.samples, d.tail));
            let looping = c.get(field::LOOPS) != 0 && c.get(field::POSITION) == c.get(field::LOOP_END);
            let end = if looping { c.get(field::LOOP_LAST_PART) + 1 } else { PARTS };
            let mut part = c.get(field::START_PART);
            while part < end && c.room() >= channels {
                c.write(ram, &samples, part);
                part += 1;
                quiet = 0;
            }
            if part < end {
                c.set(field::START_PART, part);
                break;
            }

            self.frames += 1;
            self.damaged += damaged as u64;
            voice.tail = tail;
            c.set(field::START_PART, 0);
            if looping {
                let loops = c.get(field::LOOPS);
                // All ones loops for ever.
                if loops != 0xFF {
                    c.set(field::LOOPS, loops - 1);
                }
                c.set(field::POSITION, c.get(field::LOOP_START).max(HEADER_BITS as u32));
                c.set(field::START_PART, c.get(field::LOOP_START_PART));
            } else if let Some(end) = frame.ends {
                c.go(end);
            } else {
                let last = frame.start + frame.len - 1;
                let more = frame.data[last / 8] << (last % 8) & 0x80 != 0;
                if more && p.bit + frame.len < PACKET_BITS {
                    c.go(Place { bit: p.bit + frame.len, ..p });
                } else {
                    c.go(c.after(ram, p).unwrap_or_else(|next| next));
                }
            }
        }
        c.store(ram, at);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xe_xma::encode::{self, Bits, Plan};

    const CONTEXTS: usize = 0x1000;
    const WORK: usize = 0x2000;
    const RING: usize = 0x4000;
    const INPUT: [usize; 2] = [0x1_0000, 0x4_0000];
    const N: usize = 5;
    const AT: usize = CONTEXTS + 64 * N;
    const KICK: u64 = BASE + BANK + 0x40;

    fn stream(channels: usize, count: usize, detail: f64) -> (Format, Vec<Bits>) {
        let format = Format { channels, rate: 48_000 };
        let input: Vec<Vec<f64>> = (0..channels)
            .map(|c| {
                let f = 0.03 * (c + 1) as f64;
                (0..count * FRAME).map(|i| 9000.0 * (i as f64 * f + (i as f64 / 3e3).powi(2)).sin()).collect()
            })
            .collect();
        (format, encode::frames(format, &input, &vec![Plan { detail, ..Plan::new(channels) }; count]))
    }

    /// What the ring should receive: each frame's parts, interleaved.
    fn parts(format: Format, frames: &[Bits], tail: &mut Tail) -> Vec<Vec<i16>> {
        let mut out = Vec::new();
        for f in frames {
            let d = decode(&f.data, 0, f.len, format, tail).unwrap();
            *tail = d.tail;
            for p in 0..4 {
                let range = p * PART..(p + 1) * PART;
                out.push(range.flat_map(|i| (0..format.channels).map(move |c| d.samples[c][i])).collect());
            }
        }
        out
    }

    struct Player {
        xma: Xma,
        ram: Vec<u8>,
    }

    impl Player {
        fn new(format: Format, blocks: u32) -> Self {
            let mut p = Player { xma: Xma::default(), ram: vec![0; 0x10_0000] };
            p.xma.write(BASE, CONTEXTS as u32, &mut p.ram);
            p.xma.write(BASE + 4, ENABLED, &mut p.ram);
            p.change(|c| {
                c.set(field::BLOCKS, blocks);
                c.set(field::RATE, 3);
                c.set(field::STEREO, format.channels as u32 - 1);
                c.set(field::ROOM, 1);
                c.set(field::POSITION, 32);
                c.set(field::INPUT[0], INPUT[0] as u32);
                c.set(field::INPUT[1], INPUT[1] as u32);
                c.set(field::OUTPUT, RING as u32);
                c.set(field::WORK, WORK as u32);
            });
            p
        }

        fn context(&self) -> Context {
            Context::load(&self.ram, AT)
        }

        fn change(&mut self, f: impl FnOnce(&mut Context)) {
            let mut c = self.context();
            f(&mut c);
            c.store(&mut self.ram, AT);
        }

        fn feed(&mut self, buffer: usize, data: &[u8]) {
            self.ram[INPUT[buffer]..][..data.len()].copy_from_slice(data);
            self.change(|c| {
                c.set(field::PACKETS[buffer], (data.len() / PACKET_BYTES) as u32);
                c.set(field::VALID[buffer], 1);
            });
        }

        fn kick(&mut self) {
            self.xma.write(KICK, 1 << N, &mut self.ram);
            assert_eq!(self.xma.read(BASE + 0x40), 0);
        }

        /// Take up to `most` blocks out of the ring.
        fn take(&mut self, most: u32) -> Vec<i16> {
            let mut c = self.context();
            let (blocks, read, write) = (c.get(field::BLOCKS), c.get(field::READ), c.get(field::WRITE));
            let full = c.get(field::ROOM) == 0;
            let n = if full { blocks } else { (write + blocks - read) % blocks }.min(most);
            let mut out = Vec::new();
            for i in 0..n {
                let at = RING + ((read + i) % blocks) as usize * 256;
                out.extend(self.ram[at..at + 256].chunks(2).map(|b| i16::from_be_bytes([b[0], b[1]])));
            }
            c.set(field::READ, (read + n) % blocks);
            if n != 0 {
                c.set(field::ROOM, 1);
            }
            c.store(&mut self.ram, AT);
            out
        }
    }

    #[test]
    fn a_stream_comes_out_whole_however_it_is_fed_and_drained() {
        for (channels, skip, blocks, per_buffer) in [(2, 0, 30, 5), (1, 0, 8, 1), (2, 0, 7, 2), (1, 2, 31, 4), (2, 1, 16, 3), (2, 0, 2, 1)]
        {
            let (format, frames) = stream(channels, 60, 40.0);
            let data = encode::packets(&frames, skip);
            let mut chunks = data.chunks(per_buffer * PACKET_BYTES);
            let mut p = Player::new(format, blocks);
            let (mut out, mut next, mut idle) = (Vec::new(), 0, 0);
            for turn in 0u32.. {
                while p.context().get(field::VALID[next]) == 0
                    && let Some(chunk) = chunks.next()
                {
                    p.feed(next, chunk);
                    next ^= 1;
                }
                p.kick();
                let got = p.take(1 + turn * 7 % 11);
                idle = if got.is_empty() { idle + 1 } else { 0 };
                out.extend(got);
                if idle > 3 {
                    break;
                }
            }
            let want = parts(format, &frames, &mut Tail::default()).concat();
            assert_eq!(out.len(), want.len(), "{channels} channels, skip {skip}, {blocks} blocks");
            assert!(out == want, "{channels} channels, skip {skip}, {blocks} blocks");
            let c = p.context();
            assert_eq!((c.get(field::VALID[0]), c.get(field::VALID[1])), (0, 0));
            assert_eq!((p.xma.frames, p.xma.damaged), (60, 0));
        }
    }

    #[test]
    fn no_context_is_seen_in_work() {
        let xma = Xma::default();
        let current = xma.read(BASE + 4 * reg::CURRENT as u64) & 0x1FF;
        assert!((0..32 * reg::ACTIVE_WORDS as u32).all(|n| n != current), "context {current} never ends");
    }

    #[test]
    fn a_frame_that_runs_on_waits_for_the_next_buffer() {
        let (format, frames) = stream(1, 40, 40.0);
        let data = encode::packets(&frames, 0);
        let whole = frames
            .iter()
            .scan(0, |at, f| {
                *at += f.len;
                Some(*at)
            })
            .take_while(|&at| at <= PACKET_BITS - HEADER_BITS)
            .count();
        let mut p = Player::new(format, 31);
        p.feed(0, &data[..PACKET_BYTES]);
        let mut out = Vec::new();
        for _ in 0..20 {
            p.kick();
            out.extend(p.take(31));
        }
        assert_eq!(out.len(), whole * FRAME);
        assert_eq!(p.context().get(field::VALID[0]), 1);
        p.feed(1, &data[PACKET_BYTES..2 * PACKET_BYTES]);
        p.kick();
        let c = p.context();
        assert_eq!((c.get(field::VALID[0]), c.get(field::BUFFER)), (0, 1));
    }

    #[test]
    fn a_frame_can_begin_at_any_of_a_packets_last_bits() {
        let (format, frames) = stream(1, 1, 40.0);
        let (frame, want) = (&frames[0], parts(format, &frames, &mut Tail::default()).concat());
        for at in PACKET_BITS - 40..PACKET_BITS {
            let mut data = vec![0; 2 * PACKET_BYTES];
            data[..4].copy_from_slice(&(1u32 << 26 | ((at - HEADER_BITS) as u32) << 11).to_be_bytes());
            data[PACKET_BYTES..][..4].copy_from_slice(&(0x7FFFu32 << 11).to_be_bytes());
            for i in 0..frame.len {
                let to = if at + i < PACKET_BITS { at + i } else { at + i + HEADER_BITS };
                data[to / 8] |= (frame.data[i / 8] >> (7 - i % 8) & 1) << (7 - to % 8);
            }
            let mut p = Player::new(format, 8);
            p.feed(0, &data[..PACKET_BYTES]);
            p.feed(1, &data[PACKET_BYTES..]);
            p.kick();
            assert_eq!((p.xma.frames, p.xma.damaged), (1, 0), "from bit {at}");
            assert!(p.take(8) == want, "from bit {at}");
        }
    }

    #[test]
    fn a_loop_plays_the_parts_it_names() {
        let (format, frames) = stream(1, 6, 4.0);
        let at = |n: usize| (HEADER_BITS + frames[..n].iter().map(|f| f.len).sum::<usize>()) as u32;
        assert!(at(4) < PACKET_BITS as u32);
        let mut p = Player::new(format, 31);
        p.feed(0, &encode::packets(&frames, 0));
        p.change(|c| {
            c.set(field::LOOPS, 2);
            c.set(field::LOOP_START, at(1));
            c.set(field::LOOP_START_PART, 3);
            c.set(field::LOOP_END, at(3));
            c.set(field::LOOP_LAST_PART, 1);
        });
        let mut out = Vec::new();
        for _ in 0..30 {
            p.kick();
            out.extend(p.take(5));
        }
        let mut tail = Tail::default();
        let mut want = parts(format, &frames[..4], &mut tail)[..14].to_vec();
        for _ in 0..2 {
            let turn = parts(format, &frames[1..4], &mut tail);
            want.extend_from_slice(&turn[3..10]);
        }
        assert_eq!(p.context().get(field::LOOPS), 0);
        assert!(out.len() > want.concat().len());
        assert!(out[..want.concat().len()] == want.concat());
    }

    #[test]
    fn clearing_the_work_buffer_starts_a_stream_afresh() {
        let (format, frames) = stream(1, 4, 40.0);
        let data = encode::packets(&frames, 0);
        let mut p = Player::new(format, 16);
        let mut play = |clear: bool| {
            if clear {
                p.ram[WORK..WORK + 256].fill(0);
            }
            p.change(|c| c.set(field::POSITION, 32));
            p.feed(0, &data);
            p.change(|c| c.set(field::BUFFER, 0));
            p.kick();
            p.take(16)
        };
        let first = play(true);
        assert_eq!(first.len(), 16 * PART);
        assert!(play(true) == first);
        assert!(play(false) != first, "what is left of the stream before is mixed in");
    }

    #[test]
    fn a_position_can_start_inside_a_frame() {
        let (format, frames) = stream(2, 5, 40.0);
        let mut p = Player::new(format, 8);
        p.feed(0, &encode::packets(&frames, 0));
        p.change(|c| {
            c.set(field::POSITION, (HEADER_BITS + frames[0].len) as u32);
            c.set(field::START_PART, 2);
        });
        p.kick();
        let want = parts(format, &frames[1..], &mut Tail::default());
        assert!(p.take(8) == want[2..6].concat());
    }

    #[test]
    fn nonsense_in_a_context_ends() {
        let mut x = 99u32;
        let mut p = Player::new(Format { channels: 2, rate: 48_000 }, 30);
        for _ in 0..2000 {
            for i in 0..16 {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                put_word(&mut p.ram, AT + 4 * i, x ^ x >> 13);
            }
            p.kick();
        }
    }
}
