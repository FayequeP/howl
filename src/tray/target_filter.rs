//! Platform-independent filtering for desktop target windows.
//!
//! Excludes Windows shell, DWM-cloaked UWP/XAML host windows (such as
//! `Windows Input Experience`), non-activatable HUDs, and Zipline's own windows
//! so push-to-talk targets the user's real foreground/topmost app window.

pub const EX_STYLE_TOOLWINDOW: u32 = 0x0000_0080;
pub const EX_STYLE_NOACTIVATE: u32 = 0x0800_0000;

const IGNORED_CLASSES: &[&str] = &[
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "NotifyIconOverflowWindow",
    "TopLevelWindowForOverflowXamlIsland",
    "Progman",
    "WorkerW",
    "ZiplineTrayInstanceWindow",
    "ZiplineActionHint",
    "Windows.UI.Core.CoreWindow",
    "Shell_InputSwitchTopLevelWindow",
    "Xaml_WindowedPopupClass",
    "ForegroundStaging",
    "EdgeUiInputTopWndClass",
    "NativeHWNDHost",
    "Internet Explorer_Hidden",
    "MultitaskingViewFrame",
];

const IGNORED_TITLES: &[&str] = &[
    "Windows Input Experience",
    "Microsoft Text Input Application",
    "Program Manager",
    "Windows Default Lock Screen",
    "PopupHost",
];

/// Return the display title if a top-level window with the given metadata is a
/// usable user application target, or `None` if it should be skipped.
pub fn resolve_target_title(
    class: &str,
    title: Option<&str>,
    ex_style: u32,
    cloaked: u32,
    require_title: bool,
) -> Option<String> {
    if cloaked != 0 {
        return None;
    }
    if (ex_style & (EX_STYLE_TOOLWINDOW | EX_STYLE_NOACTIVATE)) != 0 {
        return None;
    }
    let class = class.trim();
    if IGNORED_CLASSES
        .iter()
        .any(|ignored| ignored.eq_ignore_ascii_case(class))
    {
        return None;
    }
    let title = title.map(str::trim).filter(|t| !t.is_empty());
    if let Some(title) = title
        && IGNORED_TITLES
            .iter()
            .any(|ignored| ignored.eq_ignore_ascii_case(title))
    {
        return None;
    }
    match title {
        Some(title) => Some(title.to_string()),
        None if require_title => None,
        None if !class.is_empty() => Some(class.to_string()),
        None => Some("Active window".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skips_windows_input_experience_and_cloaked_shell_hosts() {
        // Windows 11 TextInputHost sits above real apps in Z-order with IsWindowVisible=true
        // and DWMWA_CLOAKED != 0; reject it whether cloaked or uncloaked.
        assert_eq!(
            resolve_target_title(
                "Windows.UI.Core.CoreWindow",
                Some("Windows Input Experience"),
                0,
                1,
                true,
            ),
            None
        );
        assert_eq!(
            resolve_target_title(
                "Windows.UI.Core.CoreWindow",
                Some("Windows Input Experience"),
                0,
                0,
                false,
            ),
            None
        );
        assert_eq!(
            resolve_target_title(
                "ApplicationFrameWindow",
                Some("Microsoft Text Input Application"),
                0,
                0,
                true,
            ),
            None
        );
        // Any DWM-cloaked window (suspended UWP app or window on another virtual desktop) is skipped.
        assert_eq!(
            resolve_target_title("ApplicationFrameWindow", Some("Settings"), 0, 2, true),
            None
        );
        // Non-activatable overlays and tool windows are skipped.
        assert_eq!(
            resolve_target_title(
                "Notepad",
                Some("Untitled - Notepad"),
                EX_STYLE_NOACTIVATE,
                0,
                false
            ),
            None
        );
        assert_eq!(
            resolve_target_title(
                "Notepad",
                Some("Untitled - Notepad"),
                EX_STYLE_TOOLWINDOW,
                0,
                false
            ),
            None
        );
    }

    #[test]
    fn accepts_real_app_windows_including_notepad_and_uwp_frames() {
        assert_eq!(
            resolve_target_title("Notepad", Some("Untitled - Notepad"), 0, 0, true),
            Some("Untitled - Notepad".into())
        );
        assert_eq!(
            resolve_target_title("ApplicationFrameWindow", Some("Calculator"), 0, 0, true),
            Some("Calculator".into())
        );
        assert_eq!(
            resolve_target_title("Chrome_WidgetWin_1", Some("Zipline - Chrome"), 0, 0, false),
            Some("Zipline - Chrome".into())
        );
    }
}
