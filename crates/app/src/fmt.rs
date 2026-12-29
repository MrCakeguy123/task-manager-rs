//! Numbers as text, following Task Manager's formats.

/// "1959.94" to "1,959.9".
pub fn grouped(v: f64, decimals: usize) -> String {
    let s = format!("{v:.decimals$}");
    let (int, frac) = s.split_once('.').map(|(a, b)| (a, Some(b))).unwrap_or((&s, None));
    let (sign, digits) = int.strip_prefix('-').map(|d| ("-", d)).unwrap_or(("", int));
    let mut out = String::with_capacity(s.len() + 4);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    match frac {
        Some(f) => format!("{sign}{out}.{f}"),
        None => format!("{sign}{out}"),
    }
}

/// Small non-zero values show as the smallest step instead of disappearing.
fn floor_step(v: f64) -> f64 {
    if v > 0.0 && v < 0.05 { 0.0 } else { v }
}

/// "0%", "0.4%", "12.5%"
pub fn pct1(v: f64) -> String {
    let v = floor_step(v);
    if v < 0.05 { "0%".into() } else { format!("{v:.1}%") }
}

pub fn pct0(v: f64) -> String {
    format!("{:.0}%", v.clamp(0.0, 100.0))
}

/// Header figure: anything above zero is at least 1%.
pub fn pct_head(v: f64) -> String {
    if v > 0.1 && v < 1.0 { "1%".into() } else { pct0(v) }
}

pub fn mem_mb(bytes: u64) -> String {
    format!("{} MB", grouped(bytes as f64 / 1048576.0, 1))
}

pub fn kb(bytes: u64) -> String {
    format!("{} K", grouped((bytes as f64 / 1024.0).round(), 0))
}

/// Bytes per second in the disk columns: "0 MB/s", "0.1 MB/s", "250 MB/s".
pub fn disk_rate(bps: f64) -> String {
    let mb = bps / 1048576.0;
    if bps < 1.0 {
        "0 MB/s".into()
    } else if mb < 0.1 {
        "0.1 MB/s".into()
    } else if mb >= 1000.0 {
        format!("{} MB/s", grouped(mb, 0))
    } else {
        format!("{mb:.1} MB/s")
    }
}

/// Network columns, in megabits like Task Manager or in bytes.
pub fn net_rate(bps: f64, bytes: bool) -> String {
    if bytes {
        return disk_rate(bps);
    }
    let mbit = bps * 8.0 / 1e6;
    if bps < 1.0 {
        "0 Mbps".into()
    } else if mbit < 0.1 {
        "0.1 Mbps".into()
    } else {
        format!("{mbit:.1} Mbps")
    }
}

/// Scales to the unit that reads best: "512 KB/s", "1.2 MB/s", "3.4 GB/s".
pub fn rate(bps: f64) -> String {
    let (v, u) = scaled(bps, 1024.0, &["B/s", "KB/s", "MB/s", "GB/s"]);
    format!("{} {u}", short(v))
}

/// "24.0 Kbps", "1.2 Mbps"
pub fn bits(bps: f64, bytes: bool) -> String {
    if bytes {
        return rate(bps);
    }
    let (v, u) = scaled(bps * 8.0, 1000.0, &["bps", "Kbps", "Mbps", "Gbps"]);
    format!("{} {u}", short(v))
}

pub fn size(bytes: u64) -> String {
    let (v, u) = scaled(bytes as f64, 1024.0, &["B", "KB", "MB", "GB", "TB", "PB"]);
    format!("{} {u}", short(v))
}

/// Memory page figures: always one decimal, "15.9 GB".
pub fn gb(bytes: u64) -> String {
    let g = bytes as f64 / 1073741824.0;
    if g >= 1.0 { format!("{g:.1} GB") } else { format!("{:.0} MB", bytes as f64 / 1048576.0) }
}

fn scaled<'a>(mut v: f64, step: f64, units: &[&'a str]) -> (f64, &'a str) {
    let mut i = 0;
    while v >= step && i + 1 < units.len() {
        v /= step;
        i += 1;
    }
    (v, units[i])
}

fn short(v: f64) -> String {
    if v == 0.0 {
        "0".into()
    } else if v < 10.0 {
        format!("{v:.1}")
    } else {
        format!("{v:.0}")
    }
}

pub fn ghz(mhz: f64) -> String {
    format!("{:.2} GHz", mhz / 1000.0)
}

/// "0:14:23:05" days, hours, minutes, seconds.
pub fn uptime(s: u64) -> String {
    format!("{}:{:02}:{:02}:{:02}", s / 86400, s / 3600 % 24, s / 60 % 60, s % 60)
}

/// CPU time as "1:02:03".
pub fn hms(s: f64) -> String {
    let s = s.max(0.0) as u64;
    format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

pub fn temp(c: f64, fahrenheit: bool) -> String {
    if fahrenheit { format!("{:.0} °F", c * 1.8 + 32.0) } else { format!("{c:.0} °C") }
}

pub fn count(v: u64) -> String {
    grouped(v as f64, 0)
}

/// Round axis limit at or above `v`, from the 1-2-5 series.
pub fn nice_max(v: f64) -> f64 {
    if v <= 0.0 {
        return 1.0;
    }
    let p = 10f64.powf(v.log10().floor());
    [1.0, 2.0, 5.0, 10.0].iter().map(|m| m * p).find(|m| *m >= v * 0.999).unwrap_or(10.0 * p)
}

/// Axis limit for byte rates: 1-2-5 steps of KB, MB and GB.
pub fn nice_bytes(v: f64) -> f64 {
    let v = v.max(102_400.0);
    let mut unit = 1024.0;
    while v / unit >= 1024.0 {
        unit *= 1024.0;
    }
    nice_max(v / unit) * unit
}

/// Axis limit for network rates, given and returned in bytes per second but round in bits.
pub fn nice_bits(v: f64) -> f64 {
    nice_max((v * 8.0).max(100_000.0)) / 8.0
}

/// Calendar date of a day number counted from 1970: "11/29/2026".
pub fn date(day: u32) -> String {
    let (y, m, d) = civil(day as i64);
    format!("{m}/{d}/{y}")
}

/// Proleptic Gregorian date, by Howard Hinnant's algorithm.
pub fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
}

/// Local clock time of a minute number: "3:05 PM".
pub fn clock(minute: i64, offset: i32) -> String {
    let t = (minute + offset as i64).rem_euclid(1440);
    let h = t / 60;
    format!("{}:{:02} {}", if h % 12 == 0 { 12 } else { h % 12 }, t % 60, if h < 12 { "AM" } else { "PM" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_values_match_task_manager() {
        assert_eq!(mem_mb(2055119078), "1,959.9 MB");
        assert_eq!((pct1(0.0), pct1(0.02), pct1(0.4), pct1(94.71)), ("0%".into(), "0%".into(), "0.4%".into(), "94.7%".into()));
        assert_eq!((disk_rate(0.0), disk_rate(500.0), disk_rate(3.8 * 1048576.0)), ("0 MB/s".into(), "0.1 MB/s".into(), "3.8 MB/s".into()));
        assert_eq!((net_rate(0.0, false), net_rate(900.0, false), net_rate(1_250_000.0, false)), ("0 Mbps".into(), "0.1 Mbps".into(), "10.0 Mbps".into()));
        assert_eq!((pct_head(0.3), pct_head(0.0), pct_head(28.6)), ("1%".into(), "0%".into(), "29%".into()));
    }

    #[test]
    fn units_scale() {
        assert_eq!((size(0), size(1536), size(5 << 30)), ("0 B".into(), "1.5 KB".into(), "5.0 GB".into()));
        assert_eq!((rate(20.0 * 1048576.0), bits(125_000.0, false)), ("20 MB/s".into(), "1.0 Mbps".into()));
        assert_eq!((grouped(-1234567.0, 0), grouped(999.0, 0)), ("-1,234,567".into(), "999".into()));
    }

    #[test]
    fn axis_limits_are_round() {
        assert_eq!((nice_max(37.0), nice_max(50.0), nice_max(0.0)), (50.0, 50.0, 1.0));
        assert_eq!(nice_bytes(3.0 * 1048576.0), 5.0 * 1048576.0);
        assert_eq!(nice_bytes(10.0), 100.0 * 1024.0);
        assert_eq!(nice_bits(100_000.0), 125_000.0);
    }

    #[test]
    fn times_and_dates() {
        assert_eq!(uptime(462345), "5:08:25:45");
        assert_eq!((date(0), date(20816), civil(-1)), ("1/1/1970".into(), "12/29/2026".into(), (1969, 12, 31)));
        assert_eq!((clock(0, 0), clock(725, 0), clock(60, -120)), ("12:00 AM".into(), "12:05 PM".into(), "11:00 PM".into()));
        assert_eq!((temp(100.0, true), temp(41.6, false)), ("212 °F".into(), "42 °C".into()));
    }
}
