//! Numbers as people read them.

/// Decimal units, like the file manager: `6.41 GB`.
pub fn bytes(value: u64) -> String {
    let value = value as f64;
    let (scaled, unit) = match value {
        v if v >= 999.5e9 => (v / 1e12, "TB"),
        v if v >= 999.5e6 => (v / 1e9, "GB"),
        v if v >= 999.5e3 => (v / 1e6, "MB"),
        v if v >= 1.0 => return format!("{} KB", (v / 1e3).ceil().max(1.0)),
        _ => return "0 KB".into(),
    };
    format!("{} {unit}", three_digits(scaled))
}

/// The big number changes while you watch, so it keeps one decimal.
pub fn headline(value: f64) -> String {
    if value >= 999.95e9 {
        format!("{:.2} TB", value / 1e12)
    } else if value >= 0.95e9 {
        format!("{:.1} GB", value / 1e9)
    } else {
        format!("{:.0} MB", value / 1e6)
    }
}

/// Memory is sold and shown in powers of two.
pub fn gib(value: u64) -> String {
    three_digits(value as f64 / (1u64 << 30) as f64)
}

pub fn memory(value: u64) -> String {
    let mib = value as f64 / (1 << 20) as f64;
    if mib >= 1000.0 {
        format!("{} GiB", three_digits(mib / 1024.0))
    } else {
        format!("{mib:.0} MiB")
    }
}

/// `4.2 MB/s`. Below a kilobyte it is idle chatter.
pub fn speed(value: f64) -> String {
    if value < 1e3 {
        return "0".into();
    }
    format!("{}/s", bytes(value as u64))
}

/// `3 h 34 min`
pub fn minutes(value: u32) -> String {
    match (value / 60, value % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, 0) => format!("{hours} h"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
    }
}

fn three_digits(value: f64) -> String {
    if value >= 99.95 {
        format!("{value:.0}")
    } else if value >= 9.995 {
        format!("{value:.1}")
    } else {
        format!("{value:.2}")
    }
}

pub fn count(value: u64) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (ix, digit) in digits.chars().enumerate() {
        if ix > 0 && (digits.len() - ix) % 3 == 0 {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

pub fn plural(value: usize, one: &str, many: &str) -> String {
    format!(
        "{} {}",
        count(value as u64),
        if value == 1 { one } else { many }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_well() {
        assert_eq!(bytes(0), "0 KB");
        assert_eq!(bytes(4096), "5 KB");
        assert_eq!(bytes(999_600), "1.00 MB");
        assert_eq!(bytes(6_410_000_000), "6.41 GB");
        assert_eq!(bytes(128_400_000_000), "128 GB");
        assert_eq!(headline(128.44e9), "128.4 GB");
        assert_eq!(count(1_234_567), "1,234,567");
        assert_eq!(plural(1, "file", "files"), "1 file");
        assert_eq!(memory(512 << 20), "512 MiB");
        assert_eq!(speed(0.4), "0");
        assert_eq!(speed(4.2e6), "4.20 MB/s");
        assert_eq!(minutes(214), "3 h 34 min");
        assert_eq!(minutes(120), "2 h");
    }
}
