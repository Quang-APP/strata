//! How the disks themselves are doing, from their own records.

#[cfg(target_os = "linux")]
#[path = "health/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "health/macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "health/windows.rs"]
mod platform;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Kind {
    Ssd,
    HardDisk,
    #[default]
    Unknown,
}

/// What a disk said. Anything it kept to itself is `None`.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Drive {
    pub name: String,
    pub size: u64,
    pub kind: Kind,
    /// The disk's own verdict: it expects to fail.
    pub failing: Option<bool>,
    /// Share of the writes it was built for that are used up. Can go over 1.
    pub worn: Option<f32>,
    /// Blocks in reserve, and the level its maker calls too low.
    pub spare: Option<(f32, f32)>,
    pub bad_sectors: Option<u64>,
    /// Damage it couldn't repair, counted since it was new.
    pub errors: Option<u64>,
    pub celsius: Option<f32>,
    pub hours: Option<u64>,
    pub written: Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Verdict {
    /// The disk tells too little.
    Unknown,
    Good,
    Watch,
    Failing,
}

impl Drive {
    /// A verdict and the reason for it, the worst first.
    pub fn verdict(&self) -> (Verdict, &'static str) {
        if self.failing == Some(true) {
            return (Verdict::Failing, "The disk says it is about to fail. Copy your files off it now");
        }
        if self.spare.is_some_and(|(left, least)| left < least) {
            return (Verdict::Failing, "Its reserve is used up. Copy your files off it now");
        }
        if self.worn.is_some_and(|worn| worn >= 1.0) {
            return (Verdict::Watch, "It has passed the writes it was built for. Keep a backup");
        }
        if self.errors.is_some_and(|errors| errors > 0) {
            return (Verdict::Watch, "It lost some data at least once. Keep a backup");
        }
        if self.bad_sectors.is_some_and(|sectors| sectors > 0) {
            return (Verdict::Watch, "It has bad sectors. Keep a backup, and see if the number grows");
        }
        if self.worn.is_some_and(|worn| worn >= 0.9) {
            return (Verdict::Watch, "It is close to the writes it was built for. Keep a backup");
        }
        if self.celsius.is_some_and(|celsius| celsius >= 70.0) {
            return (Verdict::Watch, "It is very hot right now");
        }
        if self.failing.is_none() && self.worn.is_none() {
            return (Verdict::Unknown, "It doesn't share its health here");
        }
        (Verdict::Good, "No signs of trouble")
    }

    /// Life left by its own count of writes, 0 to 1.
    pub fn life(&self) -> Option<f32> {
        self.worn.map(|worn| (1.0 - worn).clamp(0.0, 1.0))
    }
}

/// Every disk built in or plugged in.
pub fn drives() -> Vec<Drive> {
    #[cfg(feature = "demo")]
    if std::env::var_os("STRATA_DEMO").is_some() {
        return crate::demo::drives();
    }
    platform::drives()
}

/// The health log that every NVMe disk keeps, in the layout of the NVMe specification.
#[allow(dead_code, reason = "Linux gets it already read")]
fn read_nvme_log(log: &[u8; 512], drive: &mut Drive) {
    let wide = |at: usize| u64::from_le_bytes(log[at..at + 8].try_into().unwrap());
    let kelvin = u16::from_le_bytes([log[1], log[2]]);
    // Too hot is one of the warnings, and passes. The others mean trouble with the memory itself.
    drive.failing = Some(log[0] & !0b10 != 0);
    drive.celsius = (kelvin > 0).then(|| f32::from(kelvin) - 273.15);
    drive.spare = Some((f32::from(log[3]) / 100.0, f32::from(log[4]) / 100.0));
    drive.worn = Some(f32::from(log[5]) / 100.0);
    // Counted in thousands of 512-byte blocks.
    drive.written = Some(wide(48).saturating_mul(512_000));
    drive.hours = Some(wide(128));
    drive.errors = Some(wide(160));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_nvme_log() {
        let mut log = [0; 512];
        log[1..3].copy_from_slice(&314u16.to_le_bytes());
        (log[3], log[4], log[5]) = (100, 10, 7);
        log[48..56].copy_from_slice(&20_000_000u64.to_le_bytes());
        log[128..136].copy_from_slice(&4321u64.to_le_bytes());
        let mut drive = Drive::default();
        read_nvme_log(&log, &mut drive);
        assert_eq!(drive.celsius.unwrap().round(), 41.0);
        assert_eq!(drive.written, Some(10_240_000_000_000));
        assert_eq!(drive.hours, Some(4321));
        assert_eq!(drive.verdict().0, Verdict::Good);
        assert_eq!(drive.life(), Some(0.93));

        log[0] = 0b10;
        read_nvme_log(&log, &mut drive);
        assert_eq!(drive.verdict().0, Verdict::Good, "heat alone is no failure");
        log[0] = 0b1;
        read_nvme_log(&log, &mut drive);
        assert_eq!(drive.verdict().0, Verdict::Failing);
    }

    #[test]
    fn says_only_what_it_knows() {
        let drive = Drive::default();
        assert_eq!(drive.verdict().0, Verdict::Unknown);
        let good = Drive { failing: Some(false), ..drive.clone() };
        assert_eq!(good.verdict().0, Verdict::Good);
        for (drive, verdict) in [
            (Drive { worn: Some(1.2), ..good.clone() }, Verdict::Watch),
            (Drive { worn: Some(0.92), ..good.clone() }, Verdict::Watch),
            (Drive { bad_sectors: Some(3), ..good.clone() }, Verdict::Watch),
            (Drive { spare: Some((0.05, 0.1)), ..good.clone() }, Verdict::Failing),
            (Drive { failing: Some(true), bad_sectors: Some(3), ..good }, Verdict::Failing),
        ] {
            assert_eq!(drive.verdict().0, verdict, "{drive:?}");
        }
    }
}
