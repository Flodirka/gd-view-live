use serde::Serialize;
use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::System::ProcessStatus::{
    K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::SystemInformation::GetPhysicallyInstalledSystemMemory;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};

pub(super) fn installed_ram_bytes() -> Option<u64> {
    let mut kib = 0;
    // The operating system writes to the valid KiB output pointer.
    (unsafe { GetPhysicallyInstalledSystemMemory(&mut kib) } != 0)
        .then(|| kib.checked_mul(1024))
        .flatten()
}

#[derive(Serialize)]
pub(super) struct ProcessSample {
    private_bytes: Option<usize>,
    working_set_bytes: Option<usize>,
    cpu_time_100ns: Option<u64>,
}

fn ticks(time: FILETIME) -> u64 {
    (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime)
}

pub(super) fn current_process() -> ProcessSample {
    // The pseudo-handle is valid for this process and does not need closing.
    let process = unsafe { GetCurrentProcess() };
    let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    let mut memory = PROCESS_MEMORY_COUNTERS_EX {
        cb: size,
        ..Default::default()
    };
    let mut creation = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    // The OS accepts the extended counters when given their full buffer size.
    let memory_available = unsafe {
        K32GetProcessMemoryInfo(
            process,
            (&mut memory as *mut PROCESS_MEMORY_COUNTERS_EX).cast(),
            size,
        )
    } != 0;
    // Each output points to a separate valid FILETIME.
    let cpu_available =
        unsafe { GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user) } != 0;
    ProcessSample {
        private_bytes: memory_available.then_some(memory.PrivateUsage),
        working_set_bytes: memory_available.then_some(memory.WorkingSetSize),
        cpu_time_100ns: cpu_available.then(|| ticks(kernel).saturating_add(ticks(user))),
    }
}
