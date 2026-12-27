//! Dates and times as the clock on the wall has them.

#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Local {
    pub year: i32,
    /// 1 to 12.
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
}

#[cfg(unix)]
pub fn local(seconds: i64) -> Local {
    // SAFETY: `tm` is plain data and both pointers are valid for the call.
    let tm = unsafe {
        let seconds = seconds as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&seconds, &mut tm);
        tm
    };
    Local {
        year: tm.tm_year + 1900,
        month: tm.tm_mon as u32 + 1,
        day: tm.tm_mday as u32,
        hour: tm.tm_hour as u32,
        minute: tm.tm_min as u32,
    }
}

#[cfg(windows)]
pub fn local(seconds: i64) -> Local {
    use windows::Win32::{
        Foundation::{FILETIME, SYSTEMTIME},
        System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime},
    };
    let ticks = (seconds.max(0) as u64 + 11_644_473_600) * 10_000_000;
    let file = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut world, mut here) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    // SAFETY: the calls fill in plain data.
    unsafe {
        if FileTimeToSystemTime(&file, &mut world).is_err()
            || SystemTimeToTzSpecificLocalTime(None, &world, &mut here).is_err()
        {
            return Local::default();
        }
    }
    Local {
        year: here.wYear.into(),
        month: here.wMonth.into(),
        day: here.wDay.into(),
        hour: here.wHour.into(),
        minute: here.wMinute.into(),
    }
}

const MONTHS: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

impl Local {
    fn month_name(&self) -> &'static str {
        MONTHS.get(self.month.wrapping_sub(1) as usize).copied().unwrap_or("")
    }
}

/// `24 Dec 2026`
pub fn day(seconds: i64) -> String {
    let at = local(seconds);
    format!("{} {} {}", at.day, at.month_name(), at.year)
}

/// `24 Dec, 18:05`
pub fn moment(seconds: i64) -> String {
    let at = local(seconds);
    format!("{} {}, {:02}:{:02}", at.day, at.month_name(), at.hour, at.minute)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_date() {
        // The time zone moves this by a day at most.
        let at = local(1_766_570_000);
        assert!(at.year == 2025 && at.month == 12 && (23..=25).contains(&at.day), "{at:?}");
        assert!(day(1_766_570_000).ends_with(" Dec 2025"));
        assert!(at.hour < 24 && at.minute < 60);
    }
}
