use std::ffi::{CStr, c_char, c_int, c_uint, c_void};

use super::{Gpu, platform};

type Device = *mut c_void;

#[repr(C)]
#[derive(Default)]
struct NvmlUtilization {
    gpu: c_uint,
    memory: c_uint,
}

#[repr(C)]
#[derive(Default)]
struct NvmlMemory {
    total: u64,
    free: u64,
    used: u64,
}

/// NVIDIA's management library, loaded when it is there and never required.
pub struct Nvml {
    device: Device,
    name: String,
    utilization: unsafe extern "C" fn(Device, *mut NvmlUtilization) -> c_int,
    memory: unsafe extern "C" fn(Device, *mut NvmlMemory) -> c_int,
    temperature: unsafe extern "C" fn(Device, c_int, *mut c_uint) -> c_int,
    power: unsafe extern "C" fn(Device, *mut c_uint) -> c_int,
    clock: unsafe extern "C" fn(Device, c_int, *mut c_uint) -> c_int,
}

// SAFETY: NVML is thread-safe, and the handle is an opaque id owned by the library.
unsafe impl Send for Nvml {}

impl Nvml {
    pub fn load() -> Option<Self> {
        let library = platform::open_nvml()?;
        // SAFETY: each symbol is cast to the signature in nvml.h. The library stays loaded for
        // the life of the process, so the function pointers stay valid.
        unsafe {
            macro_rules! symbol {
                ($name:literal) => {{
                    std::mem::transmute(platform::find_symbol(library, $name)?)
                }};
            }
            let init: unsafe extern "C" fn() -> c_int = symbol!(c"nvmlInit_v2");
            let by_index: unsafe extern "C" fn(c_uint, *mut Device) -> c_int =
                symbol!(c"nvmlDeviceGetHandleByIndex_v2");
            let get_name: unsafe extern "C" fn(Device, *mut c_char, c_uint) -> c_int =
                symbol!(c"nvmlDeviceGetName");
            if init() != 0 {
                return None;
            }
            let mut device: Device = std::ptr::null_mut();
            if by_index(0, &mut device) != 0 {
                return None;
            }
            let mut name = [0 as c_char; 96];
            let name = if get_name(device, name.as_mut_ptr(), name.len() as c_uint) == 0 {
                CStr::from_ptr(name.as_ptr()).to_string_lossy().into_owned()
            } else {
                "NVIDIA GPU".into()
            };
            Some(Nvml {
                device,
                name: name.replace("NVIDIA GeForce ", "GeForce "),
                utilization: symbol!(c"nvmlDeviceGetUtilizationRates"),
                memory: symbol!(c"nvmlDeviceGetMemoryInfo"),
                temperature: symbol!(c"nvmlDeviceGetTemperature"),
                power: symbol!(c"nvmlDeviceGetPowerUsage"),
                clock: symbol!(c"nvmlDeviceGetClockInfo"),
            })
        }
    }

    pub fn read(&self) -> Gpu {
        let number = |call: &dyn Fn(*mut c_uint) -> c_int| {
            let mut value = 0;
            (call(&mut value) == 0).then_some(value)
        };
        // SAFETY: the handle came from this library, and every pointer is valid for its call.
        unsafe {
            let mut utilization = NvmlUtilization::default();
            let busy = (self.utilization)(self.device, &mut utilization) == 0;
            let mut memory = NvmlMemory::default();
            let has_memory = (self.memory)(self.device, &mut memory) == 0;
            Gpu {
                name: self.name.clone(),
                busy: busy.then_some(utilization.gpu as f32 / 100.0),
                memory_used: has_memory.then_some(memory.used),
                memory_total: has_memory.then_some(memory.total),
                temp: number(&|value| (self.temperature)(self.device, 0, value))
                    .map(|degrees| degrees as f32),
                watts: number(&|value| (self.power)(self.device, value))
                    .map(|milliwatts| milliwatts as f32 / 1000.0),
                mhz: number(&|value| (self.clock)(self.device, 0, value)),
            }
        }
    }
}
