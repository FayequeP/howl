use super::{catalog::ModelSpec, error::LocalModelError};

/// Physical memory, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Memory {
    pub total: u64,
    pub available: u64,
}

/// Refuse to start `model` unless enough physical memory is free now.
/// Unknown memory refuses too.
pub fn check_memory(model: &ModelSpec, memory: Option<Memory>) -> Result<(), LocalModelError> {
    let memory = memory.ok_or(LocalModelError::MemoryUnknown)?;
    if memory.available < model.min_available {
        return Err(LocalModelError::NotEnoughMemory {
            model: model.name.to_owned(),
            needed: model.min_available,
            available: memory.available,
        });
    }
    Ok(())
}

/// This PC's memory, or `None` when it cannot be read.
pub fn system_memory() -> Option<Memory> {
    imp::system_memory()
}

#[cfg(windows)]
mod imp {
    use super::Memory;
    use windows::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};

    #[allow(unsafe_code)]
    pub fn system_memory() -> Option<Memory> {
        let size = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
        let mut info = PERFORMANCE_INFORMATION {
            cb: size,
            ..Default::default()
        };
        // SAFETY: `info` is a valid, writable PERFORMANCE_INFORMATION of `size` bytes.
        unsafe { GetPerformanceInfo(&mut info, size) }.ok()?;
        let page = info.PageSize as u64;
        Some(Memory {
            total: info.PhysicalTotal as u64 * page,
            available: info.PhysicalAvailable as u64 * page,
        })
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::Memory;

    pub fn system_memory() -> Option<Memory> {
        parse_meminfo(&std::fs::read_to_string("/proc/meminfo").ok()?)
    }

    pub(super) fn parse_meminfo(text: &str) -> Option<Memory> {
        let field = |name: &str| -> Option<u64> {
            let line = text.lines().find(|line| line.starts_with(name))?;
            let kib: u64 = line[name.len()..]
                .trim()
                .trim_end_matches("kB")
                .trim()
                .parse()
                .ok()?;
            Some(kib * 1024)
        };
        Some(Memory {
            total: field("MemTotal:")?,
            available: field("MemAvailable:")?,
        })
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::Memory;

    pub fn system_memory() -> Option<Memory> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::catalog::{GIB, MIB, QWEN3_5_2B, QWEN3_5_4B};

    #[test]
    fn a_model_that_does_not_fit_in_free_memory_is_refused() {
        let four_gb_pc = Memory {
            total: 4 * GIB,
            available: 2 * GIB,
        };
        assert_eq!(
            check_memory(&QWEN3_5_4B, Some(four_gb_pc)),
            Err(LocalModelError::NotEnoughMemory {
                model: "Qwen3.5-4B".into(),
                needed: 3584 * MIB,
                available: 2 * GIB,
            })
        );
        assert_eq!(check_memory(&QWEN3_5_2B, Some(four_gb_pc)), Ok(()));
        let message = check_memory(&QWEN3_5_4B, Some(four_gb_pc))
            .unwrap_err()
            .to_string();
        assert!(message.contains("3584 MB"), "{message}");
        assert!(message.contains("2048 MB"), "{message}");
    }

    #[test]
    fn unknown_memory_refuses_to_start() {
        assert_eq!(
            check_memory(&QWEN3_5_2B, None),
            Err(LocalModelError::MemoryUnknown)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reads_linux_meminfo() {
        let text = "MemTotal:        8000000 kB\nMemFree:  10 kB\nMemAvailable:    4000000 kB\n";
        assert_eq!(
            imp::parse_meminfo(text),
            Some(Memory {
                total: 8_000_000 * 1024,
                available: 4_000_000 * 1024,
            })
        );
    }

    #[test]
    fn reads_this_machines_memory() {
        if cfg!(any(windows, target_os = "linux")) {
            let memory = system_memory().expect("memory is readable");
            assert!(memory.total > 0 && memory.available <= memory.total);
        }
    }
}
