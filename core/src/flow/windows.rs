use std::ffi::c_void;

use windows::Win32::{
    NetworkManagement::IpHelper::{FreeMibTable, GetIfTable2, MIB_IF_TABLE2},
    System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
};

use super::{Battery, Totals};

/// Only the network. Windows has the speed of the disks ready, see `vitals/windows.rs`.
pub fn totals() -> Totals {
    let mut totals = Totals::default();
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    // SAFETY: on success the table holds `NumEntries` rows, and is handed back once.
    unsafe {
        if GetIfTable2(&mut table).is_err() || table.is_null() {
            return totals;
        }
        let rows = std::slice::from_raw_parts(
            (&raw const (*table).Table).cast::<windows::Win32::NetworkManagement::IpHelper::MIB_IF_ROW2>(),
            (*table).NumEntries as usize,
        );
        for row in rows {
            // The first flag marks real hardware. The filters stacked on an adapter repeat its bytes.
            if row.InterfaceAndOperStatusFlags._bitfield & 1 != 0 {
                totals.down += row.InOctets;
                totals.up += row.OutOctets;
            }
        }
        FreeMibTable(table.cast::<c_void>());
    }
    totals
}

pub fn battery() -> Option<Battery> {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: the call fills in plain data.
    unsafe { GetSystemPowerStatus(&mut status) }.ok()?;
    // 128 means there is no battery, and 255 that Windows doesn't know.
    if status.BatteryFlag & 128 != 0 || status.BatteryLifePercent > 100 {
        return None;
    }
    let charging = status.BatteryFlag & 8 != 0;
    Some(Battery {
        charge: f32::from(status.BatteryLifePercent) / 100.0,
        charging,
        minutes: (!charging && status.BatteryLifeTime != u32::MAX).then_some(status.BatteryLifeTime / 60),
        health: None,
    })
}
