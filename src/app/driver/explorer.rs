use super::{ExplorerChange, SplitDriver, UiDriver, window};
use crate::{
    actions::{
        NativeExecutor,
        contract::{Action, ActionError, ExplorerCommand, Receipt, Route},
    },
    uia::{
        NativeUi, NativeUiEvents,
        contract::{ElementRef, Snapshot, UiEvent},
    },
};
use std::{
    fs,
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    time::Duration,
};
use windows::{
    Win32::{
        Foundation::{HANDLE, HWND},
        Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FindClose, FindFirstFileW,
            GetFileInformationByHandle, MOVEFILE_REPLACE_EXISTING, MoveFileExW, WIN32_FIND_DATAW,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance,
            CoInitializeEx, CoUninitialize,
        },
        UI::{
            Shell::{
                FOF_ALLOWUNDO, FOF_NO_CONNECTED_ELEMENTS, FOF_NOERRORUI, FOFX_ADDUNDORECORD,
                FOFX_EARLYFAILURE, FileOperation, Folder2, IFileOperation, IShellFolderViewDual,
                IShellItem, IShellWindows, IWebBrowserApp, SHCreateItemFromParsingName,
                ShellWindows,
            },
            WindowsAndMessaging::GetClassNameW,
        },
    },
    core::{Interface, PCWSTR},
};

pub(super) struct Desktop {
    pub(super) inner: SplitDriver<NativeUi, NativeUiEvents, NativeExecutor>,
    pub(super) window: HWND,
    pub(super) dialogs_before: Option<Vec<isize>>,
}

impl UiDriver for Desktop {
    fn label(&self) -> &str {
        self.inner.label()
    }

    fn snapshot(&mut self) -> Snapshot {
        self.inner.snapshot()
    }

    fn value(&mut self, element: ElementRef) -> Option<String> {
        self.inner.value(element)
    }

    fn is_save_file_name(&mut self, element: ElementRef) -> bool {
        self.inner.is_save_file_name(element)
    }

    fn focus_is_password(&mut self) -> Option<bool> {
        self.inner.focus_is_password()
    }

    fn discard_pending(&mut self) {
        self.inner.discard_pending()
    }

    fn next_event(&mut self, timeout: Duration) -> Option<UiEvent> {
        self.inner.next_event(timeout)
    }

    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError> {
        self.inner.execute(action, route)
    }

    fn before_action(&mut self, action: &Action) {
        self.dialogs_before =
            window::can_open_dialog(&action.operation).then(|| window::dialogs_of(self.window));
    }

    fn follow_dialog(&mut self) -> Option<String> {
        let before = self.dialogs_before.take()?;
        let (dialog, title) = window::opened_dialog(self.window, &before, window::DIALOG_WAIT)?;
        let (reader, events, executor) = NativeUi::for_window(dialog).ok()?;
        self.inner = SplitDriver::new(self.inner.label().to_owned(), reader, events, executor);
        self.window = dialog;
        Some(title)
    }

    fn explorer_folder(&mut self) -> Option<PathBuf> {
        folder(self.window)
    }

    fn gestures(&mut self) -> Option<&mut dyn crate::actions::gesture::GestureExecutor> {
        Some(&mut self.inner.actions)
    }

    fn execute_explorer(&mut self, change: &ExplorerChange) -> Result<bool, ActionError> {
        if self.explorer_folder().as_ref() != Some(&change.directory)
            || ExplorerChange::prepare(change.directory.clone(), change.command.clone())? != *change
        {
            return Err(ActionError::StaleTarget);
        }
        if change.collision {
            replace_file(
                change.source.as_deref().ok_or(ActionError::Unavailable)?,
                &change.destination,
            )?;
        } else if !run_shell_change(self.window, change)? {
            return Ok(false);
        }
        if change.case_only_rename {
            return Ok(Some(stored_name(&change.destination)?.as_os_str())
                == change.destination.file_name());
        }
        if let Some(source) = &change.source {
            Ok(
                matches!(fs::symlink_metadata(source), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
                    && fs::symlink_metadata(&change.destination).is_ok(),
            )
        } else {
            Ok(change.destination.is_dir())
        }
    }
}

fn run_shell_change(window: HWND, change: &ExplorerChange) -> Result<bool, ActionError> {
    let window = window.0 as isize;
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .spawn_scoped(scope, move || {
                let _apartment = ShellApartment::initialize()?;
                shell_change(HWND(window as *mut _), change).map_err(|_| ActionError::Unavailable)
            })
            .map_err(|_| ActionError::Unavailable)?
            .join()
            .map_err(|_| ActionError::Unavailable)?
    })
}

struct ShellApartment;

#[allow(unsafe_code)]
impl ShellApartment {
    fn initialize() -> Result<Self, ActionError> {
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .map_err(|_| ActionError::Unavailable)?;
        Ok(Self)
    }
}

#[allow(unsafe_code)]
impl Drop for ShellApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn wide(value: &std::ffi::OsStr) -> Vec<u16> {
    value.encode_wide().chain([0]).collect()
}

#[allow(unsafe_code)]
pub(super) fn stored_name(path: &Path) -> Result<std::ffi::OsString, ActionError> {
    let path = wide(path.as_os_str());
    let mut data = WIN32_FIND_DATAW::default();
    let handle = unsafe { FindFirstFileW(PCWSTR(path.as_ptr()), &mut data) }
        .map_err(|_| ActionError::Unavailable)?;
    unsafe { FindClose(handle) }.map_err(|_| ActionError::Unavailable)?;
    let end = data
        .cFileName
        .iter()
        .position(|&unit| unit == 0)
        .ok_or(ActionError::Unavailable)?;
    Ok(std::ffi::OsString::from_wide(&data.cFileName[..end]))
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct FileIdentity {
    volume: u32,
    index: (u32, u32),
    created: (u32, u32),
}

#[allow(unsafe_code)]
pub(super) fn file_identity(path: &Path) -> Result<FileIdentity, ActionError> {
    let file = fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(path)
        .map_err(|_| ActionError::Unavailable)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }
        .map_err(|_| ActionError::Unavailable)?;
    Ok(FileIdentity {
        volume: info.dwVolumeSerialNumber,
        index: (info.nFileIndexHigh, info.nFileIndexLow),
        created: (
            info.ftCreationTime.dwHighDateTime,
            info.ftCreationTime.dwLowDateTime,
        ),
    })
}

#[allow(unsafe_code)]
fn replace_file(source: &Path, destination: &Path) -> Result<(), ActionError> {
    let (source, destination) = (wide(source.as_os_str()), wide(destination.as_os_str()));
    unsafe {
        MoveFileExW(
            PCWSTR(source.as_ptr()),
            PCWSTR(destination.as_ptr()),
            MOVEFILE_REPLACE_EXISTING,
        )
    }
    .map_err(|_| ActionError::Unavailable)
}

#[allow(unsafe_code)]
fn shell_change(window: HWND, change: &ExplorerChange) -> windows::core::Result<bool> {
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
    let item = |path: &Path| {
        let path = wide(path.as_os_str());
        unsafe { SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(path.as_ptr()), None) }
    };
    let parent = item(change.destination.parent().unwrap())?;
    let name = wide(change.destination.file_name().unwrap());
    let name = PCWSTR(name.as_ptr());
    unsafe {
        let operation: IFileOperation =
            CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        operation.SetOwnerWindow(window)?;
        operation.SetOperationFlags(
            FOF_ALLOWUNDO
                | FOFX_ADDUNDORECORD
                | FOF_NO_CONNECTED_ELEMENTS
                | FOF_NOERRORUI
                | FOFX_EARLYFAILURE,
        )?;
        match (&change.command, &change.source) {
            (ExplorerCommand::CreateFolder(_), None) => operation.NewItem(
                &parent,
                FILE_ATTRIBUTE_DIRECTORY.0,
                name,
                PCWSTR::null(),
                None,
            )?,
            (ExplorerCommand::Rename { .. }, Some(source)) => {
                operation.RenameItem(&item(source)?, name, None)?
            }
            (ExplorerCommand::Move { .. }, Some(source)) => {
                operation.MoveItem(&item(source)?, &parent, name, None)?
            }
            _ => return Ok(false),
        }
        operation.PerformOperations()?;
        Ok(!operation.GetAnyOperationsAborted()?.as_bool())
    }
}

#[allow(unsafe_code)]
fn folder(window: HWND) -> Option<PathBuf> {
    let mut class = [0; 32];
    let len = unsafe { GetClassNameW(window, &mut class) } as usize;
    if !matches!(
        String::from_utf16_lossy(class.get(..len)?).as_str(),
        "CabinetWClass" | "ExploreWClass"
    ) {
        return None;
    }
    let windows: IShellWindows =
        unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER) }.ok()?;
    let mut matches = 0;
    let mut path = None;
    for index in 0..unsafe { windows.Count() }.ok()? {
        let Ok(browser) =
            unsafe { windows.Item(&index.into()) }.and_then(|item| item.cast::<IWebBrowserApp>())
        else {
            continue;
        };
        if unsafe { browser.HWND() }.ok().map(|hwnd| hwnd.0) != Some(window.0 as isize) {
            continue;
        }
        matches += 1;
        if matches > 1 {
            return None;
        }
        let view: IShellFolderViewDual = unsafe { browser.Document() }.ok()?.cast().ok()?;
        let folder: Folder2 = unsafe { view.Folder() }.ok()?.cast().ok()?;
        let item = unsafe { folder.Self_() }.ok()?;
        if !unsafe { item.IsFileSystem() }.ok()?.as_bool() {
            return None;
        }
        let current = PathBuf::from(unsafe { item.Path() }.ok()?.to_string());
        if current.is_absolute() {
            path = Some(current);
        }
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_does_not_require_read_access_to_file_contents() {
        let path =
            std::env::temp_dir().join(format!("howlpc-file-identity-{}", std::process::id()));
        let writer = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let cannot_read = fs::File::open(&path).is_err();
        let identity = file_identity(&path);
        drop(writer);
        fs::remove_file(path).unwrap();
        assert!(cannot_read);
        assert!(identity.is_ok());
    }
}
