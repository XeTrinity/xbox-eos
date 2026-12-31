//! Text, blocks of memory, dates and error numbers.

use super::Table;
use super::plain::upper_char;
use crate::kernel::{Args, Kernel, Out, status};

/// Units of 100 ns in a day, and the days from 1601 to 1970.
const DAY: u64 = 864_000_000_000;
const DAYS_TO_1970: i64 = 134_774;

pub(super) const TABLE: Table = &[
    (0x03, "DbgPrint", |k, a| {
        let mut list = List::after(a, 1);
        let text = format(k, a[0], &mut list);
        k.note(format!("says: {}", String::from_utf8_lossy(&text).trim_end()));
        status::SUCCESS.into()
    }),
    (0x13A, "_snprintf", |k, a| {
        let mut list = List::after(a, 3);
        let text = format(k, a[2], &mut list);
        put(k, a[0], a[1], &text)
    }),
    (0x13B, "sprintf", |k, a| {
        let mut list = List::after(a, 2);
        let text = format(k, a[1], &mut list);
        put(k, a[0], u32::MAX, &text)
    }),
    (0x14D, "_vsnprintf", |k, a| {
        let text = format(k, a[2], &mut List::at(a[3]));
        put(k, a[0], a[1], &text)
    }),
    (0x14E, "vsprintf", |k, a| {
        let text = format(k, a[1], &mut List::at(a[2]));
        put(k, a[0], u32::MAX, &text)
    }),
    (0x13D, "_snwprintf", |k, a| {
        let mut list = List::after(a, 3);
        let text = format_wide(k, a[2], &mut list);
        put_wide(k, a[0], a[1], &text)
    }),
    (0x13E, "swprintf", |k, a| {
        let mut list = List::after(a, 2);
        let text = format_wide(k, a[1], &mut list);
        put_wide(k, a[0], u32::MAX, &text)
    }),
    (0x150, "_vsnwprintf", |k, a| {
        let text = format_wide(k, a[2], &mut List::at(a[3]));
        put_wide(k, a[0], a[1], &text)
    }),
    (0x151, "vswprintf", |k, a| {
        let text = format_wide(k, a[1], &mut List::at(a[2]));
        put_wide(k, a[0], u32::MAX, &text)
    }),
    // These only say how long the text would be.
    (0x139, "_scprintf", |k, a| (format(k, a[0], &mut List::after(a, 1)).len() as u32).into()),
    (0x14C, "_vscprintf", |k, a| (format(k, a[0], &mut List::at(a[1])).len() as u32).into()),
    (0x13C, "_scwprintf", |k, a| (format_wide(k, a[0], &mut List::after(a, 1)).len() as u32).into()),
    (0x14F, "_vscwprintf", |k, a| (format_wide(k, a[0], &mut List::at(a[1])).len() as u32).into()),
    (0x115, "RtlAppendStringToString", |k, a| {
        let more = k.counted(a[1]);
        let (len, room, at) = (k.r16(a[0]) as usize, k.r16(a[0] + 2) as usize, k.r32(a[0] + 4));
        if len + more.len() > room {
            return 0xC000_0023.into();
        }
        k.write(at + len as u32, &more);
        k.w16(a[0], (len + more.len()) as u16);
        status::SUCCESS.into()
    }),
    (0x116, "RtlAppendUnicodeStringToString", |k, a| {
        let more = k.counted(a[1]);
        append_wide(k, a[0], &more)
    }),
    (0x117, "RtlAppendUnicodeToString", |k, a| {
        let more = if a[1] == 0 { Vec::new() } else { bytes_of(&k.wide(a[1])) };
        append_wide(k, a[0], &more)
    }),
    (0x11C, "RtlCompareString", |k, a| {
        // (text, text, whether case counts not)
        let texts = [a[0], a[1]].map(|at| {
            let text = k.counted(at);
            if a[2] != 0 { text.into_iter().map(upper_char).collect() } else { text }
        });
        compare(&texts[0], &texts[1]).into()
    }),
    (0x11E, "RtlCompareUnicodeString", |k, a| {
        let texts = [a[0], a[1]].map(|at| {
            let text = k.counted(at).as_chunks().0.iter().map(|c| u16::from_be_bytes(*c)).collect::<Vec<_>>();
            if a[2] != 0 { text.into_iter().map(upper).collect() } else { text }
        });
        compare(&texts[0], &texts[1]).into()
    }),
    (0x11A, "RtlCompareMemory", |k, a| {
        let (x, y) = (k.bytes(a[0], a[2] as usize), k.bytes(a[1], a[2] as usize));
        (x.iter().zip(&y).take_while(|(x, y)| x == y).count() as u32).into()
    }),
    (0x11B, "RtlCompareMemoryUlong", |k, a| {
        let same = (0..a[1] / 4).take_while(|i| k.r32(a[0] + 4 * i) == a[2]).count() as u32;
        (4 * same).into()
    }),
    (0x11D, "RtlCompareStringN", |k, a| {
        // (text, length or -1, text, length or -1, whether case counts not)
        let mut texts = [(a[0], a[1]), (a[2], a[3])].map(|(at, n)| if n == u32::MAX { k.text(at) } else { k.bytes(at, n as usize) });
        if a[4] != 0 {
            texts.iter_mut().for_each(|t| t.make_ascii_lowercase());
        }
        (texts[0].cmp(&texts[1]) as i32 as u32).into()
    }),
    (0x11F, "RtlCompareUnicodeStringN", |k, a| {
        // (text, characters or -1, text, characters or -1, whether case counts not)
        let texts = [(a[0], a[1]), (a[2], a[3])].map(|(at, n)| {
            let text = if n == u32::MAX { k.wide(at) } else { (0..n).map(|i| k.r16(at + 2 * i)).collect() };
            if a[4] != 0 { text.into_iter().map(upper).collect() } else { text }
        });
        (texts[0].cmp(&texts[1]) as i32 as u32).into()
    }),
    (0x149, "RtlUpcaseUnicodeChar", |_, a| (upper(a[0] as u16) as u32).into()),
    (0x124, "RtlDowncaseUnicodeChar", |_, a| (lower(a[0] as u16) as u32).into()),
    (0x121, "RtlCopyString", |k, a| {
        let text = if a[1] == 0 { Vec::new() } else { k.counted(a[1]) };
        let (room, at) = (k.r16(a[0] + 2) as usize, k.r32(a[0] + 4));
        let n = text.len().min(room);
        k.write(at, &text[..n]);
        k.w16(a[0], n as u16);
        a[0].into()
    }),
    (0x122, "RtlCopyUnicodeString", |k, a| {
        let text = if a[1] == 0 { Vec::new() } else { k.counted(a[1]) };
        let (room, at) = (k.r16(a[0] + 2) as usize, k.r32(a[0] + 4));
        let n = text.len().min(room);
        k.write(at, &text[..n]);
        k.w16(a[0], n as u16);
        if n + 2 <= room {
            k.w16(at + n as u32, 0);
        }
        a[0].into()
    }),
    (0x126, "RtlFillMemoryUlong", |k, a| {
        let block: Vec<u8> = a[2].to_be_bytes().repeat(a[1] as usize / 4);
        k.write(a[0], &block);
        a[0].into()
    }),
    (0x127, "RtlFreeAnsiString", free),
    (0x128, "RtlFreeUnicodeString", free),
    (0x123, "RtlCreateUnicodeString", |k, a| {
        // (out, text). Returns whether there was memory.
        let text = bytes_of(&k.wide(a[1]));
        let n = text.len() as u32;
        let Some(at) = k.pool(n + 2) else { return false.into() };
        k.write(at, &text);
        k.words(a[0], &[n << 16 | (n + 2), at]);
        true.into()
    }),
    (0x114, "RtlAnsiStringToUnicodeString", |k, a| {
        // (out, text, whether to allocate)
        let text: Vec<u8> = k.counted(a[1]).into_iter().flat_map(|b| [0, b]).collect();
        let n = text.len() as u32;
        if a[2] != 0 {
            let Some(at) = k.pool(n + 2) else { return status::NO_MEMORY.into() };
            k.words(a[0], &[n << 16 | (n + 2), at]);
        }
        k.w16(a[0], n as u16);
        if (k.r16(a[0] + 2) as u32) < n + 2 {
            return 0x8000_0005.into();
        }
        let at = k.r32(a[0] + 4);
        k.write(at, &text);
        k.w16(at + n, 0);
        status::SUCCESS.into()
    }),
    (0x12C, "RtlInitAnsiString", |k, a| {
        let n = if a[1] == 0 { 0 } else { k.text(a[1]).len() as u32 };
        k.words(a[0], &[n << 16 | (n + (a[1] != 0) as u32), a[1]]);
        a[0].into()
    }),
    (0x12D, "RtlInitUnicodeString", |k, a| {
        let n = if a[1] == 0 { 0 } else { 2 * k.wide(a[1]).len() as u32 };
        k.words(a[0], &[n << 16 | (n + 2 * (a[1] != 0) as u32), a[1]]);
        a[0].into()
    }),
    (0x133, "RtlMultiByteToUnicodeN", |k, a| {
        // (out, room in bytes, bytes written, text, its size)
        let n = a[4].min(a[1] / 2);
        let wide: Vec<u8> = k.bytes(a[3], n as usize).into_iter().flat_map(|b| [0, b]).collect();
        k.write(a[0], &wide);
        k.w32_opt(a[2], 2 * n);
        status::SUCCESS.into()
    }),
    (0x143, "RtlUnicodeToMultiByteN", |k, a| {
        let n = (a[4] / 2).min(a[1]);
        let text = narrow(&k.bytes(a[3], 2 * n as usize));
        k.write(a[0], &text);
        k.w32_opt(a[2], n);
        status::SUCCESS.into()
    }),
    // (out: bytes it takes, text, its size)
    (0x134, "RtlMultiByteToUnicodeSize", |k, a| {
        k.w32(a[0], 2 * a[2]);
        status::SUCCESS.into()
    }),
    (0x144, "RtlUnicodeToMultiByteSize", |k, a| {
        k.w32(a[0], a[2] / 2);
        status::SUCCESS.into()
    }),
    (0x145, "RtlUnicodeToUtf8", |k, a| {
        // (text, its size, whether it is wide, out, room). Only what fits whole
        // is written, and nothing behind it.
        let mut out = Vec::new();
        for c in characters(k, a) {
            let bytes = utf8(c);
            if out.len() + bytes.len() > a[4] as usize {
                break;
            }
            out.extend(bytes);
        }
        k.write(a[3], &out);
        (out.len() as u32).into()
    }),
    (0x146, "RtlUnicodeToUtf8Size", |k, a| {
        let size = characters(k, a).into_iter().map(|c| utf8(c).len() as u32).sum::<u32>();
        size.into()
    }),
    (0x142, "RtlUnicodeStringToAnsiString", |k, a| {
        // (out, text, whether to allocate)
        let text = narrow(&k.counted(a[1]));
        let n = text.len() as u32;
        if a[2] != 0 {
            let Some(at) = k.pool(n + 1) else { return status::NO_MEMORY.into() };
            k.words(a[0], &[n << 16 | (n + 1), at]);
        } else if k.r16(a[0] + 2) as u32 <= n {
            return 0x8000_0005.into();
        }
        let at = k.r32(a[0] + 4);
        k.write(at, &text);
        k.w8(at + n, 0);
        k.w16(a[0], n as u16);
        status::SUCCESS.into()
    }),
    (0x135, "RtlNtStatusToDosError", |_, a| dos_error(a[0]).into()),
    (0x140, "RtlTimeToTimeFields", |k, a| {
        let fields = fields_of(k.r64(a[0]));
        fields.iter().enumerate().for_each(|(i, &f)| k.w16(a[1] + 2 * i as u32, f));
        Out::Nothing
    }),
    (0x13F, "RtlTimeFieldsToTime", |k, a| {
        let fields = std::array::from_fn(|i| k.r16(a[0] + 2 * i as u32));
        let time = time_of(fields);
        k.w64(a[1], time.unwrap_or(0));
        time.is_some().into()
    }),
];

/// (counted text from the pool)
fn free(k: &mut Kernel, a: &Args) -> Out {
    let at = k.r32(a[0] + 4);
    k.free(at);
    k.words(a[0], &[0, 0]);
    Out::Nothing
}

/// Add to a counted text, and end it with a 0 if there is room for that too.
fn append_wide(k: &mut Kernel, to: u32, more: &[u8]) -> Out {
    let (len, room, at) = (k.r16(to) as usize, k.r16(to + 2) as usize, k.r32(to + 4));
    let end = len + more.len();
    if end > room {
        return status::BUFFER_TOO_SMALL.into();
    }
    k.write(at + len as u32, more);
    k.w16(to, end as u16);
    if end + 2 <= room {
        k.w16(at + end as u32, 0);
    }
    status::SUCCESS.into()
}

/// How far apart the first characters are that differ, or else the lengths.
fn compare<T: Copy + PartialEq + Into<i32>>(x: &[T], y: &[T]) -> u32 {
    let differ = x.iter().zip(y).find(|(x, y)| x != y).map(|(&x, &y)| x.into() - y.into());
    differ.unwrap_or(x.len() as i32 - y.len() as i32) as u32
}

fn bytes_of(wide: &[u16]) -> Vec<u8> {
    wide.iter().flat_map(|c| c.to_be_bytes()).collect()
}

/// (text, its size, whether it is wide). Half a character counts as one
/// (observed).
fn characters(k: &mut Kernel, a: &Args) -> Vec<u16> {
    if a[2] == 0 {
        return k.bytes(a[0], a[1] as usize).into_iter().map(u16::from).collect();
    }
    (0..a[1].div_ceil(2)).map(|i| k.r16(a[0] + 2 * i)).collect()
}

/// The halves of a pair are written one by one, which Unicode does not allow
/// (observed).
fn utf8(c: u16) -> Vec<u8> {
    let part = |shift: u32| 0x80 | (c >> shift) as u8 & 0x3F;
    match c {
        0..0x80 => vec![c as u8],
        0x80..0x800 => vec![0xC0 | (c >> 6) as u8, part(0)],
        _ => vec![0xE0 | (c >> 12) as u8, part(6), part(0)],
    }
}

/// The arguments of a call that takes any number of them, 8 bytes each.
struct List<'a> {
    registers: &'a [u64],
    at: u32,
}

impl<'a> List<'a> {
    /// Those after the first `n`: in registers, and then on the stack.
    fn after(a: &'a Args, n: usize) -> Self {
        List { registers: &a.long[n..], at: 0 }
    }

    /// Those a program has put in memory.
    fn at(at: u32) -> Self {
        List { registers: &[], at }
    }

    fn next(&mut self, k: &mut Kernel) -> u64 {
        if let Some((first, rest)) = self.registers.split_first() {
            self.registers = rest;
            return *first;
        }
        if self.at == 0 {
            self.at = k.machine.cpu().gpr[1] as u32 + 0x50;
        }
        self.at += 8;
        k.r64(self.at - 8)
    }
}

fn format(k: &mut Kernel, pattern: u32, list: &mut List) -> Vec<u8> {
    let pattern: Vec<u16> = k.text(pattern).into_iter().map(u16::from).collect();
    format_units(k, &pattern, list, false).into_iter().map(|c| c as u8).collect()
}

fn format_wide(k: &mut Kernel, pattern: u32, list: &mut List) -> Vec<u16> {
    let pattern = k.wide(pattern);
    format_units(k, &pattern, list, true)
}

/// What `printf` makes of a pattern. `wide` says what %s and %c mean.
fn format_units(k: &mut Kernel, pattern: &[u16], list: &mut List, wide: bool) -> Vec<u16> {
    /// A text or number may not be padded to more than this.
    const WIDEST: usize = 0x1000;
    let units = |s: String| s.encode_utf16().collect::<Vec<u16>>();
    let mut out = Vec::new();
    let mut rest = pattern.iter().map(|&c| char::from_u32(c as u32).unwrap_or('?')).peekable();
    while let Some(c) = rest.next() {
        if c != '%' {
            out.push(c as u16);
            continue;
        }
        let mut flags = String::new();
        while let Some(c) = rest.next_if(|c| "-+ #0".contains(*c)) {
            flags.push(c);
        }
        let mut number = |k: &mut Kernel, list: &mut List| {
            if rest.next_if_eq(&'*').is_some() {
                return Some(list.next(k) as i32);
            }
            let mut n = None;
            while let Some(d) = rest.peek().and_then(|c| c.to_digit(10)) {
                n = Some(n.unwrap_or(0i32).saturating_mul(10).saturating_add(d as i32));
                rest.next();
            }
            n
        };
        let mut width = number(k, list).unwrap_or(0);
        if width < 0 {
            flags.push('-');
            width = -width;
        }
        let mut precision = None;
        if rest.next_if_eq(&'.').is_some() {
            let mut number = |k: &mut Kernel, list: &mut List| {
                if rest.next_if_eq(&'*').is_some() {
                    return list.next(k) as i32;
                }
                let mut n = 0i32;
                while let Some(d) = rest.peek().and_then(|c| c.to_digit(10)) {
                    n = n.saturating_mul(10).saturating_add(d as i32);
                    rest.next();
                }
                n
            };
            precision = usize::try_from(number(k, list)).ok().map(|n| n.min(WIDEST));
        }
        let mut size = String::new();
        while let Some(c) = rest.next_if(|c| "hlLwqzI".contains(*c)) {
            size.push(c);
            if c == 'I' {
                for want in ['6', '4', '3', '2'] {
                    rest.next_if_eq(&want).inspect(|&d| size.push(d));
                }
            }
        }
        let long = size.contains("ll") || size.contains("I64") || size.contains('q');
        let Some(kind) = rest.next() else { break };
        let (sign, digits): (&str, Vec<u16>) = match kind {
            '%' => ("", vec!['%' as u16]),
            'c' | 'C' => ("", vec![list.next(k) as u16]),
            's' | 'S' => {
                let at = list.next(k) as u32;
                let is_wide = if size.contains('h') {
                    false
                } else if size.contains(['l', 'w']) {
                    true
                } else {
                    wide == (kind == 's')
                };
                let most = precision.unwrap_or(usize::MAX);
                let mut text = match (at, is_wide) {
                    (0, _) => units("(null)".into()),
                    (_, true) => limited(most, |i| k.r16(at + 2 * i)),
                    (_, false) => limited(most, |i| k.r8(at + i) as u16),
                };
                text.truncate(most);
                ("", text)
            }
            'Z' => {
                let at = list.next(k) as u32;
                ("", k.counted(at).into_iter().map(u16::from).collect())
            }
            'd' | 'i' => {
                let v = list.next(k);
                let v = if long { v as i64 } else { v as i32 as i64 };
                let sign = if v < 0 {
                    "-"
                } else if flags.contains('+') {
                    "+"
                } else if flags.contains(' ') {
                    " "
                } else {
                    ""
                };
                (sign, units(format!("{:0>1$}", v.unsigned_abs(), precision.unwrap_or(1))))
            }
            'u' | 'x' | 'X' | 'o' | 'p' => {
                let v = list.next(k);
                let v = if long { v } else { v as u32 as u64 };
                let least = precision.unwrap_or(if kind == 'p' { 8 } else { 1 });
                let prefix = match kind {
                    'x' if flags.contains('#') && v != 0 => "0x",
                    'X' if flags.contains('#') && v != 0 => "0X",
                    _ => "",
                };
                let text = match kind {
                    'u' => format!("{v:0>least$}"),
                    'o' => format!("{v:0>least$o}"),
                    'x' => format!("{v:0>least$x}"),
                    _ => format!("{v:0>least$X}"),
                };
                (prefix, units(text))
            }
            'f' | 'F' | 'e' | 'E' | 'g' | 'G' => {
                let v = f64::from_bits(list.next(k));
                let n = precision.unwrap_or(6);
                let sign = if v.is_sign_negative() {
                    "-"
                } else if flags.contains('+') {
                    "+"
                } else {
                    ""
                };
                (sign, units(real(v.abs(), kind, n, flags.contains('#'))))
            }
            c => ("", vec!['%' as u16, c as u16]),
        };
        let fill = (width as usize).min(WIDEST).saturating_sub(sign.len() + digits.len());
        let zeros = flags.contains('0') && !flags.contains('-') && !(precision.is_some() && "diuxXop".contains(kind));
        let spaces = std::iter::repeat_n(' ' as u16, fill);
        match (flags.contains('-'), zeros) {
            (true, _) => out.extend(units(sign.into()).into_iter().chain(digits).chain(spaces)),
            (false, true) => {
                out.extend(units(sign.into()).into_iter().chain(std::iter::repeat_n('0' as u16, fill)).chain(digits));
            }
            (false, false) => out.extend(spaces.chain(units(sign.into())).chain(digits)),
        }
    }
    out
}

/// Characters up to a 0, at most `most`.
fn limited(most: usize, mut at: impl FnMut(u32) -> u16) -> Vec<u16> {
    (0..most.min(0x1_0000) as u32).map(&mut at).take_while(|&c| c != 0).collect()
}

/// A number that is not negative, as %f, %e or %g write it.
fn real(v: f64, kind: char, n: usize, all_digits: bool) -> String {
    let science = |v: f64, n: usize, e: char| {
        let text = format!("{v:.n$e}");
        let (digits, power) = text.split_once('e').unwrap_or((&text, "0"));
        let power: i32 = power.parse().unwrap_or(0);
        format!("{digits}{e}{}{:03}", if power < 0 { '-' } else { '+' }, power.abs())
    };
    if !v.is_finite() {
        return if v.is_nan() { "1.#QNAN" } else { "1.#INF" }.into();
    }
    match kind {
        'f' | 'F' => format!("{v:.n$}"),
        'e' | 'E' => science(v, n, kind),
        _ => {
            let n = n.max(1);
            let power = if v == 0.0 { 0 } else { v.log10().floor() as i32 };
            let small = power < -4 || power >= n as i32;
            let text = if small {
                science(v, n - 1, if kind == 'g' { 'e' } else { 'E' })
            } else {
                format!("{v:.*}", (n as i32 - 1 - power).max(0) as usize)
            };
            if small || all_digits || !text.contains('.') { text } else { text.trim_end_matches('0').trim_end_matches('.').into() }
        }
    }
}

/// Write text as `_snprintf` does: its length, or -1 if there is no room. The
/// 0 at the end is left out if only that does not fit.
fn put(k: &mut Kernel, at: u32, room: u32, text: &[u8]) -> Out {
    let n = text.len().min(room as usize);
    k.write(at, &text[..n]);
    if (n as u32) < room {
        k.w8(at + n as u32, 0);
    }
    if n < text.len() { u32::MAX } else { n as u32 }.into()
}

fn put_wide(k: &mut Kernel, at: u32, room: u32, text: &[u16]) -> Out {
    let n = text.len().min(room as usize);
    let bytes: Vec<u8> = text[..n].iter().flat_map(|c| c.to_be_bytes()).collect();
    k.write(at, &bytes);
    if (n as u32) < room {
        k.w16(at + 2 * n as u32, 0);
    }
    if n < text.len() { u32::MAX } else { n as u32 }.into()
}

/// A letter in upper case, if that is one character too and has only this
/// letter: µ stays as it is, and so do others. ς is an exception (observed).
fn upper(c: u16) -> u16 {
    const LAST_SIGMA: u16 = 0x3C2;
    let to = raised(c);
    if lowered(to) == c || c == LAST_SIGMA { to } else { c }
}

fn lower(c: u16) -> u16 {
    let to = lowered(c);
    if raised(to) == c { to } else { c }
}

fn raised(c: u16) -> u16 {
    char::from_u32(c as u32).and_then(|c| only(c.to_uppercase())).unwrap_or(c)
}

fn lowered(c: u16) -> u16 {
    char::from_u32(c as u32).and_then(|c| only(c.to_lowercase())).unwrap_or(c)
}

/// The character, if it is one and fits.
fn only(mut chars: impl Iterator<Item = char>) -> Option<u16> {
    let c = chars.next()?;
    if chars.next().is_some() { None } else { u16::try_from(c as u32).ok() }
}

fn narrow(wide: &[u8]) -> Vec<u8> {
    wide.as_chunks::<2>().0.iter().map(|c| if c[0] == 0 { c[1] } else { b'?' }).collect()
}

/// Win32 error numbers, as Microsoft documents them and a console gives them.
fn dos_error(result: u32) -> u32 {
    const NO_MAPPING: u32 = 317;
    if result >> 16 == 0x8007 || result >> 16 == 0xC007 {
        return result & 0xFFFF;
    }
    match result {
        status::SUCCESS => 0,
        status::PENDING => 997,
        status::NO_MORE_FILES => 18,
        status::NO_MORE_ENTRIES => 259,
        status::UNSUCCESSFUL => 31,
        status::NOT_IMPLEMENTED | status::INVALID_DEVICE_REQUEST => 1,
        status::INVALID_HANDLE | status::OBJECT_TYPE_MISMATCH => 6,
        status::INVALID_PARAMETER => 87,
        status::NO_SUCH_DEVICE | status::NO_SUCH_FILE | status::OBJECT_NAME_NOT_FOUND => 2,
        status::END_OF_FILE => 38,
        status::WRONG_VOLUME => 34,
        status::NO_MEDIA | status::DEVICE_NOT_READY | status::NOT_MOUNTED => 21,
        status::UNRECOGNIZED_MEDIA => 1785,
        status::NO_MEMORY => 8,
        status::CONFLICTING_ADDRESSES | status::NOT_AT_BASE => 487,
        status::ACCESS_DENIED | status::DELETE_PENDING | status::FILE_IS_A_DIRECTORY | status::CANNOT_DELETE => 5,
        status::BUFFER_TOO_SMALL => 122,
        status::DISK_CORRUPT => 1393,
        status::OBJECT_NAME_INVALID => 123,
        status::OBJECT_PATH_NOT_FOUND => 3,
        status::SHARING_VIOLATION => 32,
        status::INVALID_IMAGE_FORMAT => 193,
        status::DISK_FULL => 112,
        status::DEVICE_DATA_ERROR => 23,
        status::WRITE_PROTECTED => 19,
        status::NOT_SAME_DEVICE => 17,
        status::DIRECTORY_NOT_EMPTY => 145,
        status::NOT_A_DIRECTORY => 267,
        status::ENTRYPOINT_NOT_FOUND => 127,
        status::UNRECOGNIZED_VOLUME => 1005,
        status::NOT_CHECKED => 1381,
        status::OBJECT_NAME_COLLISION => 183,
        status::MUTANT_NOT_OWNED => 288,
        status::SEMAPHORE_LIMIT_EXCEEDED => 298,
        status::DEVICE_NOT_CONNECTED => 1167,
        status::DEVICE_REMOVED => 1617,
        status::DLL_NOT_FOUND => 126,
        status::ORDINAL_NOT_FOUND => 182,
        status::NOT_FOUND => 1168,
        // Only programs give these: more data, a wrong length, no access to
        // memory, not enough resources, no answer in time, not supported,
        // canceled, and a device that failed.
        0x8000_0005 => 234,
        0xC000_0004 => 24,
        0xC000_0005 => 998,
        0xC000_009A => 1450,
        0xC000_00B5 => 121,
        0xC000_00BB => 50,
        0xC000_0120 => 995,
        0xC000_0185 => 1117,
        _ => NO_MAPPING,
    }
}

/// Year, month, day, hour, minute, second, millisecond and day of the week.
fn fields_of(time: u64) -> [u16; 8] {
    let (days, left) = ((time / DAY) as i64, time % DAY);
    // Days to a date, with years that begin in March (Howard Hinnant,
    // "chrono-Compatible Low-Level Date Algorithms").
    let z = days - DAYS_TO_1970 + 719_468;
    let era = z.div_euclid(146_097);
    let day = z.rem_euclid(146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let in_year = day - (365 * year + year / 4 - year / 100);
    let m = (5 * in_year + 2) / 153;
    let month = if m < 10 { m + 3 } else { m - 9 };
    let year = year + era * 400 + (month <= 2) as i64;
    let ms = left / 10_000;
    [
        year as u16,
        month as u16,
        (in_year - (153 * m + 2) / 5 + 1) as u16,
        (ms / 3_600_000) as u16,
        (ms / 60_000 % 60) as u16,
        (ms / 1000 % 60) as u16,
        (ms % 1000) as u16,
        // The first of January 1601 was a Monday.
        ((days + 1) % 7) as u16,
    ]
}

fn time_of(f: [u16; 8]) -> Option<u64> {
    let [year, month, day, hour, minute, second, ms, _] = f.map(|f| f as i64);
    let fits = (1601..=30827).contains(&year) && (1..=12).contains(&month) && hour < 24 && minute < 60 && second < 60 && ms < 1000;
    if !fits {
        return None;
    }
    let y = year - (month <= 2) as i64;
    let era = y.div_euclid(400);
    let in_era = y.rem_euclid(400);
    let in_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let days = era * 146_097 + in_era * 365 + in_era / 4 - in_era / 100 + in_year - 719_468 + DAYS_TO_1970;
    let time = days as u64 * DAY + (((hour * 60 + minute) * 60 + second) * 1000 + ms) as u64 * 10_000;
    // A day the month does not have comes back as another.
    (fields_of(time)[..3] == f[..3]).then_some(time)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        assert_eq!(fields_of(0), [1601, 1, 1, 0, 0, 0, 0, 1]);
        let leap = [2024, 2, 29, 23, 59, 58, 123, 4];
        assert_eq!(fields_of(time_of(leap).unwrap()), leap);
        assert_eq!(time_of([1970, 1, 1, 0, 0, 0, 0, 0]), Some(116_444_736_000_000_000));
        assert_eq!(time_of([2023, 2, 29, 0, 0, 0, 0, 0]), None);
        assert_eq!(time_of([2023, 13, 1, 0, 0, 0, 0, 0]), None);
    }

    #[test]
    fn only_letters_with_a_partner_change_case() {
        let texts = ["aé\u{3c2}я", "AÉ\u{3a3}Я"].map(|t| t.encode_utf16().collect::<Vec<_>>());
        assert_eq!(texts[0].iter().map(|&c| upper(c)).collect::<Vec<_>>(), texts[1]);
        assert_eq!([lower(0xC9), lower(0x42F)], [0xE9, 0x44F]);
        // Micro sign, i without a dot, long s, and the signs for kelvin and ohm.
        assert_eq!([0xB5, 0x131, 0x17F].map(upper), [0xB5, 0x131, 0x17F]);
        assert_eq!([0x212A, 0x2126].map(lower), [0x212A, 0x2126]);
    }

    #[test]
    fn real_numbers() {
        assert_eq!(real(1.5, 'f', 2, false), "1.50");
        assert_eq!(real(12345.678, 'e', 3, false), "1.235e+004");
        assert_eq!(real(0.0001, 'g', 6, false), "0.0001");
        assert_eq!(real(100.0, 'g', 6, false), "100");
    }
}
