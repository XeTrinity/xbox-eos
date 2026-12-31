//! LZX decompression, as programs (XEX files) use it.
//!
//! The format is the one of cabinet files, which Microsoft documents in
//! "Microsoft LZX Data Compression Format" and, for a later variant, in
//! MS-PATCH: Huffman codes over a sliding window, in frames of 32 KB.

const FRAME: usize = 0x8000;
const MIN_MATCH: usize = 2;
const LENGTHS: usize = 249;
/// Every tree's codes are at most this long.
const LONGEST: usize = 16;

type R<T> = Result<T, String>;

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
    held: u64,
    count: u32,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Bits { data, at: 0, held: 0, count: 0 }
    }

    /// The stream is made of little-endian 16-bit words, highest bit first.
    /// Past its end there are zeros, which the last code may look at.
    fn fill(&mut self, n: u32) {
        while self.count < n {
            let byte = |i: usize| *self.data.get(i).unwrap_or(&0) as u64;
            self.held = self.held << 16 | byte(self.at + 1) << 8 | byte(self.at);
            self.at += 2;
            self.count += 16;
        }
    }

    fn peek(&mut self, n: u32) -> u32 {
        self.fill(n);
        (self.held >> (self.count - n)) as u32 & ((1u64 << n) - 1) as u32
    }

    fn take(&mut self, n: u32) -> u32 {
        let v = self.peek(n);
        self.count -= n;
        v
    }

    fn align(&mut self) {
        self.count -= self.count % 16;
    }

    fn overrun(&self) -> bool {
        self.at.saturating_sub(self.count as usize / 8) > self.data.len() + 2
    }
}

/// A canonical Huffman code: for each length the first code, and the symbols
/// in order.
#[derive(Default)]
struct Tree {
    /// First code, first index in `symbols` and number of codes by length.
    by_length: [(u32, u32, u32); LONGEST + 1],
    symbols: Vec<u16>,
}

xe_state::state!(Tree { by_length, symbols });

impl Tree {
    fn new(lengths: &[u8]) -> R<Self> {
        let mut by_length = [(0, 0, 0); LONGEST + 1];
        for &l in lengths.iter().filter(|&&l| l != 0) {
            by_length[l as usize].2 += 1;
        }
        let (mut code, mut index) = (0u32, 0);
        for (l, e) in by_length.iter_mut().enumerate().skip(1) {
            code <<= 1;
            (e.0, e.1) = (code, index);
            code += e.2;
            index += e.2;
            if code > 1 << l {
                return Err("damaged compressed data: too many codes".into());
            }
        }
        let mut symbols: Vec<u16> = (0..lengths.len() as u16).filter(|&s| lengths[s as usize] != 0).collect();
        symbols.sort_by_key(|&s| lengths[s as usize]);
        Ok(Tree { by_length, symbols })
    }

    fn read(&self, bits: &mut Bits) -> R<usize> {
        let ahead = bits.peek(LONGEST as u32);
        for (l, &(first, index, count)) in self.by_length.iter().enumerate().skip(1) {
            let code = ahead >> (LONGEST - l);
            if code >= first && code - first < count {
                bits.count -= l as u32;
                return Ok(self.symbols[(index + code - first) as usize] as usize);
            }
        }
        Err("damaged compressed data: no such code".into())
    }
}

/// Lengths are written as differences to those of the block before.
fn read_lengths(bits: &mut Bits, lengths: &mut [u8]) -> R<()> {
    let pre: [u8; 20] = std::array::from_fn(|_| bits.take(4) as u8);
    let pre = Tree::new(&pre)?;
    let changed = |old: u8, code: usize| ((old as usize + 17 - code) % 17) as u8;
    let mut i = 0;
    while i < lengths.len() {
        let (run, value) = match pre.read(bits)? {
            17 => (4 + bits.take(4) as usize, 0),
            18 => (20 + bits.take(5) as usize, 0),
            19 => {
                let run = 4 + bits.take(1) as usize;
                let code = pre.read(bits)?;
                if code > 16 {
                    return Err("damaged compressed data: bad code length".into());
                }
                (run, changed(lengths[i], code))
            }
            code => (1, changed(lengths[i], code)),
        };
        let end = i + run;
        lengths.get_mut(i..end).ok_or("damaged compressed data: too many code lengths")?.fill(value);
        i = end;
    }
    Ok(())
}

/// How many bits follow the number of a distance.
fn extra_bits(slot: usize) -> u32 {
    if slot < 4 { 0 } else { (slot as u32 / 2 - 1).min(17) }
}

/// Unpack `size` bytes. `window` is the size of the window, a power of two
/// from 32 KB to 2 MB.
pub fn unpack(data: &[u8], window: usize, size: usize) -> R<Vec<u8>> {
    let mut unpacker = Unpacker::new(window)?;
    let mut bits = Bits::new(data);
    while unpacker.out.len() < size {
        let left = size - unpacker.out.len();
        unpacker.frame(&mut bits, left.min(FRAME))?;
    }
    Ok(unpacker.out)
}

/// What is known between one frame and the next.
pub struct Unpacker {
    window: usize,
    /// The smallest distance with each number.
    base: Vec<usize>,
    out: Vec<u8>,
    main: Vec<u8>,
    long: [u8; LENGTHS],
    recent: [usize; 3],
    trees: Option<(Tree, Tree, Option<Tree>)>,
    /// Bytes to come in the current block.
    left: usize,
    odd: bool,
    begun: bool,
}

xe_state::state!(Unpacker { window, base, out, main, long, recent, trees, left, odd, begun });

/// One for the smallest window.
impl Default for Unpacker {
    fn default() -> Self {
        Unpacker::new(FRAME).unwrap()
    }
}

impl Unpacker {
    pub fn new(window: usize) -> R<Self> {
        let slots = match window {
            0x8000 => 30,
            0x1_0000 => 32,
            0x2_0000 => 34,
            0x4_0000 => 36,
            0x8_0000 => 38,
            0x10_0000 => 42,
            0x20_0000 => 50,
            _ => return Err(format!("no such compression window: {window:#x}")),
        };
        let base = (0..slots).scan(0, |at, s| Some(std::mem::replace(at, *at + (1 << extra_bits(s))))).collect();
        Ok(Unpacker {
            window,
            base,
            out: Vec::new(),
            main: vec![0; 256 + 8 * slots],
            long: [0; LENGTHS],
            recent: [1; 3],
            trees: None,
            left: 0,
            odd: false,
            begun: false,
        })
    }

    /// Unpack the next `size` bytes, at most 32 KB, from data of their own.
    pub fn next(&mut self, data: &[u8], size: usize) -> R<&[u8]> {
        if self.out.len() > 2 * self.window {
            self.out.drain(..self.out.len() - self.window);
        }
        let start = self.out.len();
        self.frame(&mut Bits::new(data), size.min(FRAME))?;
        Ok(&self.out[start..])
    }

    fn frame(&mut self, bits: &mut Bits, size: usize) -> R<()> {
        if !std::mem::replace(&mut self.begun, true) && bits.take(1) != 0 {
            return Err("compressed data for an x86 processor".into());
        }
        let out = &mut self.out;
        let (end, frame) = (out.len() + size, out.len() + FRAME);
        while out.len() < end {
            if self.left == 0 {
                if std::mem::take(&mut self.odd) {
                    bits.at += 1;
                }
                let kind = bits.take(3);
                self.left = (bits.take(16) << 8 | bits.take(8)) as usize;
                self.trees = match kind {
                    1 | 2 => {
                        let aligned = (kind == 2).then(|| std::array::from_fn::<u8, 8, _>(|_| bits.take(3) as u8));
                        let aligned = aligned.map(|l| Tree::new(&l)).transpose()?;
                        let (bytes, matches) = self.main.split_at_mut(256);
                        read_lengths(bits, bytes)?;
                        read_lengths(bits, matches)?;
                        read_lengths(bits, &mut self.long)?;
                        Some((Tree::new(&self.main)?, Tree::new(&self.long)?, aligned))
                    }
                    3 => {
                        // At least one bit is skipped.
                        bits.fill(1);
                        bits.align();
                        bits.at -= bits.count as usize / 8;
                        bits.count = 0;
                        for r in &mut self.recent {
                            let b = bits.data.get(bits.at..bits.at + 4).ok_or("the compressed data ends early")?;
                            *r = u32::from_le_bytes(b.try_into().unwrap()) as usize;
                            bits.at += 4;
                        }
                        self.odd = self.left % 2 == 1;
                        None
                    }
                    _ => return Err(format!("damaged compressed data: block type {kind}")),
                };
                if self.left == 0 {
                    return Err("damaged compressed data: an empty block".into());
                }
            }
            let Some((main, long, aligned)) = &self.trees else {
                let n = self.left.min(end - out.len());
                out.extend(bits.data.get(bits.at..bits.at + n).ok_or("the compressed data ends early")?);
                bits.at += n;
                self.left -= n;
                continue;
            };
            let symbol = main.read(bits)?;
            if symbol < 256 {
                out.push(symbol as u8);
                self.left -= 1;
                continue;
            }
            let symbol = symbol - 256;
            let mut length = symbol & 7;
            if length == 7 {
                length += long.read(bits)?;
            }
            length += MIN_MATCH;
            let slot = symbol >> 3;
            let recent = &mut self.recent;
            let distance = match slot {
                0 => recent[0],
                1 | 2 => {
                    recent.swap(0, slot);
                    recent[0]
                }
                _ => {
                    let extra = extra_bits(slot);
                    let more = match aligned {
                        Some(tree) if extra >= 3 => (bits.take(extra - 3) as usize) << 3 | tree.read(bits)?,
                        _ => bits.take(extra) as usize,
                    };
                    let distance = self.base[slot] + more - 2;
                    *recent = [distance, recent[0], recent[1]];
                    distance
                }
            };
            if distance == 0 || distance > out.len() || length > self.left || out.len() + length > frame {
                return Err("damaged compressed data: a match out of bounds".into());
            }
            for _ in 0..length {
                out.push(out[out.len() - distance]);
            }
            self.left -= length;
        }
        out.truncate(end);
        if bits.overrun() {
            return Err("the compressed data ends early".into());
        }
        if self.trees.is_some() {
            bits.align();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Writes the stream's words, highest bit first.
    #[derive(Default)]
    struct Writer(Vec<bool>);

    impl Writer {
        fn put(&mut self, v: u32, n: u32) -> &mut Self {
            self.0.extend((0..n).rev().map(|i| v >> i & 1 != 0));
            self
        }
        fn bytes(&self) -> Vec<u8> {
            let word = |w: &[bool]| (0..16).fold(0u16, |v, i| v << 1 | *w.get(i).unwrap_or(&false) as u16);
            self.0.chunks(16).flat_map(|w| word(w).to_le_bytes()).collect()
        }
    }

    #[test]
    fn stored_blocks_come_out_as_they_are() {
        let text = b"plain text, an odd number.";
        let mut w = Writer::default();
        w.put(0, 1).put(3, 3).put(0, 16).put(text.len() as u32, 8);
        let mut data = w.bytes();
        data.extend([1u32, 1, 1].iter().flat_map(|r| r.to_le_bytes()));
        data.extend(text);
        assert_eq!(unpack(&data, 0x8000, text.len()).unwrap(), text);
    }

    /// A block of `size` times 'a': two symbols with codes of one bit, 'a' and
    /// a match of 7 at the most recent distance (1).
    fn many(size: u32) -> Writer {
        let mut w = Writer::default();
        w.put(0, 1).put(1, 3).put(size >> 8, 16).put(size & 0xFF, 8);
        // The code for lengths: 0 is '0', 16 (one more than none) '10', 18 '11'.
        let pre = |w: &mut Writer| {
            for i in 0..20 {
                w.put([(0, 1), (16, 2), (18, 2)].iter().find(|p| p.0 == i).map_or(0, |p| p.1), 4);
            }
        };
        let zeros = |w: &mut Writer, mut n: u32| {
            while n >= 20 {
                let run = n.min(51);
                w.put(0b11, 2).put(run - 20, 5);
                n -= run;
            }
            w.put(0, n);
        };
        pre(&mut w);
        zeros(&mut w, 97);
        w.put(0b10, 2);
        zeros(&mut w, 158);
        pre(&mut w);
        zeros(&mut w, 5);
        w.put(0b10, 2);
        zeros(&mut w, 234);
        pre(&mut w);
        zeros(&mut w, 249);
        w
    }

    #[test]
    fn matches_repeat_what_was_written() {
        let mut w = many(8);
        w.put(0, 1).put(1, 1);
        assert_eq!(unpack(&w.bytes(), 0x8000, 8).unwrap(), b"aaaaaaaa");
    }

    #[test]
    fn a_block_goes_on_in_the_next_frame() {
        let mut first = many(FRAME as u32 + 7);
        let matches = (FRAME as u32 - 1) / 7;
        first.put(0, FRAME as u32 - 7 * matches);
        (0..matches).for_each(|_| _ = first.put(1, 1));
        let mut unpacker = Unpacker::new(0x8000).unwrap();
        assert_eq!(unpacker.next(&first.bytes(), FRAME).unwrap(), vec![b'a'; FRAME]);
        // Only a match, which reaches back into the frame before.
        assert_eq!(unpacker.next(&Writer(vec![true]).bytes(), 7).unwrap(), b"aaaaaaa");
    }

    #[test]
    fn damaged_data_is_an_error() {
        assert!(unpack(&[0xFF; 64], 0x8000, 100).is_err());
        assert!(unpack(&[0; 64], 0x8000, 100).is_err());
        assert!(unpack(&[], 0x8000, 100).is_err());
        assert!(unpack(&[0; 64], 1000, 100).is_err());
    }
}
