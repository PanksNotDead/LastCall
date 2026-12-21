//! Даты: календарные месяцы и показ по московскому времени.
pub fn now() -> i64 { (lastcall_core::unix_ms() / 1000) as i64 }
const MSK: i64 = 3 * 3600;
pub const DAY: i64 = 86400;

fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + (m <= 2) as i64, m, doy - (153 * mp + 2) / 5 + 1)
}
fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    era * 146097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719468
}
/// Тот же день через `n` месяцев; если его нет — последний день месяца.
pub fn add_months(t: i64, n: i64) -> i64 {
    let l = t + MSK;
    let (y, m, d) = civil(l.div_euclid(DAY));
    let k = y * 12 + m - 1 + n;
    let (y2, m2) = (k.div_euclid(12), k.rem_euclid(12) + 1);
    let last = (if m2 == 12 { days(y2 + 1, 1, 1) } else { days(y2, m2 + 1, 1) }) - days(y2, m2, 1);
    days(y2, m2, d.min(last)) * DAY + l.rem_euclid(DAY) - MSK
}
pub fn date(t: i64) -> String { let (y, m, d) = civil((t + MSK).div_euclid(DAY)); format!("{d:02}.{m:02}.{y}") }
pub fn date_time(t: i64) -> String { let s = (t + MSK).rem_euclid(DAY); format!("{} {:02}:{:02}", date(t), s / 3600, s / 60 % 60) }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn months() {
        let t = days(2027, 1, 31) * DAY + 12 * 3600 - MSK;
        assert_eq!(date(add_months(t, 1)), "28.02.2027");
        assert_eq!(date(add_months(t, 13)), "29.02.2028");
        assert_eq!(date_time(add_months(t, 12)), "31.01.2028 12:00");
        assert_eq!(date(0), "01.01.1970");
    }
}
