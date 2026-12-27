use std::{ffi::CStr, mem::size_of};

use core_foundation::{
    base::{CFType, TCFType as _},
    boolean::CFBoolean,
    dictionary::CFDictionary,
    string::CFString,
};

use super::{Battery, Totals};
use crate::vitals::{io_services, number};

pub fn totals() -> Totals {
    let (down, up) = network();
    let mut totals = Totals { down, up, ..Default::default() };
    for disk in io_services(c"IOBlockStorageDriver") {
        let Some(statistics) = table(&disk, "Statistics") else {
            continue;
        };
        let bytes = |key: &str| number(&statistics, key).unwrap_or(0).max(0) as u64;
        totals.read += bytes("Bytes (Read)");
        totals.write += bytes("Bytes (Write)");
    }
    totals
}

fn table(properties: &CFDictionary<CFString, CFType>, key: &str) -> Option<CFDictionary<CFString, CFType>> {
    let table = properties.find(CFString::new(key))?.downcast::<CFDictionary>()?;
    // SAFETY: the keys of these dictionaries are text, and any value is a CFType.
    Some(unsafe { CFDictionary::wrap_under_get_rule(table.as_concrete_TypeRef()) })
}

/// The routing table has 64-bit counters. The simpler calls stop at 4 GB.
fn network() -> (u64, u64) {
    let mut name = [libc::CTL_NET, libc::PF_ROUTE, 0, 0, libc::NET_RT_IFLIST2, 0];
    let mut length = 0;
    // SAFETY: the first call asks how long the answer is, the second has that much room.
    let bytes = unsafe {
        let count = name.len() as u32;
        let none = std::ptr::null_mut();
        if libc::sysctl(name.as_mut_ptr(), count, none, &mut length, none, 0) != 0 {
            return (0, 0);
        }
        length += 4096;
        let mut bytes = vec![0u8; length];
        if libc::sysctl(name.as_mut_ptr(), count, bytes.as_mut_ptr().cast(), &mut length, none, 0) != 0 {
            return (0, 0);
        }
        bytes.truncate(length);
        bytes
    };
    let (mut at, mut down, mut up) = (0, 0, 0);
    while let Some(head) = bytes.get(at..at + 4) {
        let size = u16::from_ne_bytes([head[0], head[1]]) as usize;
        if size < 4 || at + size > bytes.len() {
            break;
        }
        if i32::from(head[3]) == libc::RTM_IFINFO2 && size >= size_of::<libc::if_msghdr2>() {
            // SAFETY: the message is as long as the struct, which is plain data.
            let message: libc::if_msghdr2 = unsafe { bytes.as_ptr().add(at).cast::<libc::if_msghdr2>().read_unaligned() };
            if is_adapter(message.ifm_index) {
                down += message.ifm_data.ifi_ibytes;
                up += message.ifm_data.ifi_obytes;
            }
        }
        at += size;
    }
    (down, up)
}

/// Wi-Fi and Ethernet are `en0`, `en1` and so on. Tunnels and bridges repeat the same bytes.
fn is_adapter(index: u16) -> bool {
    let mut name = [0; libc::IFNAMSIZ];
    // SAFETY: the buffer has the size the call asks for.
    unsafe {
        !libc::if_indextoname(index.into(), name.as_mut_ptr()).is_null()
            && CStr::from_ptr(name.as_ptr()).to_bytes().starts_with(b"en")
    }
}

pub fn battery() -> Option<Battery> {
    let batteries = io_services(c"AppleSmartBattery");
    let battery = batteries.first()?;
    let flag = |key: &str| {
        battery
            .find(CFString::new(key))
            .and_then(|value| value.downcast::<CFBoolean>())
            .is_some_and(bool::from)
    };
    if !flag("BatteryInstalled") {
        return None;
    }
    let get = |key: &str| number(battery, key).map(|n| n as f32);
    // Both are percentages on Apple's chips and mAh on older Macs. The share is right for both.
    let charge = get("CurrentCapacity")? / get("MaxCapacity").filter(|max| *max > 0.0)?;
    Some(Battery {
        charge: charge.clamp(0.0, 1.0),
        charging: flag("IsCharging"),
        // 65535 means it is still working it out.
        minutes: get("TimeRemaining").map(|m| m as u32).filter(|m| (1..6000).contains(m)),
        health: get("AppleRawMaxCapacity")
            .or_else(|| get("NominalChargeCapacity"))
            .zip(get("DesignCapacity").filter(|new| *new > 0.0))
            .map(|(full, new)| (full / new).clamp(0.0, 1.0)),
    })
}

