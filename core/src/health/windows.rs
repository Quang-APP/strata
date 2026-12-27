//! Asked from the disk's driver, in the few ways that need no administrator. For a SATA disk
//! that is only whether it expects to fail.

use std::ffi::c_void;

use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        Storage::FileSystem::{
            CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::IO::DeviceIoControl,
    },
    core::HSTRING,
};

use super::{Drive, Kind, read_nvme_log};

const QUERY_PROPERTY: u32 = 0x002d_1400;
const PREDICT_FAILURE: u32 = 0x002d_1100;
const GEOMETRY: u32 = 0x0007_00a0;

const DEVICE: u32 = 0;
const SEEK_PENALTY: u32 = 7;
const PROTOCOL: u32 = 50;

const BUS_NVME: u32 = 17;

struct Disk(HANDLE);

impl Drop for Disk {
    fn drop(&mut self) {
        // SAFETY: the handle is ours and still open.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

impl Disk {
    fn open(number: u32) -> Option<Self> {
        let path = HSTRING::from(format!(r"\\.\PhysicalDrive{number}"));
        // No right to read or write is asked for, so no administrator is needed.
        // SAFETY: the path is NUL-terminated.
        unsafe {
            CreateFileW(
                &path,
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAGS_AND_ATTRIBUTES(0),
                None,
            )
        }
        .ok()
        .map(Disk)
    }

    fn ask(&self, code: u32, question: &[u32], room: usize) -> Option<Vec<u8>> {
        let mut answer = vec![0u8; room];
        let mut length = 0;
        // SAFETY: both buffers are as long as said.
        unsafe {
            DeviceIoControl(
                self.0,
                code,
                (!question.is_empty()).then_some(question.as_ptr().cast::<c_void>()),
                size_of_val(question) as u32,
                Some(answer.as_mut_ptr().cast()),
                room as u32,
                Some(&mut length),
                None,
            )
        }
        .ok()?;
        answer.truncate(length as usize);
        Some(answer)
    }
}

fn number(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

pub fn drives() -> Vec<Drive> {
    let mut drives: Vec<Drive> = (0..32).filter_map(|number| read(&Disk::open(number)?)).collect();
    drives.sort_by(|a, b| b.size.cmp(&a.size));
    drives
}

fn read(disk: &Disk) -> Option<Drive> {
    let device = disk.ask(QUERY_PROPERTY, &[DEVICE, 0, 0], 1024)?;
    // `STORAGE_DEVICE_DESCRIPTOR` holds offsets of texts further on in the same answer.
    let text = |at: usize| {
        let start = number(&device, at).filter(|start| *start > 0)? as usize;
        let bytes = device.get(start..)?;
        let end = bytes.iter().position(|byte| *byte == 0)?;
        Some(String::from_utf8_lossy(&bytes[..end]).trim().to_string()).filter(|text| !text.is_empty())
    };
    let size = disk
        .ask(GEOMETRY, &[], 256)
        .and_then(|bytes| Some(u64::from_le_bytes(bytes.get(24..32)?.try_into().ok()?)))
        .filter(|size| *size > 0)?;
    let mut drive = Drive {
        name: text(16).or_else(|| text(12)).unwrap_or_else(|| "Disk".into()),
        size,
        ..Drive::default()
    };
    if number(&device, 28) == Some(BUS_NVME) {
        drive.kind = Kind::Ssd;
        // `STORAGE_PROTOCOL_SPECIFIC_DATA`: NVMe, a log page, number 2, room for 512 bytes.
        let question = [PROTOCOL, 0, 3, 2, 2, 0, 40, 512, 0, 0, 0, 0];
        if let Some(answer) = disk.ask(QUERY_PROPERTY, &question, 8 + 40 + 512)
            && let Some(at) = number(&answer, 8 + 16)
            && let Some(log) = answer.get(8 + at as usize..8 + at as usize + 512)
        {
            read_nvme_log(log.try_into().ok()?, &mut drive);
        }
        return Some(drive);
    }
    if let Some(answer) = disk.ask(QUERY_PROPERTY, &[SEEK_PENALTY, 0, 0], 12) {
        drive.kind = match answer.get(8) {
            Some(0) => Kind::Ssd,
            Some(_) => Kind::HardDisk,
            None => Kind::Unknown,
        };
    }
    drive.failing = disk
        .ask(PREDICT_FAILURE, &[], 516)
        .and_then(|answer| number(&answer, 0))
        .map(|reason| reason != 0);
    Some(drive)
}
