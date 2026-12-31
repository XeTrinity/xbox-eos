//! The time zones that the dashboard offers, and which of them is this computer's.

/// A name of up to four letters.
type Name = &'static str;
/// When the clocks change: month, which week of it (5 is the last), day of the
/// week from Sunday, and hour.
type Date = [u8; 4];

pub struct Zone {
    pub city: &'static str,
    /// Ahead of Greenwich.
    pub minutes: i32,
    standard: Name,
    /// With when it begins and ends. It is always an hour.
    daylight: Option<(Name, Date, Date)>,
}

type Row = (&'static str, i32, Name, Option<(Name, Date, Date)>);

/// All of dashboard 17559 in its order. Each was chosen there, and this is what it
/// kept. It does not know that some have changed their clocks since.
#[rustfmt::skip]
const ROWS: [Row; 82] = [
    ("Tokelau", -720, "IDLW", None),
    ("Samoa", -660, "NT", None),
    ("Hawaii", -600, "HST", None),
    ("Alaska", -540, "YST", Some(("YDT", [3, 2, 0, 2], [11, 1, 0, 2]))),
    ("Pacific (U.S. & Canada)", -480, "PST", Some(("PDT", [3, 2, 0, 2], [11, 1, 0, 2]))),
    ("Baja California", -480, "PSTM", Some(("PDTM", [4, 1, 0, 2], [10, 5, 0, 2]))),
    ("Arizona", -420, "AMST", None),
    ("Mountain (U.S. & Canada)", -420, "MST", Some(("MDT", [3, 2, 0, 2], [11, 1, 0, 2]))),
    ("Chihuahua", -420, "MSTM", Some(("MDTM", [4, 1, 0, 2], [10, 5, 0, 2]))),
    ("Central America", -360, "CAST", None),
    ("Central (U.S. & Canada)", -360, "CST", Some(("CDT", [3, 2, 0, 2], [11, 1, 0, 2]))),
    ("Mexico City", -360, "MST", Some(("MDT", [4, 1, 0, 2], [10, 5, 0, 2]))),
    ("Saskatchewan", -360, "CCST", None),
    ("Eastern (U.S. & Canada)", -300, "EST", Some(("EDT", [3, 2, 0, 2], [11, 1, 0, 2]))),
    ("Bogota", -300, "SPST", None),
    ("Caracas", -270, "SWST", None),
    ("Atlantic (U.S. & Canada)", -240, "AST", Some(("ADT", [3, 2, 0, 2], [11, 1, 0, 2]))),
    ("Santiago", -240, "PSST", Some(("PSDT", [10, 2, 6, 0], [3, 2, 6, 0]))),
    ("Newfoundland", -210, "NST", Some(("NDT", [3, 2, 0, 2], [11, 1, 0, 2]))),
    ("Brasilia", -180, "ESST", Some(("ESDT", [10, 3, 6, 0], [2, 2, 6, 0]))),
    ("Buenos Aires", -180, "SEST", Some(("SEDT", [10, 3, 6, 0], [3, 2, 6, 0]))),
    ("Greenland", -180, "GST", Some(("GDT", [4, 1, 0, 2], [10, 5, 0, 2]))),
    ("Mid-Atlantic", -120, "MAST", Some(("MADT", [3, 5, 0, 2], [9, 5, 0, 2]))),
    ("Azores", -60, "AST", Some(("ADT", [3, 5, 0, 2], [10, 5, 0, 3]))),
    ("Cape Verde Is.", -60, "WAT", None),
    ("Casablanca", 0, "GST", None),
    ("London", 0, "GMT", Some(("BST", [3, 5, 0, 1], [10, 5, 0, 2]))),
    ("Berlin", 60, "WEST", Some(("WEDT", [3, 5, 0, 2], [10, 5, 0, 3]))),
    ("Belgrade", 60, "CEST", Some(("CEDT", [3, 5, 0, 2], [10, 5, 0, 3]))),
    ("Paris, Madrid", 60, "RST", Some(("RDT", [3, 5, 0, 2], [10, 5, 0, 3]))),
    ("Sarajevo", 60, "SCST", Some(("SCDT", [3, 5, 0, 2], [10, 5, 0, 3]))),
    ("W. Central Africa", 60, "WAST", None),
    ("Athens", 120, "GTST", Some(("GTDT", [3, 5, 0, 2], [10, 5, 0, 3]))),
    ("Bucharest", 120, "EEST", Some(("EEDT", [3, 5, 0, 0], [9, 5, 0, 1]))),
    ("Cairo", 120, "EST", Some(("EDT", [5, 1, 5, 2], [9, 5, 3, 2]))),
    ("Pretoria", 120, "SAST", None),
    ("Helsinki", 120, "FLST", Some(("FLDT", [3, 5, 0, 3], [10, 5, 0, 4]))),
    ("Kaliningrad", 120, "USZ1", None),
    ("Jerusalem", 120, "JST", Some(("JDT", [3, 5, 5, 2], [9, 5, 0, 2]))),
    ("Baghdad", 180, "AST", Some(("ADT", [4, 1, 0, 3], [10, 1, 0, 4]))),
    ("Kuwait", 180, "AST", None),
    ("Nairobi", 180, "EAST", None),
    ("Moscow", 180, "MSK", None),
    ("Tehran", 210, "IST", Some(("IDT", [3, 3, 6, 0], [9, 3, 1, 0]))),
    ("Abu Dhabi", 240, "AST", None),
    ("Baku", 240, "CST", Some(("CDT", [3, 5, 0, 2], [10, 5, 0, 3]))),
    ("Samara", 240, "SAMT", None),
    ("Kabul", 270, "AST", None),
    ("Islamabad", 300, "WAST", None),
    ("Ekaterinburg", 300, "EKST", None),
    ("New Delhi", 330, "IST", None),
    ("Kathmandu", 345, "NST", None),
    ("Almaty", 360, "NCST", Some(("NCDT", [3, 5, 0, 2], [10, 5, 0, 3]))),
    ("Dhaka", 360, "CAST", None),
    ("Sri Lanka", 360, "SRST", None),
    ("Omsk", 360, "OMST", None),
    ("Yangon", 390, "MST", None),
    ("Bangkok", 420, "SAST", None),
    ("Krasnoyarsk", 420, "NAST", None),
    ("Beijing", 480, "CST", None),
    ("Hong Kong SAR", 480, "HKST", None),
    ("Singapore", 480, "MPST", None),
    ("Perth", 480, "AWST", None),
    ("Taipei", 480, "TST", None),
    ("Irkutsk", 480, "NEST", None),
    ("Tokyo", 540, "TST", None),
    ("Seoul", 540, "KST", None),
    ("Yakutsk", 540, "YKST", None),
    ("Adelaide", 570, "ACST", Some(("ACDT", [10, 1, 0, 2], [4, 1, 0, 3]))),
    ("Darwin", 570, "ACST", None),
    ("Brisbane", 600, "AEST", None),
    ("Sydney", 600, "AEST", Some(("AEDT", [10, 1, 0, 2], [4, 1, 0, 3]))),
    ("Hobart", 600, "TST", Some(("TDT", [10, 1, 0, 2], [4, 1, 0, 3]))),
    ("Vladivostok", 600, "VST", None),
    ("Srednekolymsk", 660, "SRET", None),
    ("Solomon Islands", 660, "CPST", None),
    ("Kamchatka", 720, "PETT", None),
    ("Magadan", 720, "MGST", None),
    ("Auckland", 720, "NZST", Some(("NZDT", [9, 5, 0, 2], [4, 1, 0, 3]))),
    ("Fiji Islands", 720, "FST", None),
    ("Nuku'alofa", 780, "TST", None),
    ("Kiribati", 840, "KST", None),
];

pub fn all() -> impl Iterator<Item = Zone> {
    ROWS.into_iter().map(|(city, minutes, standard, daylight)| Zone { city, minutes, standard, daylight })
}

impl Zone {
    /// The settings 1 to 7 of a user: minutes to add for Greenwich's time, the two
    /// names, when standard time and daylight saving begin, and minutes to add to
    /// the first number in each.
    pub fn settings(&self) -> [u32; 7] {
        let name = |n: Name| {
            let mut letters = [0; 4];
            letters[..n.len()].copy_from_slice(n.as_bytes());
            u32::from_be_bytes(letters)
        };
        let (daylight, from, to) = self.daylight.unwrap_or(("", [0; 4], [0; 4]));
        let more = if self.daylight.is_some() { -60 } else { 0 };
        let dates = [to, from].map(u32::from_be_bytes);
        [-self.minutes as u32, name(self.standard), name(daylight), dates[0], dates[1], 0, more as u32]
    }

    /// As the dashboard calls it.
    pub fn name(&self) -> String {
        let (sign, minutes) = (if self.minutes < 0 { '-' } else { '+' }, self.minutes.abs());
        let part = if minutes % 60 == 0 { String::new() } else { format!(":{:02}", minutes % 60) };
        format!("GMT{sign}{:02}{part} {}", minutes / 60, self.city)
    }
}

/// How a computer's clock goes.
#[derive(Debug, PartialEq)]
struct Clock {
    minutes: i32,
    /// When daylight saving begins and ends.
    daylight: Option<[Date; 2]>,
}

/// A zone in which the time is always the same as here, which need not be the one
/// with the nearest city, and whether the clocks change there. None if there is
/// none.
pub fn local() -> Option<(Zone, bool)> {
    find(&clock()?)
}

fn find(clock: &Clock) -> Option<(Zone, bool)> {
    let here = || all().filter(|z| z.minutes == clock.minutes);
    let same = here().find(|z| z.daylight.map(|(_, from, to)| [from, to]) == clock.daylight);
    // A place may have given daylight saving up. The console can do without, too.
    let without = || here().next().filter(|_| clock.daylight.is_none());
    same.map(|z| (z, true)).or_else(|| without().map(|z| (z, false)))
}

#[cfg(windows)]
fn clock() -> Option<Clock> {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_ID_INVALID, TIME_ZONE_INFORMATION};
    let mut zone = TIME_ZONE_INFORMATION::default();
    // SAFETY: the call writes to `zone` and keeps nothing.
    if unsafe { GetTimeZoneInformation(&mut zone) } == TIME_ZONE_ID_INVALID {
        return None;
    }
    // Without a year, the day is a week.
    let date = |d: SYSTEMTIME| (d.wYear == 0).then_some([d.wMonth as u8, d.wDay as u8, d.wDayOfWeek as u8, d.wHour as u8]);
    let changes = zone.StandardDate.wMonth != 0 && zone.DaylightBias != zone.StandardBias;
    if changes && zone.DaylightBias - zone.StandardBias != -60 {
        return None;
    }
    let daylight = if changes { Some([date(zone.DaylightDate)?, date(zone.StandardDate)?]) } else { None };
    Some(Clock { minutes: -(zone.Bias + zone.StandardBias), daylight })
}

#[cfg(unix)]
fn clock() -> Option<Clock> {
    // The last line of such a file has the rule that goes on (RFC 9636).
    let file = std::fs::read("/etc/localtime").ok()?;
    let line = file.strip_suffix(b"\n")?.rsplit(|&b| b == b'\n').next()?;
    rule(std::str::from_utf8(line).ok()?)
}

/// Read a rule as POSIX has them: `CST6CDT,M3.2.0,M11.1.0`.
#[cfg(any(unix, test))]
fn rule(text: &str) -> Option<Clock> {
    fn name(s: &str) -> Option<&str> {
        match s.strip_prefix('<') {
            Some(s) => s.split_once('>').map(|(_, rest)| rest),
            None => Some(s.trim_start_matches(|c: char| c.is_ascii_alphabetic())).filter(|rest| rest.len() < s.len()),
        }
    }
    /// Minutes to add for Greenwich's time, and what comes after them.
    fn offset(s: &str) -> Option<(i32, &str)> {
        let (number, rest) = s.split_at(s.find(|c: char| !(c.is_ascii_digit() || "+-:".contains(c))).unwrap_or(s.len()));
        let (sign, number) = number.strip_prefix('-').map_or((1, number.trim_start_matches('+')), |n| (-1, n));
        let (hours, minutes) = number.split_once(':').unwrap_or((number, "0"));
        Some((sign * (hours.parse::<i32>().ok()? * 60 + minutes.parse::<i32>().ok()?), rest))
    }
    fn date(s: &str) -> Option<Date> {
        let (day, hour) = s.strip_prefix('M')?.split_once('/').unwrap_or((s.strip_prefix('M')?, "2"));
        let mut parts = day.split('.').map(|p| p.parse().ok());
        let hour = hour.parse().ok().filter(|h| *h < 24)?;
        Some([parts.next()??, parts.next()??, parts.next()??, hour])
    }
    let (behind, rest) = offset(name(text)?)?;
    if rest.is_empty() {
        return Some(Clock { minutes: -behind, daylight: None });
    }
    let (names, dates) = name(rest)?.split_once(',')?;
    let less = if names.is_empty() { behind - 60 } else { offset(names)?.0 };
    let (from, to) = dates.split_once(',')?;
    let (from, to) = (date(from)?, date(to)?);
    match less - behind {
        -60 => Some(Clock { minutes: -behind, daylight: Some([from, to]) }),
        // Ireland's law has it the other way round: winter is the exception.
        60 => Some(Clock { minutes: -less, daylight: Some([to, from]) }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(city: &str) -> Zone {
        all().find(|z| z.city == city).unwrap()
    }

    #[test]
    fn zones_are_kept_as_the_dashboard_keeps_them() {
        assert_eq!(named("London").settings(), [0, 0x474D_5400, 0x4253_5400, 0x0A05_0002, 0x0305_0001, 0, 0xFFFF_FFC4]);
        assert_eq!(named("Samoa").settings(), [660, 0x4E54_0000, 0, 0, 0, 0, 0]);
        assert_eq!(
            [named("Newfoundland"), named("Kathmandu"), named("London")].map(|z| z.name()),
            ["GMT-03:30 Newfoundland", "GMT+05:45 Kathmandu", "GMT+00 London"]
        );
        // Or the console's own could not be told from them.
        let mut different: Vec<_> = all().map(|z| z.settings()).collect();
        different.sort();
        different.dedup();
        assert_eq!(different.len(), ROWS.len());
    }

    #[test]
    fn a_computer_gets_a_zone_with_the_same_time_or_none() {
        let city = |r: &str| rule(r).and_then(|c| find(&c)).map(|(z, changes)| (z.city, changes));
        assert_eq!(city("CST6CDT,M3.2.0,M11.1.0"), Some(("Central (U.S. & Canada)", true)));
        assert_eq!(city("GMT0BST,M3.5.0/1,M10.5.0"), Some(("London", true)));
        assert_eq!(city("IST-1GMT0,M10.5.0,M3.5.0/1"), Some(("London", true)), "Dublin, where winter is the exception");
        assert_eq!(city("CET-1CEST,M3.5.0,M10.5.0/3"), Some(("Berlin", true)));
        assert_eq!(city("NZST-12NZDT,M9.5.0,M4.1.0/3"), Some(("Auckland", true)));
        assert_eq!(city("IST-5:30"), Some(("New Delhi", true)));
        assert_eq!(city("<+0545>-5:45"), Some(("Kathmandu", true)));
        assert_eq!(city("<-03>3"), Some(("Brasilia", false)), "without its daylight saving of old");
        // Chile's clocks change on other days today, and Lord Howe's by half an hour.
        assert_eq!(city("<-04>4<-03>,M9.1.6/24,M4.1.6/24"), None);
        assert_eq!(rule("<+1030>-10:30<+11>-11,M10.1.0,M4.1.0"), None);
        for bad in ["", "CST", "6", "CST6CDT", "CST6CDT,M3.2,M11.1.0", "CST6CDT,J60,J300", "<+03"] {
            assert_eq!(rule(bad), None, "{bad}");
        }
    }
}
