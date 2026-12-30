//! 날짜·크기 보기 좋게

use std::sync::OnceLock;

/// 현지 시간과 UTC 차이(초)
pub fn local_offset() -> i64 {
    static OFF: OnceLock<i64> = OnceLock::new();
    *OFF.get_or_init(|| {
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::System::Time::*;
            let mut tz: TIME_ZONE_INFORMATION = std::mem::zeroed();
            let r = GetTimeZoneInformation(&mut tz);
            let mut bias = tz.Bias as i64;
            if r == 2 {
                // 일광 절약 시간
                bias += tz.DaylightBias as i64;
            } else {
                bias += tz.StandardBias as i64;
            }
            -bias * 60
        }
        #[cfg(not(windows))]
        {
            std::env::var("FF_TZ_OFFSET").ok().and_then(|v| v.parse().ok()).unwrap_or(9 * 3600)
        }
    })
}

/// (년, 월, 일, 시, 분) — 현지 시간
pub fn civil(unix: i64) -> (i64, u32, u32, u32, u32) {
    let t = unix + local_offset();
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400);
    // Howard Hinnant 의 날짜 계산
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d, (secs / 3600) as u32, ((secs % 3600) / 60) as u32)
}

/// 유닉스 초 → 현지 날짜의 날 번호
fn day_no(unix: i64) -> i64 {
    (unix + local_offset()).div_euclid(86_400)
}

/// 수정한 날짜 — 가까우면 '오늘 14:05', '어제', 'n일 전'
pub fn when(mtime: u32, now: u64) -> String {
    if mtime == 0 {
        return String::new();
    }
    let (y, mo, d, h, mi) = civil(mtime as i64);
    let dd = day_no(now as i64) - day_no(mtime as i64);
    match dd {
        0 => format!("오늘 {h:02}:{mi:02}"),
        1 => format!("어제 {h:02}:{mi:02}"),
        2..=6 => format!("{dd}일 전"),
        _ => {
            let (ny, ..) = civil(now as i64);
            if y == ny {
                format!("{mo}월 {d}일")
            } else {
                format!("{y}.{mo:02}.{d:02}")
            }
        }
    }
}

/// 자세한 날짜 (목록 보기)
pub fn stamp(mtime: u32) -> String {
    if mtime == 0 {
        return String::new();
    }
    let (y, mo, d, h, mi) = civil(mtime as i64);
    format!("{y}.{mo:02}.{d:02} {h:02}:{mi:02}")
}

pub fn size(b: u64) -> String {
    const K: f64 = 1024.0;
    let f = b as f64;
    if b < 1024 {
        format!("{b}B")
    } else if f < K * K {
        format!("{:.0}KB", f / K)
    } else if f < K * K * K {
        let v = f / K / K;
        if v < 10.0 {
            format!("{v:.1}MB")
        } else {
            format!("{v:.0}MB")
        }
    } else {
        format!("{:.1}GB", f / K / K / K)
    }
}

/// 천 단위 쉼표
pub fn num(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// 남은 시간 — "1분 안", "약 25분", "약 2시간 10분", "약 3일"
pub fn eta(secs: u64) -> String {
    let m = secs.div_ceil(60);
    if m <= 1 {
        "1분 안".into()
    } else if m < 60 {
        format!("약 {m}분")
    } else if m < 48 * 60 {
        // 시간 단위에서는 10분 단위로 (너무 자주 바뀌지 않게)
        let m10 = m.div_ceil(10) * 10;
        let (h, r) = (m10 / 60, m10 % 60);
        if r == 0 { format!("약 {h}시간") } else { format!("약 {h}시간 {r}분") }
    } else {
        format!("약 {}일", m.div_ceil(60 * 24))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn etas() {
        assert_eq!(eta(30), "1분 안");
        assert_eq!(eta(25 * 60), "약 25분");
        assert_eq!(eta(2 * 3600 + 7 * 60), "약 2시간 10분");
        assert_eq!(eta(3 * 3600), "약 3시간");
        assert_eq!(eta(3 * 86400), "약 3일");
    }

    #[test]
    fn dates() {
        // 2026-12-07 09:00 KST = 2026-12-07 00:00 UTC
        let t = 1_796_601_600i64;
        let off = local_offset();
        let (y, m, d, h, _) = civil(t - off + 9 * 3600);
        assert_eq!((y, m, d, h), (2026, 12, 7, 9));
        assert_eq!(num(1234567), "1,234,567");
        assert_eq!(size(1536), "2KB");
        assert_eq!(size(5 * 1024 * 1024 + 300_000), "5.3MB");
        assert!(when(t as u32, t as u64 + 60).starts_with("오늘"));
    }
}
