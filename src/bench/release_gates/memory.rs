use std::mem::size_of_val;

use serde::Serialize;
use windows::Win32::System::{
    ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX},
    Threading::GetCurrentProcess,
};

#[derive(Serialize)]
pub(super) struct Memory {
    pub working_set_bytes: u64,
    pub peak_working_set_bytes: u64,
    pub private_bytes: u64,
    pub peak_private_bytes: u64,
}

pub(super) fn process_memory() -> windows::core::Result<Memory> {
    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    counters.cb = size_of_val(&counters) as u32;
    // SAFETY: The current process pseudo-handle is valid, and cb specifies the
    // full size of the writable extended counter structure passed to PSAPI.
    unsafe {
        GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut counters).cast(), counters.cb)?;
    }
    Ok(Memory {
        working_set_bytes: counters.WorkingSetSize as u64,
        peak_working_set_bytes: counters.PeakWorkingSetSize as u64,
        private_bytes: counters.PrivateUsage as u64,
        peak_private_bytes: counters.PeakPagefileUsage as u64,
    })
}
