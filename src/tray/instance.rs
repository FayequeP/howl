use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, GetLastError, HANDLE, SetLastError,
        },
        System::Threading::CreateMutexW,
    },
    core::{HSTRING, PCWSTR, Result},
};

pub struct Instance(HANDLE);

impl Instance {
    pub fn claim(name: &str) -> Result<Option<Self>> {
        let name = HSTRING::from(name);
        unsafe {
            SetLastError(ERROR_SUCCESS);
            let guard = Self(CreateMutexW(None, false, PCWSTR(name.as_ptr()))?);
            if GetLastError() == ERROR_ALREADY_EXISTS {
                return Ok(None);
            }
            Ok(Some(guard))
        }
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_instance_can_claim_the_name_until_it_exits() -> Result<()> {
        let name = format!("Local\\Zipline.Tray.Test.{}", std::process::id());
        let first = Instance::claim(&name)?.expect("first launch claims the name");
        assert!(Instance::claim(&name)?.is_none());
        drop(first);
        assert!(Instance::claim(&name)?.is_some());
        Ok(())
    }
}
