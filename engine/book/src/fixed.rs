//! Exact decimal parsing. The venue sends numbers as decimal strings
//! ("0.083", "33343.4"); we turn them into integers without ever touching a
//! float, and we refuse anything we cannot represent exactly (never round).

/// One price unit is 0.0001. Real data shows ticks of 0.01 and 0.001; 0.0001 is
/// the finest tick Polymarket documents, so every legal price is a whole number
/// of units.
pub const PRICE_SCALE: u32 = 10_000;
const PRICE_DIGITS: u32 = 4;

/// One size unit is 0.000001 share. Real book/price_change sizes carry at most
/// 2 decimals, but trade sizes show 6 (the token's own precision), and the
/// largest real size seen is ~3.1e7 shares = 3.1e13 units, far below u64::MAX
/// (1.8e19), so there are about 5 orders of magnitude of headroom.
pub const SIZE_SCALE: u64 = 1_000_000;
const SIZE_DIGITS: u32 = 6;

/// "12.345" -> 12_345_000 when `digits` = 6. Digits beyond `digits` are only
/// accepted if they are zeros ("0.5000000" is exact; "0.1234567" is not).
fn parse_scaled(s: &str, digits: u32) -> Option<u64> {
    let b = s.as_bytes();
    let dot = b.iter().position(|&c| c == b'.');
    let (int_part, frac_part) = match dot {
        Some(i) => (&b[..i], &b[i + 1..]),
        None => (b, &b[..0]),
    };
    if int_part.is_empty() || (dot.is_some() && frac_part.is_empty()) {
        return None;
    }
    let mut value: u64 = 0;
    for &c in int_part {
        if !c.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u64::from(c - b'0'))?;
    }
    let mut taken = 0;
    for &c in frac_part {
        if !c.is_ascii_digit() {
            return None;
        }
        if taken < digits {
            value = value.checked_mul(10)?.checked_add(u64::from(c - b'0'))?;
            taken += 1;
        } else if c != b'0' {
            return None; // would need rounding
        }
    }
    for _ in taken..digits {
        value = value.checked_mul(10)?;
    }
    Some(value)
}

/// A price in 1e-4 units. The value itself is not range-checked here (the book
/// decides what is a legal price for its tick).
pub fn parse_price(s: &str) -> Option<u32> {
    u32::try_from(parse_scaled(s, PRICE_DIGITS)?).ok()
}

/// A size in 1e-6 share units.
pub fn parse_size(s: &str) -> Option<u64> {
    parse_scaled(s, SIZE_DIGITS)
}

/// A tick size in price units: must be 1..=5000 and divide 10_000 exactly,
/// so that the price grid has no remainder.
pub fn parse_tick(s: &str) -> Option<u32> {
    let t = parse_price(s)?;
    valid_tick(t).then_some(t)
}

pub fn valid_tick(t: u32) -> bool {
    (1..=PRICE_SCALE / 2).contains(&t) && PRICE_SCALE.is_multiple_of(t)
}

/// "0.083", "0.80" (at least 2 decimals, trailing zeros trimmed after that).
pub fn format_price(units: u32) -> String {
    let (i, f) = (units / PRICE_SCALE, units % PRICE_SCALE);
    let mut frac = format!("{f:04}");
    while frac.len() > 2 && frac.ends_with('0') {
        frac.pop();
    }
    format!("{i}.{frac}")
}

/// "33343.4", "219.217767", "5" (trailing zeros trimmed).
pub fn format_size(units: u64) -> String {
    let (i, f) = (units / SIZE_SCALE, units % SIZE_SCALE);
    if f == 0 {
        return i.to_string();
    }
    let mut frac = format!("{f:06}");
    while frac.ends_with('0') {
        frac.pop();
    }
    format!("{i}.{frac}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_world_values_parse_exactly() {
        assert_eq!(parse_price("0.083"), Some(830));
        assert_eq!(parse_price("0.08"), Some(800));
        assert_eq!(parse_price("0.999"), Some(9_990));
        assert_eq!(parse_price("0.001"), Some(10));
        assert_eq!(parse_price("1"), Some(10_000));
        assert_eq!(parse_price("0"), Some(0));
        assert_eq!(parse_size("33343.4"), Some(33_343_400_000));
        assert_eq!(parse_size("219.217767"), Some(219_217_767));
        assert_eq!(parse_size("6142041.01"), Some(6_142_041_010_000));
        assert_eq!(parse_size("0"), Some(0));
        assert_eq!(parse_size("31142158.54"), Some(31_142_158_540_000));
    }

    #[test]
    fn trailing_zeros_beyond_the_scale_are_exact_but_other_digits_are_refused() {
        assert_eq!(parse_price("0.50000"), Some(5_000));
        assert_eq!(parse_price("0.00005"), None); // would need rounding
        assert_eq!(parse_size("1.1234567"), None);
        assert_eq!(parse_size("1.1234560"), Some(1_123_456));
    }

    #[test]
    fn malformed_numbers_are_refused() {
        for bad in ["", ".", ".5", "5.", "-1", "+1", "1e-3", "0x10", "1,5", " 1", "1 ", "abc", "1.2.3", "NaN", "∞"] {
            assert_eq!(parse_price(bad), None, "{bad:?}");
            assert_eq!(parse_size(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn overflow_is_refused_not_wrapped() {
        assert_eq!(parse_size("99999999999999999999"), None);
        assert_eq!(parse_price("999999999"), None); // does not fit u32 after scaling
        // u64::MAX = 18446744073709551615, so the last whole-share count that fits is ...709
        assert_eq!(parse_size("18446744073709"), Some(18_446_744_073_709_000_000));
        assert_eq!(parse_size("18446744073710"), None); // *1e6 would overflow u64
    }

    #[test]
    fn ticks_must_divide_the_price_range() {
        assert_eq!(parse_tick("0.01"), Some(100));
        assert_eq!(parse_tick("0.001"), Some(10));
        assert_eq!(parse_tick("0.0001"), Some(1));
        assert_eq!(parse_tick("0.1"), Some(1_000));
        assert_eq!(parse_tick("0.003"), None); // 10_000 % 30 != 0
        assert_eq!(parse_tick("0"), None);
        assert_eq!(parse_tick("1"), None); // a grid with no inner prices
        assert_eq!(parse_tick("0.5"), Some(5_000));
    }

    #[test]
    fn formatting_roundtrips() {
        for p in [10u32, 800, 830, 9_990, 5_000, 1] {
            assert_eq!(parse_price(&format_price(p)), Some(p), "{p}");
        }
        for s in [0u64, 1, 219_217_767, 33_343_400_000, 5_000_000] {
            assert_eq!(parse_size(&format_size(s)), Some(s), "{s}");
        }
        assert_eq!(format_price(800), "0.08");
        assert_eq!(format_price(8_000), "0.80");
        assert_eq!(format_price(830), "0.083");
        assert_eq!(format_size(33_343_400_000), "33343.4");
        assert_eq!(format_size(5_000_000), "5");
    }
}
