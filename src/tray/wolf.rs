//! Which wolf the tray shows, and which wolf art it loads.

use crate::push_to_talk::Status;
use howlpc::{
    core::contract::StepOutcome, overlay::contract::WolfState, verification::contract::Verification,
};
use std::path::{Path, PathBuf};

/// The notification-area wolf for a light or a dark taskbar.
pub fn tray_icon_name(light_taskbar: bool) -> &'static str {
    if light_taskbar {
        "tray-light.ico"
    } else {
        "tray-dark.ico"
    }
}

/// The installer puts the wolf art next to the tray executable.
pub fn art_path(exe: &Path, name: &str) -> Option<PathBuf> {
    exe.parent().map(|dir| dir.join(name))
}

/// The wolf for how a request ended. An unverified "Sent to ..." result, a request
/// that needs more input and one that never acted keep the idle wolf, so only an
/// observed change shows Done. A guide answer keeps pointing at what it outlined.
pub fn finished(outcome: Option<StepOutcome>) -> WolfState {
    match outcome {
        Some(StepOutcome::Completed(Verification::Verified)) => WolfState::Done,
        Some(StepOutcome::Blocked | StepOutcome::Stopped | StepOutcome::PasswordField) => {
            WolfState::Stopped
        }
        Some(StepOutcome::ActionFailed(_)) => WolfState::Error,
        Some(StepOutcome::Shown) => WolfState::Targeting,
        Some(
            StepOutcome::Completed(Verification::Unknown)
            | StepOutcome::Skipped
            | StepOutcome::NeedsConfirmation(_)
            | StepOutcome::Unmatched
            | StepOutcome::Ambiguous
            | StepOutcome::UnreadWindow,
        )
        | None => WolfState::Idle,
    }
}

/// The wolf to show with the hint for `status`. `ended` is the wolf the tray chose
/// when the request stopped for input: asking while the confirmation box is open,
/// not confirmed after the user declined, or how it finished.
pub fn shown(status: Status, has_target: bool, ended: WolfState) -> WolfState {
    match status {
        Status::Listening => WolfState::Listening,
        Status::Working if has_target => WolfState::Targeting,
        Status::Working => WolfState::Working,
        Status::Done => WolfState::Done,
        Status::NeedsInput => ended,
        Status::Hidden | Status::Starting | Status::Typing => WolfState::Idle,
    }
}

/// Loads wolf art installed next to the tray at `size` pixels square (0 for the
/// system's default icon size), or `None` when the file is missing or unreadable.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn load_icon(name: &str, size: i32) -> Option<windows::Win32::UI::WindowsAndMessaging::HICON> {
    use windows::{
        Win32::UI::WindowsAndMessaging::{
            HICON, IMAGE_ICON, LR_DEFAULTSIZE, LR_LOADFROMFILE, LoadImageW,
        },
        core::HSTRING,
    };
    let exe = std::env::current_exe().ok()?;
    let path = HSTRING::from(art_path(&exe, name)?.as_os_str());
    let flags = if size == 0 {
        LR_LOADFROMFILE | LR_DEFAULTSIZE
    } else {
        LR_LOADFROMFILE
    };
    let handle = unsafe { LoadImageW(None, &path, IMAGE_ICON, size, size, flags) }.ok()?;
    Some(HICON(handle.0))
}

/// Whether the taskbar uses the light theme. A missing value means dark, as on a
/// default Windows 10 and 11 install.
#[cfg(windows)]
#[allow(unsafe_code)]
pub fn light_taskbar() -> bool {
    use windows::{
        Win32::{
            Foundation::ERROR_SUCCESS,
            System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
        },
        core::w,
    };
    let mut data = 0u32;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut size),
        )
    };
    status == ERROR_SUCCESS && data == 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use howlpc::{actions::contract::ActionError, safety::contract::Impact};

    #[test]
    fn picks_the_tray_icon_for_the_taskbar_theme_next_to_the_app() {
        let exe = Path::new("C:/Program Files/HowlPC/howl-tray.exe");
        assert_eq!(
            art_path(exe, tray_icon_name(true)),
            Some(PathBuf::from("C:/Program Files/HowlPC/tray-light.ico"))
        );
        assert_eq!(
            art_path(exe, tray_icon_name(false)),
            Some(PathBuf::from("C:/Program Files/HowlPC/tray-dark.ico"))
        );
        for name in [tray_icon_name(true), tray_icon_name(false), "app-icon.ico"] {
            let art = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("assets/brand/windows")
                .join(name);
            assert!(art.is_file(), "{} is missing", art.display());
        }
    }

    #[test]
    fn only_a_verified_result_is_done_and_unverified_results_stay_idle() {
        let cases = [
            (
                Some(StepOutcome::Completed(Verification::Verified)),
                WolfState::Done,
            ),
            (
                Some(StepOutcome::Completed(Verification::Unknown)),
                WolfState::Idle,
            ),
            (Some(StepOutcome::Blocked), WolfState::Stopped),
            (Some(StepOutcome::Stopped), WolfState::Stopped),
            (
                Some(StepOutcome::ActionFailed(ActionError::Unavailable)),
                WolfState::Error,
            ),
            (Some(StepOutcome::Unmatched), WolfState::Idle),
            (Some(StepOutcome::Ambiguous), WolfState::Idle),
            (Some(StepOutcome::Shown), WolfState::Targeting),
            (
                Some(StepOutcome::NeedsConfirmation(Impact::Delete)),
                WolfState::Idle,
            ),
            (None, WolfState::Idle),
        ];
        for (outcome, wolf) in cases {
            assert_eq!(finished(outcome), wolf, "{outcome:?}");
            assert_ne!(finished(outcome), WolfState::NotConfirmed, "{outcome:?}");
        }
    }

    #[test]
    fn the_shown_wolf_follows_the_push_to_talk_status() {
        assert_eq!(
            shown(Status::Listening, false, WolfState::Error),
            WolfState::Listening
        );
        assert_eq!(
            shown(Status::Working, true, WolfState::Idle),
            WolfState::Targeting
        );
        assert_eq!(
            shown(Status::Working, false, WolfState::Idle),
            WolfState::Working
        );
        assert_eq!(shown(Status::Done, false, WolfState::Idle), WolfState::Done);
        for ended in [
            WolfState::Asking,
            WolfState::NotConfirmed,
            WolfState::Stopped,
            WolfState::Error,
            WolfState::Idle,
        ] {
            assert_eq!(shown(Status::NeedsInput, true, ended), ended);
        }
    }
}
