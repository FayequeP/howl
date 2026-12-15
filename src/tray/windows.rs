use crate::{
    instance::Instance,
    live::{self, TargetWindow},
    push_to_talk::{Event, Status},
    shell::{self, ConfirmationDetail, MODES, PendingClarification},
    voice::{HoldMode, Request, Worker},
};
use std::{
    env,
    mem::size_of,
    path::PathBuf,
    sync::{
        OnceLock,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{COLORREF, E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{
            CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_WINDOW, COLOR_WINDOWTEXT, CreateFontW,
            DEFAULT_CHARSET, DEFAULT_PITCH, DeleteObject, FW_NORMAL, FW_SEMIBOLD, GetSysColor,
            GetSysColorBrush, HDC, HFONT, OUT_DEFAULT_PRECIS, SetBkColor, SetTextColor,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::GetDpiForSystem,
            Input::KeyboardAndMouse::{
                MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, SetFocus, UnregisterHotKey,
                VK_ESCAPE, VK_SPACE,
            },
            Shell::{
                NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_SETVERSION,
                NIN_SELECT, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, Shell_NotifyIconW,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{Error, PCWSTR, Result, w},
};
use zipline::{
    actions::contract::Operation,
    overlay::{WindowsOverlay, contract::Overlay},
};

const INSTANCE_NAME: &str = "Local\\Zipline.Tray";
const CLASS: PCWSTR = w!("ZiplineTrayInstanceWindow");
const COMMAND_TITLE: PCWSTR = w!("Zipline");
const STARTUP_TIMEOUT: Duration = Duration::from_secs(2);
const STARTUP_POLL: Duration = Duration::from_millis(25);
const TRAY_CALLBACK: u32 = WM_APP + 1;
const TRAY_EVENT: u32 = WM_APP + 2;
const CONTROL_EVENT: u32 = WM_APP + 3;
const RESTORE_TRAY: u32 = WM_APP + 4;
const COMMAND_DONE: u32 = WM_APP + 5;
const HOTKEY: i32 = 1;
const VOICE_TIMER: usize = 1;
const SETTINGS: usize = 102;
const SAVE: usize = 103;
const OPEN: usize = 104;
const EXIT: usize = 105;
const TALK: usize = 106;
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
const FRAME: WINDOW_STYLE = WINDOW_STYLE(WS_CAPTION.0 | WS_SYSMENU.0);
const FRAME_EX: WINDOW_EX_STYLE = WS_EX_TOOLWINDOW;
static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();

pub fn run() {
    // All handles and the message pump belong to this thread.
    unsafe {
        if let Err(error) = start() {
            let text = wide(&format!(
                "Zipline could not run the tray app.\r\n\r\n{error}"
            ));
            MessageBoxW(
                None,
                PCWSTR(text.as_ptr()),
                w!("Zipline"),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

fn start() -> Result<()> {
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        if let Some(_instance) = Instance::claim(INSTANCE_NAME)? {
            unsafe {
                let _ = SetProcessDPIAware();
                return App::new().and_then(|app| app.pump());
            }
        }
        if activate_running_instance() {
            return Ok(());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        thread::sleep(STARTUP_POLL.min(remaining));
    }
}

fn activate_running_instance() -> bool {
    unsafe {
        let Ok(window) = FindWindowW(CLASS, COMMAND_TITLE) else {
            return false;
        };
        let mut pid = 0;
        if GetWindowThreadProcessId(window, Some(&mut pid)) == 0 {
            return false;
        }
        let popup = GetLastActivePopup(window);
        if popup != window
            && IsWindowVisible(popup).as_bool()
            && SetForegroundWindow(popup).as_bool()
        {
            return true;
        }
        let _ = AllowSetForegroundWindow(pid);
        PostMessageW(Some(window), CONTROL_EVENT, WPARAM(OPEN), LPARAM(0)).is_ok()
    }
}

struct ApprovedReply {
    target: TargetWindow,
    result: shell::StepResult,
}

struct App {
    command: HWND,
    settings: HWND,
    target_label: HWND,
    talk_button: HWND,
    result: HWND,
    provider: HWND,
    settings_status: HWND,
    preference_path: Option<PathBuf>,
    tray: NOTIFYICONDATAW,
    hotkey: bool,
    voice: Option<Worker>,
    overlay: Option<WindowsOverlay>,
    voice_status: Status,
    voice_hint_detail: Option<String>,
    hide_hint_at: Option<Instant>,
    target: Option<TargetWindow>,
    pending_clarification: Option<(isize, PendingClarification)>,
    approved_rx: Option<Receiver<ApprovedReply>>,
    _fonts: Fonts,
}

impl App {
    unsafe fn new() -> Result<Self> {
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let icon = LoadIconW(None, IDI_APPLICATION)?;
            let _ = TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
            let window_class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                hIcon: icon,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                lpszClassName: CLASS,
                ..Default::default()
            };
            if RegisterClassW(&window_class) == 0 {
                return Err(Error::from_thread());
            }

            let layout = Layout {
                instance,
                dpi: GetDpiForSystem() as i32,
            };
            let fonts = Fonts {
                body: layout.font(16, FW_NORMAL.0 as i32),
                heading: layout.font(26, FW_SEMIBOLD.0 as i32),
            };
            let (command, settings) = (
                layout.window(COMMAND_TITLE, 224)?,
                layout.window(w!("Zipline · Provider settings"), 270)?,
            );
            let hotkey = RegisterHotKey(
                Some(command),
                HOTKEY,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                VK_SPACE.0.into(),
            )
            .is_ok();

            layout.label(command, w!("Zipline"), [24, 16, 472, 34], fonts.heading)?;
            let target_label = layout.label(
                command,
                w!("Target: active desktop window"),
                [24, 54, 472, 22],
                fonts.body,
            )?;
            let talk_button = layout.button(
                command,
                w!("&Push to talk (Ctrl+Alt+Space)"),
                [24, 86, 472, 36],
                TALK,
                fonts.body,
                true,
            )?;
            let result = layout.label(
                command,
                w!("Hold Ctrl+Alt+Space or click Push to talk, then speak a command."),
                [24, 132, 472, 42],
                fonts.body,
            )?;
            let shortcut = if hotkey {
                w!("Hold Ctrl+Alt+Space anywhere to talk.")
            } else {
                w!("Shortcut unavailable. Use Push to talk.")
            };
            layout.label(command, shortcut, [24, 188, 336, 21], fonts.body)?;
            layout.button(
                command,
                w!("&Provider settings"),
                [365, 182, 131, 28],
                SETTINGS,
                fonts.body,
                false,
            )?;

            layout.label(
                settings,
                w!("Provider settings"),
                [24, 18, 472, 35],
                fonts.heading,
            )?;
            layout.label(
                settings,
                w!("Zipline currently runs with rules only. Optional providers are not connected."),
                [24, 61, 472, 42],
                fonts.body,
            )?;
            layout.label(
                settings,
                w!("&Preferred provider"),
                [24, 109, 472, 22],
                fonts.body,
            )?;
            let provider = layout.control(
                settings,
                w!("COMBOBOX"),
                w!(""),
                WINDOW_EX_STYLE(0),
                WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
                [24, 133, 472, 156],
                0,
                fonts.body,
            )?;
            for mode in MODES {
                let label = wide(shell::mode_label(mode));
                if SendMessageW(
                    provider,
                    CB_ADDSTRING,
                    None,
                    Some(LPARAM(label.as_ptr() as isize)),
                )
                .0 < 0
                {
                    return Err(Error::new(E_FAIL, "Could not populate providers."));
                }
            }
            layout.label(
                settings,
                w!("Saving a preference does not enable network requests or share data."),
                [24, 171, 472, 42],
                fonts.body,
            )?;
            let settings_status = layout.label(settings, w!(""), [24, 224, 326, 38], fonts.body)?;
            layout.button(
                settings,
                w!("&Save preference"),
                [366, 224, 130, 30],
                SAVE,
                fonts.body,
                true,
            )?;

            let mut tray = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: command,
                uID: 1,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
                uCallbackMessage: TRAY_CALLBACK,
                hIcon: icon,
                ..Default::default()
            };
            let tooltip = wide(if hotkey {
                "Zipline · Hold Ctrl+Alt+Space to talk"
            } else {
                "Zipline"
            });
            tray.szTip[..tooltip.len()].copy_from_slice(&tooltip);
            tray.Anonymous.uVersion = NOTIFYICON_VERSION_4;

            let app = Self {
                command,
                settings,
                target_label,
                talk_button,
                result,
                provider,
                settings_status,
                tray,
                hotkey,
                voice: None,
                overlay: None,
                voice_status: Status::default(),
                voice_hint_detail: None,
                hide_hint_at: None,
                target: None,
                pending_clarification: None,
                approved_rx: None,
                _fonts: fonts,
                preference_path: env::var_os("LOCALAPPDATA")
                    .map(|root| PathBuf::from(root).join("Zipline").join("provider")),
            };
            if !app.add_tray() {
                return Err(Error::new(
                    E_FAIL,
                    "Could not add the notification area icon.",
                ));
            }
            Ok(app)
        }
    }

    unsafe fn add_tray(&self) -> bool {
        unsafe {
            Shell_NotifyIconW(NIM_ADD, &self.tray).as_bool()
                && Shell_NotifyIconW(NIM_SETVERSION, &self.tray).as_bool()
        }
    }

    unsafe fn pump(mut self) -> Result<()> {
        unsafe {
            let mut msg = MSG::default();
            loop {
                match GetMessageW(&mut msg, None, 0, 0).0 {
                    -1 => return Err(Error::from_thread()),
                    0 => return Ok(()),
                    _ => {}
                }
                match msg.message {
                    WM_HOTKEY if msg.hwnd == self.command && msg.wParam.0 == HOTKEY as usize => {
                        self.start_voice(HoldMode::Hotkey);
                    }
                    WM_TIMER if msg.hwnd == self.command && msg.wParam.0 == VOICE_TIMER => {
                        self.poll_voice();
                    }
                    TRAY_EVENT if msg.hwnd == self.command => {
                        match (msg.lParam.0 as u32) & 0xffff {
                            NIN_SELECT | NIN_KEYSELECT => self.open_command(),
                            WM_CONTEXTMENU => {
                                let xy = msg.wParam.0;
                                self.menu(POINT {
                                    x: xy as i16 as i32,
                                    y: (xy >> 16) as i16 as i32,
                                })?;
                            }
                            _ => {}
                        }
                    }
                    RESTORE_TRAY if msg.hwnd == self.command => {
                        self.add_tray();
                    }
                    COMMAND_DONE if msg.hwnd == self.command => {
                        self.finish_approved();
                    }
                    CONTROL_EVENT => self.control_event(msg.wParam.0),
                    _ if self.keyboard(&msg) => {}
                    _ => {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
    }

    fn capture_target(&mut self) -> Option<TargetWindow> {
        let fresh = live::find_target_window(std::process::id());
        if let Some(target) = fresh {
            if self
                .pending_clarification
                .as_ref()
                .is_some_and(|(hwnd, _)| *hwnd != target.hwnd)
            {
                self.pending_clarification = None;
            }
            self.target = Some(target.clone());
            self.update_target_label();
            return Some(target);
        }
        if let Some(existing) = &mut self.target
            && existing.is_alive()
        {
            existing.title = existing.refreshed_title();
            let target = existing.clone();
            self.update_target_label();
            return Some(target);
        }
        self.target = None;
        self.pending_clarification = None;
        self.update_target_label();
        None
    }

    fn update_target_label(&self) {
        let text = match &self.target {
            Some(target) => format!("Target: {}", target.title),
            None => "Target: No active app window found.".into(),
        };
        unsafe { set_text(self.target_label, &text) };
    }

    fn pending_for(&self, hwnd: isize) -> Option<PendingClarification> {
        self.pending_clarification
            .as_ref()
            .filter(|(saved_hwnd, _)| *saved_hwnd == hwnd)
            .map(|(_, pending)| pending.clone())
    }

    fn start_voice(&mut self, hold_mode: HoldMode) {
        if hold_mode == HoldMode::Button && self.voice_status == Status::Listening {
            if let Some(voice) = &self.voice {
                voice.release_button();
            }
            return;
        }
        if !self.voice_status.update(Event::Pressed) {
            return;
        }
        let target = if hold_mode == HoldMode::Hotkey {
            self.capture_target()
        } else {
            self.target
                .clone()
                .filter(TargetWindow::is_alive)
                .or_else(|| self.capture_target())
        };
        let pending = target
            .as_ref()
            .and_then(|target| self.pending_for(target.hwnd));

        self.hide_hint_at = None;
        self.voice_hint_detail = None;
        if self.overlay.is_none() {
            self.overlay = WindowsOverlay::new().ok();
        }
        self.render_voice_status();

        if self.voice.is_none() {
            self.voice = Worker::new().ok();
        }
        let timer = unsafe { SetTimer(Some(self.command), VOICE_TIMER, 15, None) } != 0;
        let started = self.voice.as_ref().is_some_and(|worker| {
            worker.start(Request {
                target,
                pending,
                hold_mode,
            })
        });
        if !timer || !started {
            self.finish_voice_unavailable();
        }
    }

    fn poll_voice(&mut self) {
        if let Some(deadline) = self.hide_hint_at {
            if Instant::now() >= deadline {
                self.hide_hint_at = None;
                let _ = unsafe { KillTimer(Some(self.command), VOICE_TIMER) };
                if self.voice_status.update(Event::Dismissed) {
                    self.voice_hint_detail = None;
                    self.render_voice_status();
                }
            }
            return;
        }
        if let Some(voice) = &self.voice {
            match voice.update() {
                Ok(update) => {
                    if self.voice_status.update(update.event) {
                        if let Some(detail) = update.detail {
                            unsafe { set_text(self.result, &detail) };
                            self.voice_hint_detail = Some(detail);
                        }
                        if let Some(clarification) = update.clarification {
                            if let Some(target) = &update.target {
                                self.pending_clarification = Some((target.hwnd, clarification));
                            }
                        } else if matches!(self.voice_status, Status::Done | Status::NeedsInput) {
                            self.pending_clarification = None;
                        }
                        if let (Some(detail), Some(target)) = (update.confirmation, update.target) {
                            self.render_voice_status();
                            if unsafe { confirm(self.command, &target.title, &detail) } {
                                self.spawn_approved(target, detail);
                            } else {
                                let canceled = format!("Canceled \"{}\".", detail.target);
                                unsafe { set_text(self.result, &canceled) };
                                self.voice_hint_detail = Some(canceled);
                                self.render_voice_status();
                                self.schedule_hide(4);
                            }
                            return;
                        }
                        self.render_voice_status();
                        let duration = match self.voice_status {
                            Status::Done => 2,
                            Status::NeedsInput => 6,
                            _ => return,
                        };
                        self.schedule_hide(duration);
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.voice = None;
                    self.finish_voice_unavailable();
                }
                Err(TryRecvError::Empty) => {}
            }
        }
    }

    fn schedule_hide(&mut self, seconds: u64) {
        self.hide_hint_at = Some(Instant::now() + Duration::from_secs(seconds));
        let _ = unsafe { SetTimer(Some(self.command), VOICE_TIMER, seconds as u32 * 1000, None) };
    }

    fn spawn_approved(&mut self, target: TargetWindow, confirmed: ConfirmationDetail) {
        if self.approved_rx.is_some() {
            return;
        }
        unsafe { set_text(self.result, "Working...") };
        let (tx, rx) = mpsc::channel();
        let notify = self.command.0 as isize;
        self.approved_rx = Some(rx);
        thread::spawn(move || {
            let result = live::run_approved(&target, &confirmed);
            let _ = tx.send(ApprovedReply { target, result });
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(notify as *mut _)),
                    COMMAND_DONE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });
    }

    fn finish_approved(&mut self) {
        let Some(rx) = self.approved_rx.take() else {
            return;
        };
        let Ok(reply) = rx.try_recv() else {
            return;
        };
        if let Some(clarification) = reply.result.clarification {
            self.pending_clarification = Some((reply.target.hwnd, clarification));
        } else {
            self.pending_clarification = None;
        }
        if let Some(next_detail) = reply.result.confirmation {
            unsafe { set_text(self.result, &reply.result.message) };
            self.voice_hint_detail = Some(reply.result.message);
            self.render_voice_status();
            if unsafe { confirm(self.command, &reply.target.title, &next_detail) } {
                self.spawn_approved(reply.target, next_detail);
            } else {
                let canceled = format!("Canceled \"{}\".", next_detail.target);
                unsafe { set_text(self.result, &canceled) };
                self.voice_hint_detail = Some(canceled);
                self.render_voice_status();
                self.schedule_hide(4);
            }
            return;
        }
        unsafe { set_text(self.result, &reply.result.message) };
        self.voice_hint_detail = Some(reply.result.message);
        self.render_voice_status();
        self.schedule_hide(3);
    }

    fn finish_voice_unavailable(&mut self) {
        if self.voice_status.update(Event::Finished(None)) {
            let detail = "Voice capture unavailable. Check your microphone and Vosk setup.";
            unsafe { set_text(self.result, detail) };
            self.voice_hint_detail = Some(detail.into());
            self.render_voice_status();
            self.schedule_hide(6);
        }
    }

    fn render_voice_status(&mut self) {
        let button_label = match self.voice_status {
            Status::Listening => "Stop &listening (click when done)",
            Status::Working => "&Working...",
            _ => "&Push to talk (Ctrl+Alt+Space)",
        };
        unsafe { set_text(self.talk_button, button_label) };
        if let Some(overlay) = &mut self.overlay {
            if let Some(hint) = self.voice_status.hint(self.voice_hint_detail.as_deref()) {
                overlay.show(hint);
            } else {
                overlay.hide();
            }
        }
    }

    unsafe fn keyboard(&mut self, msg: &MSG) -> bool {
        unsafe {
            let foreground = GetForegroundWindow();
            if foreground != self.command && foreground != self.settings {
                return false;
            }
            if msg.message == WM_KEYDOWN {
                let combo_open = foreground == self.settings
                    && SendMessageW(self.provider, CB_GETDROPPEDSTATE, None, None).0 != 0;
                if !combo_open && msg.wParam.0 == VK_ESCAPE.0 as usize {
                    let _ = ShowWindow(foreground, SW_HIDE);
                    return true;
                }
            }
            IsDialogMessageW(foreground, msg).as_bool()
        }
    }

    unsafe fn menu(&mut self, at: POINT) -> Result<()> {
        unsafe {
            self.capture_target();
            let menu = CreatePopupMenu()?;
            let selection: Result<usize> = (|| {
                AppendMenuW(menu, MF_STRING, TALK, w!("Push to talk (Ctrl+Alt+Space)"))?;
                AppendMenuW(menu, MF_STRING, OPEN, w!("Open Zipline"))?;
                AppendMenuW(menu, MF_STRING, SETTINGS, w!("Provider settings"))?;
                AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?;
                AppendMenuW(menu, MF_STRING, EXIT, w!("Quit Zipline"))?;
                let _ = SetForegroundWindow(self.command);
                let selection = TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                    at.x,
                    at.y,
                    None,
                    self.command,
                    None,
                );
                let _ = PostMessageW(Some(self.command), WM_NULL, WPARAM(0), LPARAM(0));
                Ok(selection.0 as usize)
            })();
            let _ = DestroyMenu(menu);
            self.control_event(selection?);
            Ok(())
        }
    }

    unsafe fn control_event(&mut self, id: usize) {
        unsafe {
            match id {
                TALK => self.start_voice(HoldMode::Button),
                OPEN => self.open_command(),
                SETTINGS => self.open_settings(),
                SAVE => self.save_settings(),
                EXIT => PostQuitMessage(0),
                _ => {}
            }
        }
    }

    unsafe fn open_command(&mut self) {
        unsafe {
            self.capture_target();
            show(self.command, self.talk_button);
        }
    }

    unsafe fn open_settings(&self) {
        unsafe {
            let Some((mode, status)) = shell::preference_on_open(
                IsWindowVisible(self.settings).as_bool(),
                self.preference_path.as_deref(),
            ) else {
                let _ = SetForegroundWindow(self.settings);
                return;
            };
            let selected = MODES.iter().position(|&choice| choice == mode).unwrap_or(0);
            SendMessageW(self.provider, CB_SETCURSEL, Some(WPARAM(selected)), None);
            set_text(self.settings_status, status);
            show(self.settings, self.provider);
        }
    }

    unsafe fn save_settings(&self) {
        unsafe {
            let selected = SendMessageW(self.provider, CB_GETCURSEL, None, None).0 as usize;
            let Some((&mode, path)) = MODES.get(selected).zip(self.preference_path.as_deref())
            else {
                set_text(self.settings_status, "Could not save preference.");
                return;
            };
            let status = if shell::save_preference(path, mode).is_ok() {
                "Preference saved. Rules only remains active."
            } else {
                "Could not save preference."
            };
            set_text(self.settings_status, status);
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.tray);
            if self.hotkey {
                let _ = UnregisterHotKey(Some(self.command), HOTKEY);
            }
            let _ = DestroyWindow(self.command);
            let _ = DestroyWindow(self.settings);
        }
    }
}

struct Fonts {
    body: HFONT,
    heading: HFONT,
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.body.into());
            let _ = DeleteObject(self.heading.into());
        }
    }
}

struct Layout {
    instance: HINSTANCE,
    dpi: i32,
}

impl Layout {
    fn scale(&self, value: i32) -> i32 {
        (value * self.dpi + 48) / 96
    }

    unsafe fn window(&self, title: PCWSTR, height: i32) -> Result<HWND> {
        unsafe {
            let mut frame = RECT {
                right: self.scale(520),
                bottom: self.scale(height),
                ..Default::default()
            };
            AdjustWindowRectEx(&mut frame, FRAME, false, FRAME_EX)?;
            let width = frame.right - frame.left;
            let height = frame.bottom - frame.top;
            let mut work = RECT::default();
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&mut work as *mut RECT).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )?;
            CreateWindowExW(
                FRAME_EX,
                CLASS,
                title,
                FRAME,
                work.left + ((work.right - work.left - width) / 2).max(0),
                work.top + ((work.bottom - work.top - height) / 2).max(0),
                width,
                height,
                None,
                None,
                Some(self.instance),
                None,
            )
        }
    }

    unsafe fn font(&self, height: i32, weight: i32) -> HFONT {
        unsafe {
            CreateFontW(
                -self.scale(height),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                DEFAULT_PITCH.0.into(),
                w!("Segoe UI"),
            )
        }
    }

    unsafe fn label(
        &self,
        parent: HWND,
        text: PCWSTR,
        rect: [i32; 4],
        font: HFONT,
    ) -> Result<HWND> {
        unsafe {
            self.control(
                parent,
                w!("STATIC"),
                text,
                WINDOW_EX_STYLE(0),
                WINDOW_STYLE(0),
                rect,
                0,
                font,
            )
        }
    }

    unsafe fn button(
        &self,
        parent: HWND,
        text: PCWSTR,
        rect: [i32; 4],
        id: usize,
        font: HFONT,
        default: bool,
    ) -> Result<HWND> {
        unsafe {
            let style = if default {
                BS_DEFPUSHBUTTON
            } else {
                BS_PUSHBUTTON
            };
            self.control(
                parent,
                w!("BUTTON"),
                text,
                WINDOW_EX_STYLE(0),
                WS_TABSTOP | WINDOW_STYLE(style as u32),
                rect,
                id,
                font,
            )
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn control(
        &self,
        parent: HWND,
        class: PCWSTR,
        text: PCWSTR,
        ex: WINDOW_EX_STYLE,
        style: WINDOW_STYLE,
        rect: [i32; 4],
        id: usize,
        font: HFONT,
    ) -> Result<HWND> {
        unsafe {
            let [x, y, width, height] = rect.map(|value| self.scale(value));
            let hwnd = CreateWindowExW(
                ex,
                class,
                text,
                WS_CHILD | WS_VISIBLE | style,
                x,
                y,
                width,
                height,
                Some(parent),
                Some(HMENU(id as *mut _)),
                Some(self.instance),
                None,
            )?;
            SendMessageW(
                hwnd,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
            Ok(hwnd)
        }
    }
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_CLOSE => {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            WM_CTLCOLORSTATIC => {
                let dc = HDC(wparam.0 as *mut _);
                SetTextColor(dc, COLORREF(GetSysColor(COLOR_WINDOWTEXT)));
                SetBkColor(dc, COLORREF(GetSysColor(COLOR_WINDOW)));
                return LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize);
            }
            DM_GETDEFID if GetDlgItem(Some(hwnd), SAVE as i32).is_ok() => {
                return LRESULT(((DC_HASDEFID as isize) << 16) | SAVE as isize);
            }
            WM_COMMAND if (wparam.0 >> 16) == BN_CLICKED as usize => {
                let _ = PostMessageW(
                    Some(hwnd),
                    CONTROL_EVENT,
                    WPARAM(wparam.0 & 0xffff),
                    LPARAM(0),
                );
            }
            TRAY_CALLBACK => {
                let _ = PostMessageW(Some(hwnd), TRAY_EVENT, wparam, lparam);
            }
            other if TASKBAR_CREATED.get() == Some(&other) && other != 0 => {
                let _ = PostMessageW(Some(hwnd), RESTORE_TRAY, WPARAM(0), LPARAM(0));
            }
            _ => return DefWindowProcW(hwnd, message, wparam, lparam),
        }
        LRESULT(0)
    }
}

unsafe fn show(window: HWND, focus: HWND) {
    unsafe {
        let _ = ShowWindow(window, SW_SHOW);
        let _ = SetForegroundWindow(window);
        let _ = SetFocus(Some(focus));
    }
}

unsafe fn confirm(owner: HWND, window_title: &str, prompt: &ConfirmationDetail) -> bool {
    unsafe {
        let operation = match prompt.operation {
            Operation::Invoke => "Activate",
            Operation::SetValue(_) => "Change value of",
            Operation::Toggle => "Toggle",
            Operation::Select => "Select",
            Operation::Scroll { .. } => "Scroll",
        };
        let message = wide(&format!(
            "{operation} “{}” in “{window_title}”?\r\n\r\nSafety category: {:?}. This will act on the live window.",
            prompt.target, prompt.impact
        ));
        MessageBoxW(
            Some(owner),
            PCWSTR(message.as_ptr()),
            w!("Zipline · Confirm action"),
            MB_OKCANCEL | MB_DEFBUTTON2 | MB_ICONWARNING,
        ) == IDOK
    }
}

unsafe fn set_text(window: HWND, value: &str) {
    unsafe {
        let value = wide(value);
        let _ = SetWindowTextW(window, PCWSTR(value.as_ptr()));
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_advertises_save_as_its_default_button() -> Result<()> {
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: CLASS,
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&class), 0);
            let layout = Layout { instance, dpi: 96 };
            let window = layout.window(w!("Zipline test"), 100)?;
            let before = SendMessageW(window, DM_GETDEFID, None, None);
            layout.button(
                window,
                w!("Save preference"),
                [8, 8, 130, 30],
                SAVE,
                HFONT::default(),
                true,
            )?;
            let after = SendMessageW(window, DM_GETDEFID, None, None);
            DestroyWindow(window)?;
            UnregisterClassW(CLASS, Some(instance))?;

            assert_eq!(before.0, 0);
            assert_eq!(after.0 & 0xffff, SAVE as isize);
            assert_eq!(after.0 >> 16, DC_HASDEFID as isize);
            Ok(())
        }
    }
}
