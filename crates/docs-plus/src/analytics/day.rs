//! UTC の日番号（1970-01-01 が 0）と "YYYY-MM-DD" の変換。

pub const DAY_MS: i64 = 86_400_000;

/// UTC ミリ秒を日番号にする（負の値は切り下げ）。
pub fn day_index(ms: i64) -> i64 {
    ms.div_euclid(DAY_MS)
}

/// 日番号を "YYYY-MM-DD" にする。
pub fn day_key(day: i64) -> String {
    // Howard Hinnant の civil_from_days
    let z = day + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// "YYYY-MM-DD"（ゼロ埋めの 10 文字だけ）を日番号にする。存在しない日は None。
pub fn parse_day_key(s: &str) -> Option<i64> {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    if !b
        .iter()
        .enumerate()
        .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    {
        return None;
    }
    let y: i64 = s[0..4].parse().ok()?;
    let m: i64 = s[5..7].parse().ok()?;
    let d: i64 = s[8..10].parse().ok()?;
    if !(1..=12).contains(&m) || d < 1 {
        return None;
    }
    // days_from_civil
    let yy = if m <= 2 { y - 1 } else { y };
    let era = yy.div_euclid(400);
    let yoe = yy.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    // 2026-02-30 のように月末を越える日は、往復して一致しないので落とす
    (day_key(days) == s).then_some(days)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        for (s, n) in [
            ("1970-01-01", 0),
            ("2000-02-29", 11_016),
            ("2026-12-09", 20_796),
        ] {
            assert_eq!(parse_day_key(s), Some(n), "{s}");
            assert_eq!(day_key(n), s);
        }
    }

    #[test]
    fn rejects_invalid() {
        for s in [
            "2026-02-30",
            "2026-12-9",
            "2026-13-01",
            "2026-00-10",
            "2026-12-00",
            "2027-02-29",
            "2026/12/09",
            "２０２６-12-09",
            "+026-12-09",
            "",
        ] {
            assert_eq!(parse_day_key(s), None, "{s}");
        }
    }

    #[test]
    fn day_index_floors_and_matches_iso8601() {
        assert_eq!(day_index(0), 0);
        assert_eq!(day_index(DAY_MS - 1), 0);
        assert_eq!(day_index(DAY_MS), 1);
        assert_eq!(day_index(-1), -1);
        let ms = 1_796_990_400_000; // 2026-12-11T12:00:00Z
        assert_eq!(day_key(day_index(ms)), "2026-12-11");
        assert!(crate::app::iso8601(ms).starts_with(&day_key(day_index(ms))));
    }
}
