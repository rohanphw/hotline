//! Formatting helpers: local time, durations, sizes, initials.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::store::Status;

pub fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Local {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub weekday: u32,
    /// Days since the epoch in local time; handy for "same day" checks.
    pub day_number: i64,
}

pub fn local(timestamp: i64) -> Local {
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let time = timestamp as libc::time_t;
    unsafe { libc::localtime_r(&time, &mut tm) };
    Local {
        year: tm.tm_year + 1900,
        month: tm.tm_mon as u32 + 1,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
        weekday: tm.tm_wday as u32,
        day_number: (timestamp + tm.tm_gmtoff as i64).div_euclid(86_400),
    }
}

const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September",
    "October", "November", "December",
];
const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

pub fn same_day(a: i64, b: i64) -> bool {
    local(a).day_number == local(b).day_number
}

thread_local! {
    static TWELVE_HOUR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn set_twelve_hour(enabled: bool) {
    TWELVE_HOUR.set(enabled);
}

fn time_of_day(t: Local) -> String {
    if TWELVE_HOUR.get() {
        let hour = (t.hour + 11) % 12 + 1;
        let period = if t.hour < 12 { "AM" } else { "PM" };
        format!("{hour}:{:02} {period}", t.minute)
    } else {
        format!("{:02}:{:02}", t.hour, t.minute)
    }
}

pub fn clock(timestamp: i64) -> String {
    time_of_day(local(timestamp))
}

/// Compact time for the chat list: "14:05", "Mon", "12 Dec", "12.12.24".
pub fn list_time(timestamp: i64) -> String {
    if timestamp == 0 {
        return String::new();
    }
    let t = local(timestamp);
    let today = local(now());
    let age = today.day_number - t.day_number;
    if age <= 0 {
        time_of_day(t)
    } else if age < 7 {
        WEEKDAYS[t.weekday as usize % 7].to_string()
    } else if t.year == today.year {
        format!("{} {}", t.day, &MONTHS[(t.month as usize - 1) % 12][..3])
    } else {
        format!("{:02}.{:02}.{:02}", t.day, t.month, t.year % 100)
    }
}

pub fn full_timestamp(timestamp: i64) -> String {
    let t = local(timestamp);
    format!("{} {}, {} at {}", MONTHS[t.month as usize - 1], t.day, t.year, time_of_day(t))
}

/// Date separator in the message list: "Today", "Yesterday", "December 12".
pub fn day_label(timestamp: i64) -> String {
    let t = local(timestamp);
    let today = local(now());
    match today.day_number - t.day_number {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ if t.year == today.year => format!("{} {}", MONTHS[(t.month as usize - 1) % 12], t.day),
        _ => format!("{} {}, {}", MONTHS[(t.month as usize - 1) % 12], t.day, t.year),
    }
}

/// "1:05", "1:02:03"
pub fn duration(seconds: i32) -> String {
    let s = seconds.max(0);
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

pub fn file_size(bytes: i64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.;
    let mut unit = 0;
    while value >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    if value >= 100. { format!("{value:.0} {}", UNITS[unit]) } else { format!("{value:.1} {}", UNITS[unit]) }
}

/// 1234 -> "1.2K", 1200000 -> "1.2M"
pub fn compact_count(n: i32) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.)
    } else if n >= 10_000 {
        format!("{}K", n / 1000)
    } else if n >= 1000 {
        format!("{:.1}K", n as f64 / 1000.)
    } else {
        n.to_string()
    }
}

pub fn members_label(count: i32, channel: bool) -> String {
    let noun = match (channel, count == 1) {
        (true, true) => "subscriber",
        (true, false) => "subscribers",
        (false, true) => "member",
        (false, false) => "members",
    };
    format!("{} {noun}", group_digits(count))
}

fn group_digits(n: i32) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (ix, ch) in digits.chars().enumerate() {
        if ix > 0 && (digits.len() - ix) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn last_seen(status: Status) -> String {
    match status {
        Status::Online => "online".into(),
        Status::Recently => "last seen recently".into(),
        Status::LastWeek => "last seen within a week".into(),
        Status::LastMonth => "last seen within a month".into(),
        Status::Unknown => "last seen a long time ago".into(),
        Status::Offline(at) => {
            let ago = now() - at;
            if ago < 60 {
                "last seen just now".into()
            } else if ago < 3600 {
                let minutes = ago / 60;
                format!("last seen {minutes} minute{} ago", if minutes == 1 { "" } else { "s" })
            } else {
                let t = local(at);
                let today = local(now());
                match today.day_number - t.day_number {
                    0 => format!("last seen at {}", clock(at)),
                    1 => format!("last seen yesterday at {}", clock(at)),
                    _ => format!("last seen {} {}", t.day, &MONTHS[(t.month as usize - 1) % 12][..3]),
                }
            }
        }
    }
}

/// Up to two initials for an avatar placeholder.
pub fn initials(name: &str) -> String {
    let mut words = name.split_whitespace().filter_map(|w| w.chars().find(|c| c.is_alphanumeric()));
    let first = words.next();
    let second = words.next_back().or_else(|| words.next());
    match (first, second) {
        (Some(a), Some(b)) => a.to_uppercase().chain(b.to_uppercase()).collect(),
        (Some(a), None) => a.to_uppercase().collect(),
        _ => name.chars().next().map(|c| c.to_string()).unwrap_or_default(),
    }
}

/// Lowercased extension of a path or file name.
pub fn extension(name: &str) -> String {
    std::path::Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #[test]
    fn clock_switches_at_midnight_and_noon_without_changing_durations() {
        let mut t = local(0);
        t.minute = 5;
        for (hour, full, short) in [(0, "00:05", "12:05 AM"), (9, "09:05", "9:05 AM"),
                                   (12, "12:05", "12:05 PM"), (23, "23:05", "11:05 PM")] {
            t.hour = hour;
            set_twelve_hour(true);
            assert_eq!(time_of_day(t), short);
            assert_eq!(duration(65), "1:05");
            set_twelve_hour(false);
            assert_eq!(time_of_day(t), full);
        }
    }

    use super::*;

    #[test]
    fn formats() {
        assert_eq!(duration(65), "1:05");
        assert_eq!(duration(3723), "1:02:03");
        assert_eq!(file_size(512), "512 B");
        assert_eq!(file_size(1536), "1.5 KB");
        assert_eq!(compact_count(999), "999");
        assert_eq!(compact_count(1234), "1.2K");
        assert_eq!(members_label(12345, false), "12,345 members");
        assert_eq!(members_label(1, true), "1 subscriber");
        assert_eq!(initials("Ada Lovelace"), "AL");
        assert_eq!(initials("rust"), "R");
        assert_eq!(initials("A B C"), "AC");
        assert_eq!(extension("photo.JPG"), "jpg");
    }
}
