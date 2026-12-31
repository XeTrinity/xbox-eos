//! The settings of the console as a file keeps them, sorted: for each its
//! category, its number and its size, 16 bits each, and its value.

use std::collections::BTreeMap;

/// By category and number.
pub type Settings = BTreeMap<(u16, u16), Vec<u8>>;

/// The settings that a user makes.
pub const USER: u16 = 3;

pub fn write(settings: &Settings) -> Vec<u8> {
    let one = |((category, number), value): (&(u16, u16), &Vec<u8>)| {
        let head = [*category, *number, value.len() as u16].map(u16::to_be_bytes);
        [head.as_flattened(), value].concat()
    };
    settings.iter().flat_map(one).collect()
}

/// What can be read of them, and whether that is all.
pub fn read(mut kept: &[u8]) -> (Settings, bool) {
    let mut settings = Settings::new();
    while let Some((head, rest)) = kept.split_first_chunk::<6>() {
        let [category, number, size] = [0, 2, 4].map(|i| u16::from_be_bytes([head[i], head[i + 1]]));
        let Some((value, rest)) = rest.split_at_checked(size as usize) else { return (settings, false) };
        if settings.last_key_value().is_some_and(|(last, _)| *last >= (category, number)) {
            return (settings, false);
        }
        settings.insert((category, number), value.to_vec());
        kept = rest;
    }
    (settings, kept.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_damaged_is_noticed() {
        let all: Settings = [((3, 9), vec![0, 0, 0, 1]), ((3, 0xE), vec![0x67]), ((7, 2), vec![])].into();
        let kept = write(&all);
        assert_eq!(read(&kept), (all.clone(), true));
        assert_eq!(read(&[]), (Settings::new(), true));

        let without_last = || all.clone().into_iter().take(2).collect::<Settings>();
        assert_eq!(read(&kept[..kept.len() - 1]), (without_last(), false));
        assert_eq!(read(&[&kept[..], &[0; 6]].concat()), (all.clone(), false), "it goes back to 0");
        assert_eq!(read(&[0xFF; 9]), (Settings::new(), false));
    }
}
