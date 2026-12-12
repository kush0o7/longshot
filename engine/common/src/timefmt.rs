//! Tiny UTC date helpers so file rotation needs no date-time dependency.

pub const NS_PER_HOUR: u64 = 3_600_000_000_000;

/// Whole hours since the epoch. Two records are in the same file iff equal.
pub fn hour_bucket(wall_ns: u64) -> u64 {
    wall_ns / NS_PER_HOUR
}

/// Days since 1970-01-01 -> (year, month, day). Howard Hinnant's algorithm.
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `YYYYMMDD_HH` (UTC) for the hour containing `wall_ns`.
pub fn hour_stamp(wall_ns: u64) -> String {
    let secs = wall_ns / 1_000_000_000;
    let days = (secs / 86_400) as i64;
    let hour = (secs % 86_400) / 3_600;
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}{m:02}{d:02}_{hour:02}")
}

/// `2026-12-12 09:02:23Z` (UTC, whole seconds).
pub fn iso_utc(wall_ns: u64) -> String {
    let secs = wall_ns / 1_000_000_000;
    let (y, m, d) = civil_from_days((secs / 86_400) as i64);
    let r = secs % 86_400;
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}Z", r / 3_600, r % 3_600 / 60, r % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn epoch_is_1970() {
        assert_eq!(hour_stamp(0), "19700101_00");
    }

    #[test]
    fn known_instants() {
        // 2000-02-29T13:59:59Z (leap day) = 951_832_799 s
        assert_eq!(hour_stamp(951_832_799 * 1_000_000_000), "20000229_13");
        // 2026-12-12T08:00:00Z = 1_797_062_400 s
        assert_eq!(hour_stamp(1_797_062_400 * 1_000_000_000), "20261212_08");
        // one nanosecond earlier is the previous hour
        assert_eq!(hour_stamp(1_797_062_400 * 1_000_000_000 - 1), "20261212_07");
    }

    #[test]
    fn iso_format() {
        assert_eq!(iso_utc(0), "1970-01-01 00:00:00Z");
        assert_eq!(iso_utc(1_797_062_468_047_000_000), "2026-12-12 08:01:08Z");
    }

    #[test]
    fn year_boundary() {
        // 2026-12-31T23:59:59Z -> 2027-01-01T00:00:00Z
        let nye = 1_798_761_599u64 * 1_000_000_000;
        assert_eq!(hour_stamp(nye), "20261231_23");
        assert_eq!(hour_stamp(nye + 1_000_000_000), "20270101_00");
        assert_ne!(hour_bucket(nye), hour_bucket(nye + 1_000_000_000));
    }
}
