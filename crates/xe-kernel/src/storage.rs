//! What drives and packages have in common: places that keep bytes, and dates
//! as FAT has them.

use xe_machine::disk_image::{DiskImage, SECTOR};

use crate::kernel::status;

/// A result, or the status that tells what is wrong.
pub type Res<T> = Result<T, u32>;

/// A name as programs have it: one byte for each letter.
pub fn name_bytes(name: &str) -> Vec<u8> {
    name.chars().map(|c| u8::try_from(c).unwrap_or(b'?')).collect()
}

/// Something that keeps bytes: a drive or a file.
pub trait Storage {
    fn read(&mut self, at: u64, bytes: usize) -> Res<Vec<u8>>;
    fn write(&mut self, at: u64, data: &[u8]) -> Res<()>;
}

/// Any bytes of a drive, which itself only knows whole sectors.
impl Storage for DiskImage {
    fn read(&mut self, at: u64, bytes: usize) -> Res<Vec<u8>> {
        let skip = at as usize % SECTOR;
        let mut data = vec![0; (skip + bytes).next_multiple_of(SECTOR)];
        DiskImage::read(self, at / SECTOR as u64, &mut data).map_err(|_| status::DEVICE_DATA_ERROR)?;
        data.drain(..skip);
        data.truncate(bytes);
        Ok(data)
    }

    fn write(&mut self, at: u64, data: &[u8]) -> Res<()> {
        let failed = |_| status::DEVICE_DATA_ERROR;
        let skip = at as usize % SECTOR;
        if skip == 0 && data.len().is_multiple_of(SECTOR) {
            return DiskImage::write(self, at / SECTOR as u64, data).map_err(failed);
        }
        let first = at - skip as u64;
        let mut whole = Storage::read(self, first, (skip + data.len()).next_multiple_of(SECTOR))?;
        whole[skip..skip + data.len()].copy_from_slice(data);
        DiskImage::write(self, first / SECTOR as u64, &whole).map_err(failed)
    }
}

/// Parts of a drive, {start, bytes}, as if they were in a row.
pub struct Row<'a> {
    pub disk: &'a mut DiskImage,
    pub parts: &'a [(u64, u64)],
}

impl Row<'_> {
    /// Do something with each part that some bytes are in: with its place on
    /// the drive, and its number of bytes.
    fn each(&mut self, mut at: u64, mut bytes: usize, mut act: impl FnMut(&mut DiskImage, u64, usize) -> Res<()>) -> Res<()> {
        for &(start, size) in self.parts {
            if at >= size {
                at -= size;
                continue;
            }
            let now = (size - at).min(bytes as u64) as usize;
            if now > 0 {
                act(self.disk, start + at, now)?;
            }
            (at, bytes) = (0, bytes - now);
        }
        if bytes > 0 { Err(status::DEVICE_DATA_ERROR) } else { Ok(()) }
    }
}

impl Storage for Row<'_> {
    fn read(&mut self, at: u64, bytes: usize) -> Res<Vec<u8>> {
        let mut data = Vec::with_capacity(bytes);
        self.each(at, bytes, |disk, at, n| {
            data.extend(Storage::read(disk, at, n)?);
            Ok(())
        })?;
        Ok(data)
    }

    fn write(&mut self, at: u64, mut data: &[u8]) -> Res<()> {
        self.each(at, data.len(), |disk, at, n| {
            let (now, rest) = data.split_at(n);
            data = rest;
            Storage::write(disk, at, now)
        })
    }
}

/// Units of 100 ns in a day, and days from 1601 to 1980-01-01.
const DAY: u64 = 86_400 * 10_000_000;
const FROM_1601: u64 = 584_694;

/// A date as FAT keeps them (years from 1980, seconds in twos), in units of
/// 100 ns since 1601.
pub fn date(v: u32) -> u64 {
    let part = |low: u32, bits: u32| (v >> low & ((1 << bits) - 1)) as u64;
    let (year, month, day) = (1980 + part(25, 7), part(21, 4).clamp(1, 12), part(16, 5).max(1));
    // Counted from March, the leap day is the last of a year.
    let (y, m) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * m + 2) / 5 + day - 1;
    let seconds = part(11, 5) * 3600 + part(5, 6) * 60 + part(0, 5) * 2;
    (days - FROM_1601) * DAY + seconds * 10_000_000
}

/// The reverse. A date that FAT has no room for becomes the first it has.
pub fn fat_date(time: u64) -> u32 {
    const FIRST: u32 = 1 << 21 | 1 << 16;
    const DAYS_IN_400_YEARS: u64 = 146_097;
    let days = time / DAY + FROM_1601;
    let day = days % DAYS_IN_400_YEARS;
    let y = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * y + y / 4 - y / 100);
    let m = (5 * day + 2) / 153;
    let day = day - (153 * m + 2) / 5 + 1;
    let (month, year) = if m < 10 { (m + 3, y) } else { (m - 9, y + 1) };
    let year = year + days / DAYS_IN_400_YEARS * 400;
    if !(1980..2108).contains(&year) {
        return FIRST;
    }
    let seconds = time / 10_000_000 % 86_400;
    let date = (year - 1980) << 9 | month << 5 | day;
    let time = ((seconds / 3600) << 11) | ((seconds / 60 % 60) << 5) | (seconds % 60 / 2);
    (date << 16 | time) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_counted_from_1601() {
        // 1970-01-01 is not possible; 2000-03-01 12:34:56 and 1980-01-01 are.
        let some = 20 << 25 | 3 << 21 | 1 << 16 | 12 << 11 | 34 << 5 | 28;
        assert_eq!(date(some), (951_914_096 + 11_644_473_600) * 10_000_000);
        assert_eq!(date(1 << 21 | 1 << 16), (315_532_800 + 11_644_473_600) * 10_000_000);
        assert_eq!(fat_date(0), 1 << 21 | 1 << 16);
    }

    #[test]
    fn every_day_comes_back_the_same() {
        let mut time = date(1 << 21 | 1 << 16);
        while time < date(0xFF9F_0000) {
            assert_eq!(date(fat_date(time)), time);
            time += DAY;
        }
    }
}
