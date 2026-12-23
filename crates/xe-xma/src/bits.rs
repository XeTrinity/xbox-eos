use crate::Broken;

/// Reads big-endian bit fields. Reading past the end is an error.
pub struct Reader<'a> {
    data: &'a [u8],
    pub at: usize,
    pub end: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8], start: usize, end: usize) -> Self {
        Reader { data, at: start, end: end.min(8 * data.len()) }
    }

    /// The next 32 bits, zeros past the end of the data.
    pub fn peek(&self) -> u32 {
        let first = self.at / 8;
        let v = (0..5).fold(0u64, |v, i| v << 8 | self.data.get(first + i).copied().unwrap_or(0) as u64);
        (v >> (8 - self.at % 8)) as u32
    }

    pub fn skip(&mut self, n: usize) -> Result<(), Broken> {
        self.at += n;
        if self.at > self.end { Err(Broken("ran past its end")) } else { Ok(()) }
    }

    pub fn bits(&mut self, n: usize) -> Result<u32, Broken> {
        let v = if n == 0 { 0 } else { self.peek() >> (32 - n) };
        self.skip(n)?;
        Ok(v)
    }

    pub fn bit(&mut self) -> Result<bool, Broken> {
        Ok(self.bits(1)? != 0)
    }
}

/// A prefix code whose codes count up in the order the lengths are listed.
pub struct Codebook {
    /// Each code's bits at the top of a word, and its length.
    pub codes: Vec<(u32, u8)>,
}

impl Codebook {
    pub fn new(lengths: impl Iterator<Item = u8>) -> Self {
        let mut next = 0u64;
        let codes = lengths.map(|n| {
            let code = next as u32;
            next += 1 << (32 - n);
            (code, n)
        });
        Codebook { codes: codes.collect() }
    }

    /// Read one code: its place in the list.
    pub fn read(&self, r: &mut Reader) -> Result<usize, Broken> {
        let v = r.peek();
        let i = self.codes.partition_point(|&(code, _)| code <= v) - 1;
        r.skip(self.codes[i].1 as usize)?;
        Ok(i)
    }
}
