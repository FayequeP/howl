use super::{SplitDriver, UiDriver};
use crate::{
    actions::{
        NativeExecutor,
        contract::{Action, ActionError, Receipt, Route},
    },
    uia::{
        NativeUi, NativeUiEvents,
        contract::{Snapshot, UiEvent},
    },
};
use std::{path::PathBuf, time::Duration};
use windows::{
    Win32::{
        Foundation::HWND,
        System::Com::{CLSCTX_LOCAL_SERVER, CoCreateInstance},
        UI::{
            Shell::{Folder2, IShellFolderViewDual, IShellWindows, IWebBrowserApp, ShellWindows},
            WindowsAndMessaging::GetClassNameW,
        },
    },
    core::Interface,
};

pub(super) struct Desktop {
    pub(super) inner: SplitDriver<NativeUi, NativeUiEvents, NativeExecutor>,
    pub(super) window: HWND,
}

impl UiDriver for Desktop {
    fn label(&self) -> &str {
        self.inner.label()
    }

    fn snapshot(&mut self) -> Snapshot {
        self.inner.snapshot()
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

    fn explorer_folder(&mut self) -> Option<PathBuf> {
        folder(self.window)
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
