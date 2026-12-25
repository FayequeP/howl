use crate::{
    activity_log::{ActivityLog, Answer, Entry},
    app_window::{self, AppWindow, Event as AppEvent, Events as AppEvents, Status as AppStatus},
    correction::{self, CorrectionEnd, CorrectionLine, Hints, QUICK_COMMAND},
    demo_note::DemoNote,
    details,
    guide::Tour,
    instance::Instance,
    jobs::JobEnd,
    listen::{HandsFree, Heard},
    live::{self, TargetWindow},
    live_session::{self, Live, Questions, Session},
    log_view::{self, Command as SectionCommand},
    models_window, notes_window,
    open_mic::{self, OpenMic, ReplyMute},
    planner,
    push_to_talk::{DoubleTap, Event, Press, Status},
    reply_speech::{self, ReplyVoice, SpeakSetting, SpeakingWindow},
    run_view::{End, Ending, Runs},
    safety_controls::{
        CONFIRM_TIMEOUT, PAUSED_HINT, PauseHold, StopCheck, TaskControls,
        native::{self as safety, SafetyControls},
        question::{Kind, Question as Shown},
    },
    settings::Settings,
    shell::{self, ConfirmationDetail, PendingClarification},
    skills::{self as saved, MenuChoice},
    skills_confirm::{DeleteQuestion, SavedStepQuestion},
    voice::{self, Finished, HoldMode, Job, JobEvent, JobNotify, Request, UpdateKind, Worker},
    wizard::{
        self, DemoState, LaunchOptions, MicTestOutcome, PracticeState, VoiceDownloadState,
        WizardState, WizardStep,
    },
    wolf,
};
use howlpc::{
    actions::{FixtureExecutor, contract::Operation},
    core::contract::{SplitScope, StepOutcome},
    llm::server::SharedModel,
    overlay::{
        WindowsOverlay,
        contract::{GuideStep, Hint, HintKind, Overlay, TargetRect, WolfState},
    },
    uia::{
        FixtureUi,
        contract::{Bounds, Element, ElementRef, Role, Snapshot, TreeQuality},
    },
    verification::contract::Verification,
    voice::{
        handsfree::Mode as ListenMode,
        mic_check::{MicStatus, SPEECH_LEVEL_THRESHOLD},
        setup::{
            self, DownloadProgress, SetupError, VoiceInstallStatus, VoicePaths, default_voice_root,
            detect_configured_voice_install,
        },
        windows::{listen_until_released, probe_microphone, test_microphone_levels},
    },
};
use std::{
    cell::RefCell,
    env,
    mem::size_of,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicIsize, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};
use windows::{
    Win32::{
        Foundation::{COLORREF, E_FAIL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{
            CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, COLOR_WINDOW, COLOR_WINDOWTEXT, CreateFontW,
            DEFAULT_CHARSET, DEFAULT_PITCH, DeleteObject, FW_NORMAL, FW_SEMIBOLD, GetSysColor,
            GetSysColorBrush, HDC, HFONT, OUT_DEFAULT_PRECIS, SetBkColor, SetTextColor,
        },
        System::{LibraryLoader::GetModuleHandleW, SystemInformation::GetTickCount},
        UI::{
            Controls::{
                EM_LIMITTEXT, EM_SETSEL, ICC_PROGRESS_CLASS, INITCOMMONCONTROLSEX,
                InitCommonControlsEx, PBM_SETPOS, PBM_SETRANGE32, PROGRESS_CLASSW,
            },
            HiDpi::GetDpiForSystem,
            Input::KeyboardAndMouse::{
                EnableWindow, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, SetFocus,
                UnregisterHotKey, VK_ESCAPE, VK_SPACE,
            },
            Shell::{
                NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIIF_WARNING,
                NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_SELECT, NOTIFYICON_VERSION_4,
                NOTIFYICONDATAW, Shell_NotifyIconW, ShellExecuteW,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{Error, HSTRING, PCWSTR, Result, w},
};

const INSTANCE_NAME: &str = "Local\\HowlPC.Tray";
const CLASS: PCWSTR = w!("HowlPCTrayInstanceWindow");
const COMMAND_TITLE: PCWSTR = w!("Howl");
const WIZARD_TITLE: PCWSTR = w!("Howl · First-run setup");
const STARTUP_TIMEOUT: Duration = Duration::from_secs(2);
const STARTUP_POLL: Duration = Duration::from_millis(25);
const MIC_TEST_DURATION: Duration = Duration::from_secs(5);
const TRAY_CALLBACK: u32 = WM_APP + 1;
const TRAY_EVENT: u32 = WM_APP + 2;
const CONTROL_EVENT: u32 = WM_APP + 3;
const RESTORE_TRAY: u32 = WM_APP + 4;
/// A Howl Jr background job has news; the events wait in `App::job_rx`.
const JOB_EVENT: u32 = WM_APP + 5;
const WORKER_EVENT: u32 = WM_APP + 6;
const STOP_EVENT: u32 = WM_APP + 7;
/// The first Esc of a double tap, so the pill can say the second one stops.
const ESC_WAITING: u32 = WM_APP + 8;
/// The pill's Details link: open the app window on that run, given in wparam.
/// It must share its id with nothing: the safety controls use WM_APP + 9 to 14.
pub(super) const RUN_DETAILS: u32 = WM_APP + 20;
const HOTKEY: i32 = 1;
const STOP_WHILE_HELD_HOTKEY: i32 = 3;
/// A press of the shortcut released within this time opens the typed box instead of
/// being treated as push to talk.
const TAP_LIMIT: Duration = Duration::from_millis(350);
/// How often the tray looks at the open microphone when no command runs. The listener
/// thread hears a stop phrase itself, so this only picks up its reports.
const OPEN_MIC_POLL_MS: u32 = 250;
/// Shown while the hands-free microphone is open and nothing else is.
const OPEN_MIC_HINT: &str = "Mic open (hands-free). Speak, or press Esc twice to close it.";
/// How long a Live notice stays on screen, even when the tray is idle.
const NOTICE_LIMIT: Duration = Duration::from_secs(5);

/// The desktop overlay, made on first use.
fn new_overlay() -> Option<Box<dyn Overlay>> {
    WindowsOverlay::with_details(details::open_run_details)
        .ok()
        .map(|overlay| Box::new(overlay) as Box<dyn Overlay>)
}

/// What the listener hears: only a running command can hear a stop, and only an idle
/// open microphone hears instructions. Push-to-talk listening is neither, so saying
/// "stop" while holding the shortcut is still just an instruction.
fn listening_mode(working: bool, asking: bool, mic_open: bool) -> ListenMode {
    if working || asking {
        ListenMode::Stop
    } else if mic_open {
        ListenMode::Open
    } else {
        ListenMode::Off
    }
}

/// The stop watch a Live session hears with: the same exact stop rule, and every
/// other word offered to the running task as a correction.
fn live_listening_mode(mode: ListenMode, live: bool) -> ListenMode {
    if live && mode == ListenMode::Stop {
        ListenMode::Live
    } else {
        mode
    }
}

const STILL_WORKING: &str = "Still working on the last command. Press Esc twice to stop it.";
const CORRECTION_PROMPT: &str =
    "Type a correction for the running task, then press Enter. Esc closes this box.";
const LISTENING_FOR_CORRECTION: &str = "Listening for a correction...";
const TYPING_PROMPT: &str = "Type what to do, then press Enter. Esc closes this box.";
const VOICE_TIMER: usize = 1;
const SPEECH_TIMER: usize = 2;
/// The result hint's deadline, kept apart from the voice polling and the reply's
/// window so a hide never stops either from being polled.
const HINT_TIMER: usize = 3;
/// The reply mute's own short poll: a reply's end must be noticed within it, not
/// when the 8 s Esc-twice window fires.
const MUTE_TIMER: usize = 4;
/// The Live session's quiet limit: it ends Live when it fires.
const LIVE_TIMER: usize = 5;
/// Ends the "Press Esc again to stop" hint when the double-tap window does.
const ESC_TIMER: usize = 6;
const SETTINGS: usize = 102;
const OPEN: usize = 104;
/// "Open Howl" at the top of the tray menu: the app window.
const OPEN_HOWL: usize = 180;
const EXIT: usize = 105;
const TALK: usize = 106;
const SETUP: usize = 107;
const WINDOW_CLOSED: usize = 108;
const RUN: usize = 110;
const STOP: usize = 111;
const ACTIVITY_LOG: usize = 112;
const CLEAR_LOG: usize = 113;
const PREVIEW_FIRST: usize = 114;
const STOP_JOB: usize = 117;
const RUN_BACKGROUND: usize = 118;
const DRIVE_MODE: usize = 115;
const NOTES: usize = 116;
/// The run view's "Remember for next time...", with the run's id; not a menu item.
const REMEMBER: usize = 119;
const SPEAK_REPLIES: usize = 120;
const OPEN_MIC: usize = 135;
const LIVE: usize = 155;
const WIZ_PRIMARY: usize = 201;
const WIZ_SECONDARY: usize = 202;
const WIZ_SETTINGS: usize = 203;
const WIZ_BACK: usize = 204;
const WIZ_SKIP: usize = 205;
const WIZ_NEXT: usize = 206;
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
const SS_ICON: u32 = 0x03;
const SS_REALSIZECONTROL: u32 = 0x40;
const FRAME: WINDOW_STYLE = WINDOW_STYLE(WS_CAPTION.0 | WS_SYSMENU.0);
const FRAME_EX: WINDOW_EX_STYLE = WS_EX_TOOLWINDOW;
static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();

enum WorkerEvent {
    /// A correction capture ended and what came of it.
    CorrectionFinished(CorrectionEnd),
    DownloadProgress(DownloadProgress),
    DownloadFinished(std::result::Result<VoicePaths, SetupError>),
    MicLevel(u8),
    MicFinished(std::result::Result<u8, MicStatus>),
    PracticeStarted,
    PracticePartial(String),
    PracticeFinished(std::result::Result<Option<String>, String>),
}

/// Shows a notice about a correction as the overlay's hint, where the user sees it
/// even while the command window is hidden.
struct TrayHints<'a> {
    app: &'a mut App,
}

impl Hints for TrayHints<'_> {
    fn hint(&mut self, text: &str, hide: Option<Duration>) {
        self.app.show_hint(text, hide);
    }
}

/// A push-to-talk capture for a correction, from the press until it is let go.
struct CorrectionCapture {
    pressed_at: Instant,
    /// Set when the shortcut is let go.
    release: Arc<AtomicBool>,
    /// Set when the capture is no longer wanted, such as after Stop.
    cancel: Arc<AtomicBool>,
}

pub fn run() {
    let launch = wizard::parse_tray_args(env::args().skip(1));
    // All handles and the message pump belong to this thread.
    unsafe {
        if let Err(error) = start(launch) {
            let text = wide(&format!("Howl could not run the tray app.\r\n\r\n{error}"));
            MessageBoxW(
                None,
                PCWSTR(text.as_ptr()),
                w!("Howl"),
                MB_OK | MB_ICONERROR,
            );
        }
    }
}

fn start(launch: LaunchOptions) -> Result<()> {
    let deadline = Instant::now() + STARTUP_TIMEOUT;
    loop {
        if let Some(_instance) = Instance::claim(INSTANCE_NAME)? {
            if let Err(problem) = howlpc::migrate::from_zipline() {
                let text = wide(&format!(
                    "Howl could not move all of your settings and data from Zipline, its former name.\r\n\r\n{problem}\r\n\r\nClose any program using those files. Howl tries again the next time it starts."
                ));
                unsafe {
                    MessageBoxW(
                        None,
                        PCWSTR(text.as_ptr()),
                        w!("Howl"),
                        MB_OK | MB_ICONWARNING,
                    );
                }
            }
            unsafe {
                let _ = SetProcessDPIAware();
                let icc = INITCOMMONCONTROLSEX {
                    dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
                    dwICC: ICC_PROGRESS_CLASS,
                };
                let _ = InitCommonControlsEx(&icc);
                return App::new(launch).and_then(|app| app.pump());
            }
        }
        if activate_running_instance(launch.open_setup, launch.setup_step) {
            return Ok(());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        thread::sleep(STARTUP_POLL.min(remaining));
    }
}

/// The user's saved notes, for the activity log and the runs kept in the app window to
/// leave out.
fn saved_notes() -> Vec<String> {
    let notes = notes_window::file().and_then(|file| file.load().ok());
    let context = howlpc::planner::notes::Context {
        notes: notes.unwrap_or_default(),
        recent: Vec::new(),
    };
    context.texts()
}

fn encode_setup_step(step: Option<WizardStep>) -> isize {
    step.map_or(0, |step| (step as isize) + 1)
}

fn decode_setup_step(param: isize) -> Option<WizardStep> {
    usize::try_from(param)
        .ok()
        .and_then(WizardStep::from_one_based)
}

fn activate_running_instance(open_setup: bool, setup_step: Option<WizardStep>) -> bool {
    unsafe {
        let Ok(window) = FindWindowW(CLASS, COMMAND_TITLE) else {
            return false;
        };
        let mut pid = 0;
        if GetWindowThreadProcessId(window, Some(&mut pid)) == 0 {
            return false;
        }
        let popup = GetLastActivePopup(window);
        if !open_setup
            && popup != window
            && IsWindowVisible(popup).as_bool()
            && SetForegroundWindow(popup).as_bool()
        {
            return true;
        }
        let _ = AllowSetForegroundWindow(pid);
        let event = if open_setup { SETUP } else { OPEN };
        let param = if open_setup {
            encode_setup_step(setup_step)
        } else {
            0
        };
        PostMessageW(Some(window), CONTROL_EVENT, WPARAM(event), LPARAM(param)).is_ok()
    }
}

struct WizardUi {
    window: HWND,
    badge: HWND,
    heading: HWND,
    body: HWND,
    primary: HWND,
    secondary: HWND,
    settings_link: HWND,
    progress: HWND,
    status: HWND,
    back: HWND,
    skip: HWND,
    next: HWND,
    layout: Layout,
}

/// Why a Live session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LiveEnd {
    /// The user turned it off, or a stop ended the session.
    Off,
    /// Ten minutes passed with no accepted utterance.
    Quiet,
    /// The microphone could not be opened or stopped working.
    Unavailable,
}

struct App {
    command: HWND,
    /// The app window the tray wolf opens, made on first open and hidden after.
    app_window: Option<AppWindow>,
    /// The runs the app window's run view shows, fed by the activity log and the
    /// tray's own lifecycle.
    runs: Arc<Runs>,
    /// What the app window asks for, drained on the tray's own loop.
    app_events: AppEvents,
    wizard_ui: WizardUi,
    target_label: HWND,
    command_edit: HWND,
    talk_button: HWND,
    result: HWND,
    first_run_marker: Option<PathBuf>,
    voice_root: Option<PathBuf>,
    wizard: RefCell<WizardState>,
    mic_cancel: RefCell<Arc<AtomicBool>>,
    voice_release: RefCell<Arc<AtomicBool>>,
    voice_cancel: RefCell<Arc<AtomicBool>>,
    worker_tx: Sender<WorkerEvent>,
    worker_rx: Receiver<WorkerEvent>,
    /// News from the Howl Jr background job, read on the tray's own loop.
    job_tx: Sender<JobEvent>,
    job_rx: Receiver<JobEvent>,
    tray: NOTIFYICONDATAW,
    hotkey: bool,
    voice: Option<Worker>,
    overlay: Option<Box<dyn Overlay>>,
    voice_status: Status,
    voice_hint_detail: Option<String>,
    hint_target: Option<TargetRect>,
    /// A guide answer's steps, annotated around `hint_target`.
    hint_tour: Option<Tour>,
    /// The wolf for a request that stopped for input: how it ended, or Asking while
    /// the confirmation box is open.
    ended_wolf: WolfState,
    hide_hint_at: Option<Instant>,
    /// Live ended with a microphone open before it, but the typed box held it: it
    /// is opened when the box closes.
    reopen_mic: bool,
    /// A Live notice on screen until its few seconds pass, even when the tray is idle.
    notice: Option<(&'static str, Instant)>,
    target: Option<TargetWindow>,
    /// The clarification waiting for the typed box: the window, when it was asked,
    /// and what it said.
    pending_clarification: Option<(isize, Instant, PendingClarification)>,
    /// The planner's open question.
    question: OpenQuestion,
    /// The request whose updates are shown. Updates from any other request are dropped.
    active_request: u64,
    last_request: u64,
    /// When the shortcut went down, until it is known to be a tap or a hold.
    shortcut_pressed_at: Option<Instant>,
    /// Why speech could not be captured, held back until the press is known to be a hold.
    voice_note: Option<String>,
    /// The command that is running or just finished was typed.
    typed: bool,
    /// The correction line of the request running now, shared with its task.
    corrections: CorrectionLine,
    /// The command box is open to type a correction to the running task.
    correcting: bool,
    /// The pause the correction box took when it opened, which alone it resumes.
    pause_hold: PauseHold,
    /// A push-to-talk capture for a correction, from the press until it is let go.
    correction_capture: Option<CorrectionCapture>,
    stop_keys: Option<StopKeys>,
    /// A finished command's step question is open, so Stop still applies to it.
    asking: bool,
    /// The first Esc of a double tap is waiting for its second, shown on the pill.
    esc_pending: bool,
    /// Pause and log state shared with the command thread.
    controls: Arc<TaskControls>,
    /// The local model, warmed up at start and kept for the command thread.
    local: SharedModel,
    /// The Stop bar and the input hooks that pause a command.
    safety: SafetyControls,
    /// The wolf a running saved-task replay asked for, such as Asking while its
    /// confirmation box is open; shown instead of the status's wolf.
    wolf: Option<WolfState>,
    /// The saved task names in the tray menu that is open.
    menu_tasks: Vec<String>,
    /// "Preview first" in the tray menu: every request runs in preview, each step
    /// waiting for Go, Skip or Stop.
    preview_first: bool,
    /// "Drive mode" in the tray menu: commands type text in front, one character at a
    /// time. Off at every start.
    drive_mode: bool,
    /// The "Hands-free mic" setting and the microphone it opens on a tap.
    mic: OpenMic,
    /// "Live" in the tray menu: one always-on hands-free session that speaks too.
    live: Live,
    /// The times a question or approval was open, so speech heard during one is
    /// dropped even when it arrives after it closed.
    questions: Questions,
    /// A Preview step was waiting for Go, Skip or Stop, and its window is open.
    preview_waiting: bool,
    /// The saved settings, so a change to them is written back.
    settings: Settings,
    /// The thread that listens while the open microphone is on or a command runs.
    hands_free: Option<HandsFree>,
    /// Spoken replies, off unless the user turned them on in the tray menu.
    speech: ReplyVoice,
    /// Whether a reply may still be playing, so Esc twice stays watched.
    speech_window: SpeakingWindow,
    /// The Howl Jr job the open tray menu lists, which its Stop item stops.
    menu_job: Option<u64>,
    /// What the microphone must not hear: Howl's own reply, until it really ends.
    reply_mute: ReplyMute,
    /// Where the spoken-replies switch is saved.
    speak_setting: SpeakSetting,
    /// The last request ran in preview, so its approval or answer runs in preview too.
    last_preview: bool,
    /// The Try it demo's scratch note, open from Run demo until the user leaves the step.
    demo_note: Option<DemoNote>,
    /// The request running the Try it demo; 0 when none is.
    demo_request: u64,
    _fonts: Fonts,
}

impl App {
    unsafe fn new(launch: LaunchOptions) -> Result<Self> {
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let icon = match wolf::load_icon(
                wolf::tray_icon_name(wolf::light_taskbar()),
                GetSystemMetrics(SM_CXSMICON),
            ) {
                Some(icon) => icon,
                None => LoadIconW(None, IDI_APPLICATION)?,
            };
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
                body: layout.font(15, FW_NORMAL.0 as i32),
                subheading: layout.font(15, FW_SEMIBOLD.0 as i32),
                heading: layout.font(25, FW_SEMIBOLD.0 as i32),
            };
            let (command, wizard_win) = (
                layout.window(COMMAND_TITLE, 520, 298)?,
                layout.window(WIZARD_TITLE, 560, 398)?,
            );
            let runs = Arc::new(Runs::without_words_of(saved_notes));
            let log = ActivityLog::new(ActivityLog::default_path()).without_words_of(saved_notes);
            log.watch(runs.watch());
            let controls = Arc::new(TaskControls::new(log));
            let speak_setting = SpeakSetting::default_location();
            let speech =
                ReplyVoice::new(speak_setting.load(), howlpc::voice::windows::Speech::new());
            let local = SharedModel::default();
            planner::warm_up(&local);
            let hotkey = RegisterHotKey(
                Some(command),
                HOTKEY,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                VK_SPACE.0.into(),
            )
            .is_ok();

            layout.label(command, w!("Howl"), [24, 16, 472, 34], fonts.heading)?;
            let target_label = layout.label(
                command,
                w!("Target: active desktop window"),
                [24, 54, 472, 22],
                fonts.body,
            )?;
            let command_edit = layout.control(
                command,
                w!("EDIT"),
                w!(""),
                WS_EX_CLIENTEDGE,
                WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                [24, 84, 372, 30],
                0,
                fonts.body,
            )?;
            SendMessageW(command_edit, EM_LIMITTEXT, Some(WPARAM(512)), None);
            layout.button(
                command,
                w!("&Run"),
                [404, 84, 92, 30],
                RUN,
                fonts.body,
                true,
            )?;
            let talk_button = layout.button(
                command,
                w!("&Push to talk (hold Ctrl+Alt+Space)"),
                [24, 124, 472, 30],
                TALK,
                fonts.body,
                false,
            )?;
            let result = layout.label(
                command,
                PCWSTR(wide(TYPING_PROMPT).as_ptr()),
                [24, 164, 472, 60],
                fonts.body,
            )?;
            let shortcut = if hotkey {
                w!("Ctrl+Alt+Space: tap to type, hold to talk. Esc twice stops a command.")
            } else {
                w!("Shortcut unavailable. Open Howl from the tray icon.")
            };
            layout.label(command, shortcut, [24, 230, 472, 21], fonts.body)?;
            layout.button(
                command,
                w!("Run in &background"),
                [24, 258, 228, 28],
                RUN_BACKGROUND,
                fonts.body,
                false,
            )?;
            layout.button(
                command,
                w!("&Setup guide"),
                [260, 258, 98, 28],
                SETUP,
                fonts.body,
                false,
            )?;
            layout.button(
                command,
                w!("&Models..."),
                [366, 258, 130, 28],
                SETTINGS,
                fonts.body,
                false,
            )?;

            // First-run setup wizard controls
            let wiz_badge = layout.label(wizard_win, w!(""), wizard::BADGE, fonts.subheading)?;
            let wiz_heading = layout.label(wizard_win, w!(""), wizard::HEADING, fonts.heading)?;
            let wiz_wolf_art = layout.control(
                wizard_win,
                w!("STATIC"),
                w!(""),
                WINDOW_EX_STYLE(0),
                WINDOW_STYLE(SS_ICON | SS_REALSIZECONTROL),
                wizard::WOLF_ART,
                0,
                fonts.body,
            )?;
            match wolf::load_icon(wizard::WOLF_ART_FILE, layout.scale(wizard::WOLF_ART[2])) {
                Some(art) => {
                    SendMessageW(
                        wiz_wolf_art,
                        STM_SETICON,
                        Some(WPARAM(art.0 as usize)),
                        None,
                    );
                }
                None => {
                    let _ = ShowWindow(wiz_wolf_art, SW_HIDE);
                }
            }
            let wiz_body = layout.label(wizard_win, w!(""), [24, 80, 512, 118], fonts.body)?;
            let wiz_primary = layout.button(
                wizard_win,
                w!("&Download free voice model (~54 MB)"),
                [24, 206, 248, 30],
                WIZ_PRIMARY,
                fonts.body,
                false,
            )?;
            let wiz_secondary = layout.button(
                wizard_win,
                w!("&Check again"),
                [282, 206, 112, 30],
                WIZ_SECONDARY,
                fonts.body,
                false,
            )?;
            let wiz_settings = layout.button(
                wizard_win,
                w!("Open Settings"),
                [404, 206, 132, 30],
                WIZ_SETTINGS,
                fonts.body,
                false,
            )?;
            let wiz_progress = layout.control(
                wizard_win,
                PROGRESS_CLASSW,
                w!(""),
                WINDOW_EX_STYLE(0),
                WINDOW_STYLE(0),
                [24, 246, 512, 18],
                0,
                fonts.body,
            )?;
            SendMessageW(
                wiz_progress,
                PBM_SETRANGE32,
                Some(WPARAM(0)),
                Some(LPARAM(100)),
            );
            let wiz_status = layout.label(wizard_win, w!(""), [24, 274, 512, 64], fonts.body)?;
            let wiz_back = layout.button(
                wizard_win,
                w!("&Back"),
                [24, 348, 86, 30],
                WIZ_BACK,
                fonts.body,
                false,
            )?;
            let wiz_skip = layout.button(
                wizard_win,
                w!("&Skip setup"),
                [326, 348, 98, 30],
                WIZ_SKIP,
                fonts.body,
                false,
            )?;
            let wiz_next = layout.button(
                wizard_win,
                w!("&Next"),
                [434, 348, 102, 30],
                WIZ_NEXT,
                fonts.body,
                true,
            )?;

            let wizard_ui = WizardUi {
                window: wizard_win,
                badge: wiz_badge,
                heading: wiz_heading,
                body: wiz_body,
                primary: wiz_primary,
                secondary: wiz_secondary,
                settings_link: wiz_settings,
                progress: wiz_progress,
                status: wiz_status,
                back: wiz_back,
                skip: wiz_skip,
                next: wiz_next,
                layout,
            };

            let settings = Settings::load();
            let mic = OpenMic::new(settings.hands_free);
            let mut tray = NOTIFYICONDATAW {
                cbSize: size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: command,
                uID: 1,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
                uCallbackMessage: TRAY_CALLBACK,
                hIcon: icon,
                ..Default::default()
            };
            let tooltip = wide(mic.tooltip(hotkey));
            tray.szTip[..tooltip.len()].copy_from_slice(&tooltip);
            tray.Anonymous.uVersion = NOTIFYICON_VERSION_4;

            let voice_root = default_voice_root();
            let voice_status = detect_configured_voice_install(voice_root.as_deref());
            let mic_status = probe_microphone();
            let mut wizard_state = WizardState::new(voice_status, mic_status);
            if let Some(step) = launch.setup_step {
                wizard_state.step = step;
            }
            let first_run_marker = wizard::first_run_marker_path();
            let (worker_tx, worker_rx) = mpsc::channel();
            let (job_tx, job_rx) = mpsc::channel();

            let mut app = Self {
                command,
                app_window: None,
                runs,
                app_events: AppEvents::default(),
                wizard_ui,
                target_label,
                command_edit,
                talk_button,
                result,
                tray,
                hotkey,
                voice: None,
                overlay: None,
                voice_status: Status::default(),
                voice_hint_detail: None,
                hint_target: None,
                hint_tour: None,
                ended_wolf: WolfState::Idle,
                hide_hint_at: None,
                reopen_mic: false,
                notice: None,
                target: None,
                pending_clarification: None,
                question: OpenQuestion::default(),
                active_request: 0,
                last_request: 0,
                shortcut_pressed_at: None,
                voice_note: None,
                typed: false,
                corrections: CorrectionLine::default(),
                correcting: false,
                pause_hold: PauseHold::default(),
                correction_capture: None,
                stop_keys: None,
                menu_job: None,
                asking: false,
                esc_pending: false,
                safety: SafetyControls::new(command, STOP_EVENT, controls.clone()),
                controls,
                local,
                wolf: None,
                menu_tasks: Vec::new(),
                preview_first: false,
                drive_mode: false,
                mic,
                live: Live::default(),
                questions: Questions::default(),
                preview_waiting: false,
                settings,
                hands_free: None,
                speech,
                speech_window: SpeakingWindow::default(),
                reply_mute: ReplyMute::default(),
                speak_setting,
                last_preview: false,
                demo_note: None,
                demo_request: 0,
                _fonts: fonts,
                first_run_marker,
                voice_root,
                wizard: RefCell::new(wizard_state),
                mic_cancel: RefCell::new(Arc::new(AtomicBool::new(false))),
                voice_release: RefCell::new(Arc::new(AtomicBool::new(false))),
                voice_cancel: RefCell::new(Arc::new(AtomicBool::new(false))),
                worker_tx,
                worker_rx,
                job_tx,
                job_rx,
            };
            if !app.add_tray() {
                return Err(Error::new(
                    E_FAIL,
                    "Could not add the notification area icon.",
                ));
            }
            app.render_wizard();
            if launch.open_setup || wizard::is_first_run(app.first_run_marker.as_deref()) {
                app.open_wizard(launch.setup_step);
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
                    WM_TIMER if msg.hwnd == self.command && msg.wParam.0 == SPEECH_TIMER => {
                        self.poll_speech_window();
                    }
                    WM_TIMER if msg.hwnd == self.command && msg.wParam.0 == HINT_TIMER => {
                        self.hide_hint();
                    }
                    WM_TIMER if msg.hwnd == self.command && msg.wParam.0 == MUTE_TIMER => {
                        self.poll_reply_mute();
                    }
                    WM_TIMER if msg.hwnd == self.command && msg.wParam.0 == LIVE_TIMER => {
                        self.live_timer();
                    }
                    WM_TIMER if msg.hwnd == self.command && msg.wParam.0 == ESC_TIMER => {
                        self.clear_esc_hint();
                        self.render_voice_status();
                    }
                    ESC_WAITING if msg.hwnd == self.command => self.show_esc_hint(),
                    TRAY_EVENT if msg.hwnd == self.command => {
                        let xy = msg.wParam.0 as u32;
                        self.tray_event(
                            (msg.lParam.0 as u32) & 0xffff,
                            POINT {
                                x: xy as i16 as i32,
                                y: (xy >> 16) as i16 as i32,
                            },
                        )?;
                    }
                    RESTORE_TRAY if msg.hwnd == self.command => {
                        self.add_tray();
                    }
                    WORKER_EVENT => self.drain_worker_events(),
                    // Read below, with any event a box's own loop woke for.
                    JOB_EVENT => {}
                    CONTROL_EVENT => self.control_event(msg.wParam.0, msg.lParam.0),
                    RUN_DETAILS if msg.hwnd == self.command => {
                        self.open_app_window_on_run(msg.wParam.0 as u64);
                    }
                    _ if self.keyboard(&msg) => {}
                    _ => {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                self.after_message();
            }
        }
    }

    /// What follows every message the loop handles, whichever way it was handled:
    /// the waits and the windows' own requests are acted on here.
    fn after_message(&mut self) {
        self.show_safety_changes();
        self.drain_app_events();
        self.drain_job_events();
        self.sync_preview_question();
    }

    fn capture_target(&mut self) -> Option<TargetWindow> {
        let fresh = live::find_target_window(std::process::id());
        if let Some(target) = fresh {
            if self
                .pending_clarification
                .as_ref()
                .is_some_and(|(hwnd, _, _)| *hwnd != target.hwnd)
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

    /// The window the user was in: the one captured when they opened the typed box or the
    /// tray menu, if it is still open, or else the app window in front now.
    fn user_window(&mut self) -> Option<TargetWindow> {
        self.target
            .clone()
            .filter(TargetWindow::is_alive)
            .or_else(|| self.capture_target())
    }

    fn update_target_label(&self) {
        let text = match &self.target {
            Some(target) => format!("Target: {}", target.title),
            None => "Target: none. Howl can open an app for you.".into(),
        };
        unsafe { set_text(self.target_label, &text) };
        self.app_refresh();
    }

    fn pending_for(&self, hwnd: isize) -> Option<PendingClarification> {
        pending_for(self.pending_clarification.as_ref(), hwnd)
    }

    /// Give the worker a new request and make it the one whose updates are shown.
    fn send(&mut self, target: Option<TargetWindow>, job: Job) -> bool {
        // A hint left over from the last command no longer hides on its old deadline.
        self.hide_hint_at = None;
        self.clear_esc_hint();
        if self.voice.is_none() {
            self.voice =
                Worker::new(self.controls.clone(), self.local.clone(), self.job_notify()).ok();
        }
        if let Some(voice) = &self.voice {
            voice.clear_early(self.active_request);
        }
        self.last_request += 1;
        self.active_request = self.last_request;
        // A Stop kept the last request quiet; this one may answer aloud again.
        self.speech.next_request();
        // Each request has its own line, so a correction never runs with the next one.
        self.corrections = CorrectionLine::default();
        self.controls
            .active
            .store(self.active_request, Ordering::SeqCst);
        let pending = target
            .as_ref()
            .and_then(|target| self.pending_for(target.hwnd));
        let answer = self
            .question
            .take_for(target.as_ref(), matches!(job, Job::Listen(_)));
        let follows_up = pending.is_some() || answer || matches!(job, Job::Approved(_));
        let preview =
            matches!(job, Job::Demo) || self.preview_first || (self.last_preview && follows_up);
        // Before the worker starts: its first log lines arrive at once, and only
        // an open run keeps them.
        if matches!(job, Job::Approved(_)) {
            // The action the user approved continues the run they approved it in.
            self.runs.lock().continue_as(self.active_request);
        } else if starts_run(&job) {
            // The request itself is never kept: it may hold text the user typed
            // or a note's words. The planner's masked facts replace this later.
            self.runs.lock().begin(
                self.active_request,
                target.as_ref().map(|target| target.title.as_str()),
                SystemTime::now(),
                Instant::now(),
            );
        }
        let timer = unsafe { SetTimer(Some(self.command), VOICE_TIMER, 15, None) } != 0;
        let started = timer
            && self.voice.as_ref().is_some_and(|worker| {
                worker.start(Request {
                    id: self.active_request,
                    corrections: self.corrections.clone(),
                    target,
                    pending,
                    answer,
                    preview,
                    drive: self.drive_mode,
                    job,
                })
            });
        if !started {
            // Nothing ran: the run says so, and finish_unstarted closes it.
            self.runs.lock().end(
                self.active_request,
                Ending::of(End::Problem, "Howl could not start the command. Try again."),
                Instant::now(),
            );
        }
        started
    }

    /// Stop following the active request and make sure it runs nothing further.
    fn abandon_request(&mut self) {
        if let Some(voice) = &self.voice {
            voice.stop(self.active_request);
            voice.clear_early(self.active_request);
        }
        self.corrections.end();
        self.active_request = 0;
        self.shortcut_pressed_at = None;
        self.voice_note = None;
    }

    fn clear_hint(&mut self) {
        self.clear_esc_hint();
        self.hush();
        self.wolf = None;
        self.hide_hint_at = None;
        self.notice = None;
        self.voice_hint_detail = None;
        self.hint_target = None;
        self.hint_tour = None;
    }

    /// The tray menu's "Speak replies": turn spoken replies on or off and remember it.
    /// Turning them on says so; turning them off stops the reply being spoken.
    fn toggle_speak_replies(&mut self) {
        self.apply_speak_replies(!self.speech.enabled(), true, true);
    }

    /// Turn spoken replies on or off. Turning them off stops the reply being spoken.
    /// `announce` says so when they are turned on; `keep` saves the setting for the
    /// next run, which Live's own takeover and restore never do.
    fn apply_speak_replies(&mut self, on: bool, announce: bool, keep: bool) {
        if keep {
            let _ = self.speak_setting.save(on);
        }
        if on {
            self.speech.set_enabled(true);
            // Turning replies on is about no request, so a Stop of the last one
            // does not keep it quiet.
            self.speech.next_request();
            if announce {
                self.speak(reply_speech::REPLIES_ON);
            }
        } else {
            self.speech.switched_off(&mut self.speech_window);
            // The cut audio still rings in the room: mute for its tail too.
            self.silence_reply_mute();
            let _ = unsafe { KillTimer(Some(self.command), SPEECH_TIMER) };
            self.render_voice_status();
        }
    }

    /// Say one fixed sentence and keep the Esc-twice watch on for as long as it may
    /// play. A reply is never spoken when the user turned spoken replies off.
    /// Nothing is said for a request the user stopped, even when its end arrives before
    /// the tray has handled the Stop itself. A preview step that timed out stopped the
    /// request without the user, so its ending is still said.
    fn say(&mut self, text: &'static str) {
        if !self.speech.enabled() {
            return;
        }
        let stopped_by_user = self.active_request != 0
            && self
                .controls
                .stop_check(self.active_request)
                .stopped_by_user();
        if self.speech.ending(stopped_by_user) == reply_speech::Ending::Say {
            self.speak(text);
        }
    }

    /// Say one fixed sentence that belongs to no request, and keep the Esc-twice watch
    /// on for as long as it may play.
    fn speak(&mut self, text: &'static str) {
        if !self.speech.enabled() || self.speech.hushed() {
            return;
        }
        self.begin_reply();
        self.speech.reply(text);
        self.watch_speech();
    }

    /// Stop the reply being spoken and release the Esc-twice watch it armed.
    fn hush(&mut self) {
        self.speech.stop();
        self.speech_window.silenced();
        self.silence_reply_mute();
        let _ = unsafe { KillTimer(Some(self.command), SPEECH_TIMER) };
    }

    /// Keep Esc twice watched for as long as a reply may play, with a timer to release
    /// it. Does nothing while spoken replies are off.
    fn watch_speech(&mut self) {
        if !self.speech.enabled() {
            return;
        }
        let now = Instant::now();
        self.speech_window.started(now, true);
        self.set_stop_keys(true);
        if let Some(left) = self.speech_window.left(now) {
            let _ = unsafe {
                SetTimer(
                    Some(self.command),
                    SPEECH_TIMER,
                    u32::try_from(left.as_millis()).unwrap_or(u32::MAX).max(1),
                    None,
                )
            };
        }
    }

    /// Start the mute for a reply that is about to be spoken, and its short poll.
    /// With spoken replies off nothing will be spoken, so nothing is muted.
    fn begin_reply(&mut self) {
        if !self.speech.enabled() {
            return;
        }
        if let Some(after) = open_mic::reply_started(&mut self.reply_mute, Instant::now()) {
            self.arm_mute_timer(after);
        }
    }

    /// A reply was silenced: keep its tail muted and the poll running until it is over.
    fn silence_reply_mute(&mut self) {
        let now = Instant::now();
        self.reply_mute.silenced(now);
        self.poll_mute_timer(now);
    }

    fn arm_mute_timer(&mut self, after: Duration) {
        let _ = unsafe {
            SetTimer(
                Some(self.command),
                MUTE_TIMER,
                u32::try_from(after.as_millis()).unwrap_or(u32::MAX).max(1),
                None,
            )
        };
    }

    /// The mute poll fired: ask the voice whether the reply is over, and keep asking
    /// while it or its tail may still play.
    fn poll_reply_mute(&mut self) {
        let now = Instant::now();
        self.reply_mute.poll(now, self.speech.speaking());
        self.poll_mute_timer(now);
    }

    /// Keep the poll armed while the reply or its tail may still play, and stop it
    /// when nothing is left.
    fn poll_mute_timer(&mut self, now: Instant) {
        match self.reply_mute.poll_in(now) {
            Some(after) => self.arm_mute_timer(after),
            None => {
                let _ = unsafe { KillTimer(Some(self.command), MUTE_TIMER) };
            }
        }
    }

    /// The reply window ran out: release the Esc-twice watch if nothing re-armed it.
    fn poll_speech_window(&mut self) {
        let now = Instant::now();
        if let Some(left) = self.speech_window.left(now) {
            // The timer fired a little early: wait out what is left.
            let _ = unsafe {
                SetTimer(
                    Some(self.command),
                    SPEECH_TIMER,
                    u32::try_from(left.as_millis()).unwrap_or(u32::MAX).max(1),
                    None,
                )
            };
            return;
        }
        self.speech_window.silenced();
        let _ = unsafe { KillTimer(Some(self.command), SPEECH_TIMER) };
        self.render_voice_status();
    }

    fn start_voice(&mut self, hold_mode: HoldMode) {
        // The user is about to speak: cut off a reply still playing, so it neither
        // talks over them nor reaches the microphone.
        if reply_speech::barge_in(&self.speech, &mut self.speech_window, Instant::now()) {
            self.hush();
        }
        if self.mic.is_open() {
            // Live owns the microphone: the shortcut does not close it under it.
            if !self.live.is_on() {
                self.close_mic();
            }
            return;
        }
        if hold_mode == HoldMode::Button && self.voice_status == Status::Listening {
            if let Some(voice) = &self.voice {
                voice.release_button();
            }
            return;
        }
        if !self.voice_status.update(Event::Pressed) {
            if hold_mode == HoldMode::Hotkey
                && self.voice_status == Status::Working
                && !self.correcting
                && !self.asking
                && !self.controls.step.is_waiting()
            {
                // A task takes the correction; a quick command says why it cannot, as
                // a hint on the overlay: the command window is hidden while a command
                // runs, so a label there would never be seen.
                let takes = self.corrections.takes();
                let mut hints = TrayHints { app: self };
                if correction::pressed(takes, &mut hints) {
                    hints.app.start_correction_capture();
                }
            }
            return;
        }
        let target = if hold_mode == HoldMode::Hotkey {
            self.capture_target()
        } else {
            self.user_window()
        };

        self.clear_hint();
        self.typed = false;
        if self.overlay.is_none() {
            self.overlay = new_overlay();
        }
        self.render_voice_status();

        if !self.send(target, Job::Listen(hold_mode)) {
            self.open_typing(Some(
                "Voice capture unavailable. Type the instruction instead.",
            ));
            return;
        }
        if hold_mode == HoldMode::Hotkey {
            self.shortcut_pressed_at = Some(Instant::now());
        }
    }

    /// Show the typed box. A quick tap of the shortcut, a missing voice setup and the
    /// tray icon all lead here.
    fn open_typing(&mut self, note: Option<&str>) {
        self.open_typing_on(Event::TypingOpened, note);
    }

    fn open_typing_on(&mut self, event: Event, note: Option<&str>) {
        if !self.voice_status.update(event) {
            return;
        }
        self.close_mic();
        self.abandon_request();
        self.question.listen_became_typing();
        self.clear_hint();
        let _ = unsafe { KillTimer(Some(self.command), VOICE_TIMER) };
        self.render_voice_status();
        unsafe {
            set_text(self.result, note.unwrap_or(TYPING_PROMPT));
            SendMessageW(
                self.command_edit,
                EM_SETSEL,
                Some(WPARAM(0)),
                Some(LPARAM(-1)),
            );
            show(self.command, self.command_edit);
        }
    }

    fn close_typing(&mut self) {
        self.question.clear();
        // The box is gone, so a clarification that waited for it is dismissed.
        self.pending_clarification = None;
        if self.voice_status == Status::Typing && self.voice_status.update(Event::Dismissed) {
            self.render_voice_status();
        }
        // The box no longer has the microphone: a Live session takes it back, or
        // the one Live would have put back when it ended.
        self.open_for_live();
        self.restore_mic();
    }

    /// Open the command box to type a correction for the running task. Nothing is
    /// abandoned, Esc only closes the box, and the task waits while it is open.
    fn open_correction(&mut self, note: Option<&str>) {
        // A question, an approval or a preview step decides first: the text answers
        // it, so it is never taken as a correction.
        if !self.corrections.takes() || self.asking || self.controls.step.is_waiting() {
            return;
        }
        self.correcting = true;
        // The task waits while the box is open: its next key press must not take the
        // box's focus, and the box's text must not go to the task's window. A pause
        // the user made before the box opened is not the box's to resume.
        self.pause_hold.took(&self.controls.pause);
        unsafe {
            set_text(self.result, note.unwrap_or(CORRECTION_PROMPT));
            set_text(self.command_edit, "");
            SendMessageW(
                self.command_edit,
                EM_SETSEL,
                Some(WPARAM(0)),
                Some(LPARAM(-1)),
            );
            show(self.command, self.command_edit);
        }
    }

    /// Show `text` on the overlay hint, as the tray shows a status: the user sees it
    /// even while the command window is hidden. It is hidden after `hide` only when
    /// there is a deadline: while a command runs, its window's timer polls the request,
    /// and a hint must never replace that timer, or the tray would stop seeing the
    /// command finish. Such a hint clears when the command does.
    fn show_hint(&mut self, text: &str, hide: Option<Duration>) {
        if self.overlay.is_none() {
            self.overlay = new_overlay();
        }
        self.voice_hint_detail = Some(text.to_owned());
        self.render_voice_status();
        if let Some(hide) = hide {
            self.schedule_hide(hide.as_secs());
        }
    }

    /// Let the command go on after a correction. Giving one is a touch of the
    /// keyboard, which pauses a command that acts, but the user meant to correct it,
    /// not to stop it. Only a pause the box took is resumed, through the same native
    /// Continue path the bar's button uses, so the bar shows it and the next touch can
    /// pause again. The log keeps both lines.
    fn resume_after_correction(&mut self) {
        if self.pause_hold.mine() {
            self.controls.log.record(Entry::note("continued by you"));
            if !safety::continue_command() {
                self.controls.pause.resume();
            }
        }
    }

    /// Listen for a spoken correction to the running task. The capture runs on its own
    /// thread, since the task is using the command thread; what it hears goes to the
    /// task's correction line.
    fn start_correction_capture(&mut self) {
        if self.correction_capture.is_some() {
            return;
        }
        let paths = match detect_configured_voice_install(self.voice_root.as_deref()) {
            VoiceInstallStatus::Ready(paths) => paths,
            _ => {
                self.open_correction(Some("Voice is not set up. Type the correction instead."));
                return;
            }
        };
        let release = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        self.correction_capture = Some(CorrectionCapture {
            pressed_at: Instant::now(),
            release: Arc::clone(&release),
            cancel: Arc::clone(&cancel),
        });
        unsafe { set_text(self.result, LISTENING_FOR_CORRECTION) };
        let line = self.corrections.clone();
        let tx = self.worker_tx.clone();
        let notify_hwnd = self.command.0 as usize;
        thread::spawn(move || {
            let heard =
                listen_until_released(&paths.dll, &paths.model, &release, &cancel, || {}, |_| {});
            // After Stop, or a tap for the typed box, the result already says what
            // happened: nothing is submitted.
            if let Some(end) = line.captured(cancel.load(Ordering::Relaxed), heard) {
                let _ = tx.send(WorkerEvent::CorrectionFinished(end));
            }
            post_worker_event(notify_hwnd);
        });
    }

    /// Run the typed instruction, or start it as a Howl Jr background job.
    fn submit_typed(&mut self, background: bool) {
        let text = unsafe { window_text(self.command_edit) };
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        self.submit_text(text.to_owned(), background, true);
    }

    /// Run `text` as a typed command. The small box and the app window both come
    /// here, so they can never differ in safety, preview, targeting, stop or log.
    /// `from_box` is true for the small box, whose open correction box owns text
    /// meant for the running task.
    fn submit_text(&mut self, text: String, background: bool, from_box: bool) {
        if from_box && self.correcting {
            let sent = self.corrections.push(&text);
            self.correcting = false;
            let target = self.target.clone().filter(TargetWindow::is_alive);
            unsafe {
                hand_back(self.command, target.as_ref());
                set_text(
                    self.result,
                    if sent {
                        "Correction sent. The task takes it on its next turn."
                    } else {
                        "The task has finished. Nothing was sent."
                    },
                );
            }
            self.resume_after_correction();
            if sent {
                self.voice_hint_detail = Some("Correction sent.".into());
                self.render_voice_status();
            }
            return;
        }
        if self.voice_status != Status::Typing && !self.voice_status.update(Event::TypingOpened) {
            let refused = if self.corrections.takes() {
                STILL_WORKING
            } else {
                QUICK_COMMAND
            };
            unsafe { set_text(self.result, refused) };
            // The app window says it too: its box is where the command was
            // typed, and it keeps the text for the next try.
            if let Some(window) = self.app_window {
                let mut status = self.app_status();
                status.line = refused.to_owned();
                window.set_status(status);
            }
            return;
        }
        let target = self.user_window();
        self.abandon_request();
        self.voice_status.update(Event::Submitted);
        self.clear_hint();
        self.typed = true;
        unsafe { hand_back(self.command, target.as_ref()) };
        if self.overlay.is_none() {
            self.overlay = new_overlay();
        }
        self.render_voice_status();
        // Run hides the box like Esc does: what it held is restored, or waits for
        // the task the box started.
        self.restore_mic();
        let job = if background {
            Job::Background(text)
        } else {
            Job::Typed(text)
        };
        if !self.send(target, job) {
            self.finish_unstarted();
        }
    }

    /// The result hint's deadline passed: hide it, and keep polling only while
    /// something still needs the poll.
    fn hide_hint(&mut self) {
        self.clear_esc_hint();
        let _ = unsafe { KillTimer(Some(self.command), HINT_TIMER) };
        if self.hide_hint_at.take().is_none() {
            return;
        }
        if self.notice.take().is_some() {
            self.voice_hint_detail = None;
        }
        if self.mic.is_open() {
            let _ = unsafe { SetTimer(Some(self.command), VOICE_TIMER, OPEN_MIC_POLL_MS, None) };
        } else if !self.voice_status.is_active() {
            let _ = unsafe { KillTimer(Some(self.command), VOICE_TIMER) };
        }
        if self.voice_status.update(Event::Dismissed) {
            self.voice_hint_detail = None;
            self.hint_target = None;
            self.hint_tour = None;
        }
        // Render even when the status had already moved on, so the stop keys
        // watched for the reply are released.
        self.render_voice_status();
    }

    fn poll_voice(&mut self) {
        if self.voice_status.is_active() {
            self.app_refresh();
        }
        if self.correction_capture.is_some() && !voice::shortcut_held() {
            let capture = self.correction_capture.take().expect("just checked");
            // A tap asks for the box instead: what was heard is cancelled, not
            // submitted, and the box keeps the task waiting until it is sent or closed.
            if capture.pressed_at.elapsed() < TAP_LIMIT && self.corrections.takes() {
                capture.cancel.store(true, Ordering::Relaxed);
                self.open_correction(None);
            } else {
                capture.release.store(true, Ordering::Relaxed);
                self.resume_after_correction();
            }
        }
        self.drain_heard();
        if let Some(pressed) = self.shortcut_pressed_at {
            let tap = pressed.elapsed() < TAP_LIMIT;
            if tap && !voice::shortcut_held() {
                if self.mic.enabled() {
                    self.dismiss_unrun_listen();
                    self.toggle_mic();
                } else {
                    self.open_typing(None);
                }
                return;
            }
            if !tap {
                self.shortcut_pressed_at = None;
                if let Some(note) = self.voice_note.take() {
                    self.open_typing(Some(&note));
                    self.say(reply_speech::VOICE_UNAVAILABLE);
                    return;
                }
            }
        }
        loop {
            let update = match self.voice.as_ref().map(Worker::update) {
                Some(Ok(update)) => update,
                Some(Err(TryRecvError::Disconnected)) => {
                    self.voice = None;
                    self.finish_unstarted();
                    return;
                }
                Some(Err(TryRecvError::Empty)) | None => return,
            };
            if update.id != self.active_request {
                continue;
            }
            match update.kind {
                UpdateKind::CaptureStarted => {
                    if self.voice_status.update(Event::CaptureStarted) {
                        self.clear_hint();
                        self.render_voice_status();
                    }
                }
                UpdateKind::Released => {
                    self.shortcut_pressed_at = None;
                    if self.voice_status.update(Event::Released) {
                        self.render_voice_status();
                    }
                    self.open_for_live();
                }
                UpdateKind::Accepted => {
                    // The words are in: one run starts before the first step. The
                    // words themselves are not kept; the planner masks them later.
                    let target = self.target.as_ref().map(|target| target.title.clone());
                    self.runs.lock().ensure(
                        self.active_request,
                        target.as_deref(),
                        SystemTime::now(),
                        Instant::now(),
                    );
                }
                UpdateKind::Preview(preview) => {
                    // The run view's step in progress, before it is logged.
                    self.runs.lock().preview(&preview.text);
                    if self.voice_status == Status::Working {
                        // A step shown in preview waits for the user's answer.
                        self.wolf = self.controls.step.is_waiting().then_some(WolfState::Asking);
                        unsafe { set_text(self.result, &preview.text) };
                        self.voice_hint_detail = Some(preview.text);
                        self.hint_target = preview.bounds.map(target_rect);
                        self.hint_tour = None;
                        self.render_voice_status();
                    }
                }
                UpdateKind::Wolf(wolf, text) => {
                    if matches!(self.voice_status, Status::Starting | Status::Working) {
                        if self.voice_status == Status::Working {
                            unsafe { set_text(self.result, &text) };
                        }
                        self.voice_hint_detail = Some(text);
                        self.hint_target = None;
                        self.hint_tour = None;
                        self.wolf = Some(wolf);
                        self.render_voice_status();
                    }
                }
                UpdateKind::Confirm(question) => self.confirm_saved_step(*question),
                UpdateKind::Delete(question) => self.answer_delete(*question),
                UpdateKind::Ask(ask) => self.answer_step(ask),
                UpdateKind::Speech(text) => self.say(text),
                UpdateKind::Finished(mut finished) => {
                    let demo = update.id == self.demo_request;
                    if demo {
                        self.demo_request = 0;
                        // A demo the user left stays left.
                        if self.demo_note.is_some() {
                            self.wizard.borrow_mut().demo = DemoState::ended(finished.outcome);
                        }
                        // Later requests never aim at the demo's note.
                        finished.target = None;
                    }
                    self.finish(*finished);
                    if let Some(voice) = &self.voice {
                        voice.clear_early(update.id);
                    }
                    self.live_after_finish();
                    if demo {
                        unsafe { self.render_wizard() };
                    }
                    return;
                }
            }
        }
    }

    fn finish(&mut self, finished: Finished) {
        // An approval keeps the request open until it is answered: the run view
        // shows it waiting, and the ending is the answer's, not the question's.
        let approval = finished.confirmation.is_some() && finished.target.is_some();
        if !approval {
            self.end_run(&finished);
        }
        self.clear_esc_hint();
        self.corrections.end();
        if self.correcting {
            self.correcting = false;
            self.resume_after_correction();
            // The box stays for a question the task asked: it answers it as before.
            if !finished.question {
                let _ = unsafe { ShowWindow(self.command, SW_HIDE) };
            }
        }
        if let Some(capture) = self.correction_capture.take() {
            capture.cancel.store(true, Ordering::Relaxed);
        }
        if finished.voice_unavailable {
            // A tap asks for the typed box, so it needs no word about the microphone.
            match reply_speech::voice_failure(self.shortcut_pressed_at.is_some()) {
                Some(said) => {
                    self.open_typing_on(Event::VoiceFailed, Some(&finished.detail));
                    self.say(said);
                }
                None => self.voice_note = Some(finished.detail),
            }
            return;
        }
        self.shortcut_pressed_at = None;
        // A second ending - a stop's, then the worker's - finds the status already
        // moved on: the hint still belongs to this request and must expire with it,
        // so the ending goes on rather than returning with the old hint up.
        self.voice_status.update(Event::Finished(finished.outcome));
        self.last_preview = finished.preview;
        self.ended_wolf = finished
            .wolf
            .unwrap_or_else(|| wolf::finished(finished.outcome));
        self.wolf = None;
        unsafe { set_text(self.result, &finished.detail) };
        self.hint_target = finished.bounds.map(target_rect);
        self.hint_tour = finished.tour;
        self.question
            .finished(finished.question, finished.target.as_ref());
        remember_finished(
            &mut self.target,
            &mut self.pending_clarification,
            finished.target.as_ref(),
            finished.clarification,
        );
        self.update_target_label();
        if let (Some(detail), Some(target)) = (finished.confirmation, finished.target) {
            self.voice_hint_detail = Some(finished.detail);
            self.ended_wolf = WolfState::Asking;
            self.asking = true;
            self.questions.opened(Instant::now());
            self.runs.lock().waiting(true);
            self.render_voice_status();
            let stop = self.controls.stop_check(self.active_request);
            let hint = self.live.is_on().then_some(live_session::ANSWER_ON_SCREEN);
            let answer = unsafe { confirm(self.command, &target.title, &detail, &stop, hint) };
            self.runs.lock().waiting(false);
            self.questions.closed(Instant::now());
            self.asking = false;
            self.hush();
            self.controls
                .log
                .record(Entry::answer(&detail, answer, CONFIRM_TIMEOUT.as_secs()));
            if answer == Answer::Approved {
                self.run_approved(target, detail);
            } else {
                let canceled = match answer {
                    Answer::TimedOut => format!(
                        "No answer in {} s. Canceled \"{}\".",
                        CONFIRM_TIMEOUT.as_secs(),
                        detail.target
                    ),
                    Answer::Stopped => {
                        shell::stopped_at_question(&detail.target, finished.executed_any)
                    }
                    _ => format!("Canceled \"{}\".", detail.target),
                };
                unsafe { set_text(self.result, &canceled) };
                // The run ends with the answer, once.
                self.end_run_answered(answer, &canceled);
                self.voice_hint_detail = Some(canceled);
                self.hint_target = None;
                self.hint_tour = None;
                self.ended_wolf = if answer == Answer::Stopped {
                    WolfState::Stopped
                } else {
                    WolfState::NotConfirmed
                };
                self.render_voice_status();
                self.say(match answer {
                    Answer::TimedOut => reply_speech::NO_ANSWER,
                    Answer::Stopped => reply_speech::STOPPED,
                    _ => reply_speech::CANCELED,
                });
                self.schedule_hide(4);
            }
            return;
        }
        let retype = self.typed
            && matches!(
                finished.outcome,
                Some(StepOutcome::Unmatched | StepOutcome::Ambiguous)
            );
        if retype {
            // The box takes over from the hint, so open it first: opening clears any
            // reply being spoken.
            self.open_typing(Some(&finished.detail));
            self.say(reply_speech::sentence(
                finished.outcome,
                finished.speech,
                finished.question,
            ));
            return;
        }
        self.voice_hint_detail = Some(finished.pill.unwrap_or(finished.detail));
        self.say(reply_speech::sentence(
            finished.outcome,
            finished.speech,
            finished.question,
        ));
        self.render_voice_status();
        self.schedule_hide(if self.voice_status == Status::Done {
            3
        } else {
            6
        });
        self.run_waiting();
    }

    /// How long a step question waits for its answer: the product limit, or the
    /// short one a test sets with [`with_step_limit`].
    fn step_question_limit(&self) -> Duration {
        #[cfg(test)]
        if let Some(short) = STEP_LIMIT.with(|limit| limit.get()) {
            return short;
        }
        CONFIRM_TIMEOUT
    }

    /// A multi-step task waits for a yes or no before a step runs.
    fn answer_step(&mut self, ask: planner::Ask) {
        self.runs.lock().waiting(true);
        self.voice_hint_detail = Some("Waiting for your answer".into());
        self.render_voice_status();
        self.say(reply_speech::step_question(
            ask.question.reason.as_deref().unwrap_or(""),
        ));
        let stop = self.controls.stop_check(self.active_request);
        let mut question = ask.question.clone();
        if let Some(hint) = self.live.is_on().then_some(live_session::ANSWER_ON_SCREEN) {
            question.add_hint(hint);
        }
        self.questions.opened(Instant::now());
        let answer = unsafe {
            let limit = self.step_question_limit();
            safety::confirm_timed(self.command, &question, limit, &stop, || {
                await_second_escape(&stop)
            })
        };
        self.runs.lock().waiting(false);
        self.questions.closed(Instant::now());
        self.hush();
        // The question is over: the hint that waited with it goes, and whatever runs
        // or ends next renders its own.
        self.voice_hint_detail = None;
        self.render_voice_status();
        if answer == Answer::Stopped {
            self.controls.log.record(Entry::stopped_step_question());
        }
        ask.answer(answer);
    }

    /// Hands a background job's news to this window, from the job's thread.
    fn job_notify(&self) -> JobNotify {
        let events = self.job_tx.clone();
        let window = self.command.0 as usize;
        Arc::new(move |event| {
            let sent = events.send(event).is_ok();
            if sent {
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(window as *mut _)),
                        JOB_EVENT,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
            sent
        })
    }

    /// Show the background job's questions and tell the user how jobs ended. A question
    /// waits on its own thread in a window that never takes the focus, so the tray's
    /// loop and the user's own commands keep going while it is open. A thread that
    /// cannot start drops the question, which the job counts as no.
    fn drain_job_events(&mut self) {
        while let Ok(event) = self.job_rx.try_recv() {
            match event {
                JobEvent::Ask { number, ask, stop } => {
                    let controls = self.controls.clone();
                    let _ = thread::Builder::new()
                        .name("howl-jr-question".into())
                        .spawn(move || {
                            let answer =
                                safety::ask_without_focus(&ask.question, CONFIRM_TIMEOUT, &stop);
                            if answer == Answer::Stopped {
                                controls
                                    .log
                                    .record(Entry::stopped_step_question().in_job(number));
                            }
                            ask.answer(answer);
                        });
                }
                JobEvent::Changed => {}
                JobEvent::Ended { number, end } => self.notify_job(number, &end),
            }
        }
        self.jobs_changed();
    }

    /// The job list changed: show it in the tray's tip, and watch Esc twice while a job
    /// runs or is paused, since Stop ends it too.
    fn jobs_changed(&mut self) {
        self.refresh_tip();
        self.render_voice_status();
    }

    /// The tray's tip: Live's or the microphone's, then each Howl Jr job.
    fn refresh_tip(&mut self) {
        let mut tip = self.tray_tip().to_owned();
        for row in self.controls.jobs.list(Instant::now()) {
            tip.push('\n');
            tip.push_str(&row.tip_text());
        }
        self.set_tray_tip(&tip);
    }

    /// The tray menu's Stop item for one job: end that job alone. A running job reports
    /// its own end; a job paused for the screen ends here.
    fn stop_job(&mut self) {
        let Some(number) = self.menu_job.take() else {
            return;
        };
        if !self.controls.jobs.stop(number) {
            return;
        }
        if let Some((number, end)) = self
            .controls
            .jobs
            .release_stopped(&|entry| self.controls.log.record(entry))
        {
            self.notify_job(number, &end);
        }
        self.jobs_changed();
    }

    /// Show how a background job ended in a notification from the tray icon.
    fn notify_job(&self, number: u64, end: &JobEnd) {
        let (title, text) = end.notice(number);
        let mut notice = self.tray;
        notice.uFlags = NIF_INFO;
        notice.dwInfoFlags = match end.kind {
            crate::jobs::EndKind::Finished | crate::jobs::EndKind::StoppedByYou => NIIF_INFO,
            _ => NIIF_WARNING,
        };
        fill_wide(&mut notice.szInfoTitle, &title);
        fill_wide(&mut notice.szInfo, &text);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &notice);
        }
    }

    fn schedule_hide(&mut self, seconds: u64) {
        self.hide_hint_at = Some(Instant::now() + Duration::from_secs(seconds));
        let _ = unsafe { SetTimer(Some(self.command), HINT_TIMER, seconds as u32 * 1000, None) };
    }

    /// Close the run an approval was asked in with the user's answer.
    fn end_run_answered(&mut self, answer: Answer, line: &str) {
        let id = self.active_request;
        if id == 0 {
            return;
        }
        let end = if answer == Answer::Stopped {
            End::Stopped
        } else {
            End::NotConfirmed
        };
        self.runs.lock().end(
            id,
            Ending {
                end,
                request: "",
                ending: line,
                reply: None,
            },
            Instant::now(),
        );
    }

    fn run_approved(&mut self, target: TargetWindow, confirmed: ConfirmationDetail) {
        if !self.voice_status.update(Event::Approved) {
            return;
        }
        unsafe { set_text(self.result, "Working...") };
        self.hide_hint_at = None;
        self.voice_hint_detail = None;
        self.render_voice_status();
        if !self.send(Some(target), Job::Approved(Box::new(confirmed))) {
            self.finish_unstarted();
        }
    }

    /// The stop key: cancel what is listening or running. A command that is already
    /// working reports back what it had done, so the result shown stays true.
    fn stop_command(&mut self) {
        self.clear_esc_hint();
        // A stop is the end of the hands-free session too: Live never lingers deaf.
        self.end_live(LiveEnd::Off);
        // And a microphone that was open before Live is not reopened later: an
        // explicit stop keeps it closed.
        self.reopen_mic = false;
        self.hush();
        self.speech.stopped_by_user();
        self.question.clear();
        if let Some(capture) = self.correction_capture.take() {
            capture.cancel.store(true, Ordering::Relaxed);
        }
        self.close_mic();
        // Stop ends the background job too. A running job reports its own end; a
        // job paused for the user's screen ends here.
        self.controls.jobs.stop_all();
        if let Some((number, end)) = self
            .controls
            .jobs
            .release_stopped(&|entry| self.controls.log.record(entry))
        {
            self.notify_job(number, &end);
        }
        self.jobs_changed();
        if self.voice_status.is_active() {
            self.safety.stopping();
            self.controls.log.record(Entry::note("stopped by you"));
        }
        match self.voice_status {
            Status::Starting | Status::Listening => {
                // An app the words started opening early is called off; if it had
                // already opened, or may still, the result says so.
                let found = self
                    .voice
                    .as_ref()
                    .map(|voice| voice.call_off_early(self.active_request))
                    .unwrap_or(howlpc::planner::early::Found::Nothing);
                self.abandon_request();
                self.voice_status.update(Event::Stopped);
                self.ended_wolf = WolfState::Stopped;
                let detail = howlpc::planner::early::stop_detail(&found);
                unsafe { set_text(self.result, &detail) };
                self.voice_hint_detail = Some(detail);
                self.hint_target = None;
                self.hint_tour = None;
                self.render_voice_status();
                self.schedule_hide(3);
            }
            Status::Working => {
                if let Some(voice) = &self.voice {
                    // A launch still pending when the key was released is called off too.
                    voice.call_off_early(self.active_request);
                    voice.stop(self.active_request);
                }
                self.voice_hint_detail = Some("Stopping...".into());
                self.render_voice_status();
            }
            _ => {}
        }
    }

    /// The first Esc of a double tap is waiting: say on the pill that the second
    /// one stops, until it comes or the window runs out.
    fn show_esc_hint(&mut self) {
        if !self.voice_status.is_active() {
            return;
        }
        let now = unsafe { GetTickCount() };
        let left = STOP_TAP
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .window_left(now);
        let Some(left) = left else {
            return;
        };
        self.esc_pending = true;
        self.render_voice_status();
        let _ = unsafe { SetTimer(Some(self.command), ESC_TIMER, left.max(1), None) };
    }

    /// The second Esc came, or the window ran out: the pill's waiting hint goes.
    fn clear_esc_hint(&mut self) {
        if std::mem::take(&mut self.esc_pending) {
            let _ = unsafe { KillTimer(Some(self.command), ESC_TIMER) };
        }
    }

    /// Show what the Stop bar, the stop keys and the input hooks already did. They take
    /// effect in the window procedure, so they work even while a menu or box is open;
    /// this runs once the tray's own loop has the thread again.
    fn show_safety_changes(&mut self) {
        let pending = safety::take_pending();
        if pending.pause {
            self.pause_command();
        }
        if pending.resume {
            self.resume_command();
        }
        if pending.stop {
            self.stop_command();
        }
    }

    /// The user touched the mouse or keyboard while a command was acting: it waits
    /// before its next action until they choose Continue or Stop on the Stop bar.
    fn pause_command(&mut self) {
        if self.voice_status == Status::Working {
            self.controls
                .log
                .record(Entry::note("paused: you used the mouse or keyboard"));
            self.voice_hint_detail = Some(PAUSED_HINT.into());
            self.render_voice_status();
        }
    }

    fn resume_command(&mut self) {
        if self.voice_status == Status::Working {
            self.controls.log.record(Entry::note("continued by you"));
            self.voice_hint_detail = Some("Continuing...".into());
            self.render_voice_status();
        }
    }

    /// Ask about a risky step of a saved-task replay with the live path's timed box, log
    /// the answer, and hand it back to the replay. The click that answers it does not
    /// pause the replay, and a pause from before the question still holds the step.
    fn confirm_saved_step(&mut self, question: SavedStepQuestion) {
        if self.voice_status != Status::Working {
            return;
        }
        self.wolf = Some(WolfState::Asking);
        self.voice_hint_detail = Some(format!(
            "Confirm step {} of \"{}\"",
            question.request.step + 1,
            question.task
        ));
        self.hint_target = None;
        self.hint_tour = None;
        self.render_voice_status();
        self.say(reply_speech::approval(question.request.impact));
        let stop = self.controls.stop_check(self.active_request);
        let mut shown = question.dialog();
        if let Some(hint) = self.live.is_on().then_some(live_session::ANSWER_ON_SCREEN) {
            shown.add_hint(hint);
        }
        self.questions.opened(Instant::now());
        self.runs.lock().waiting(true);
        let answer = unsafe {
            self.safety.confirm_replay_step(
                &shown,
                CONFIRM_TIMEOUT,
                &self.controls.pause,
                &stop,
                || await_second_escape(&stop),
            )
        };
        self.runs.lock().waiting(false);
        self.questions.closed(Instant::now());
        self.hush();
        self.controls
            .log
            .record(question.entry(answer, CONFIRM_TIMEOUT.as_secs()));
        let _ = question.reply.send(answer);
        self.wolf = None;
        self.voice_hint_detail = None;
        self.render_voice_status();
    }

    /// Open a prompt that takes a spoken stop: the listener switches to the stop
    /// watch a running task uses, so "stop" arrives as a Stop and never as an
    /// instruction, and back when the prompt closes.
    fn prompt_opened(&mut self) {
        self.asking = true;
        self.questions.opened(Instant::now());
        self.render_voice_status();
    }

    fn prompt_closed(&mut self) {
        self.questions.closed(Instant::now());
        self.asking = false;
        self.hush();
        self.render_voice_status();
    }

    /// Ask the saved-task delete question a spoken "forget" sent, watching Stop as
    /// the menu's delete prompt does, and hand the answer back to the command.
    fn answer_delete(&mut self, question: DeleteQuestion) {
        self.wolf = Some(WolfState::Asking);
        self.voice_hint_detail = Some("Delete the saved task?".into());
        self.hint_target = None;
        self.hint_tour = None;
        self.prompt_opened();
        let stop = self.controls.fresh_any_stop_check();
        let mut shown = Shown::titled(Kind::Delete, question.question.clone());
        if let Some(hint) = self.live.is_on().then_some(live_session::ANSWER_ON_SCREEN) {
            shown.add_hint(hint);
        }
        self.runs.lock().waiting(true);
        let approved =
            unsafe { safety::confirm_yes_no(self.command, &shown, CONFIRM_TIMEOUT, &stop) };
        self.runs.lock().waiting(false);
        self.wolf = None;
        self.voice_hint_detail = None;
        self.prompt_closed();
        let answer = if approved {
            Answer::Approved
        } else if stop.stopped() {
            // Nothing more is said for the command the user stopped.
            self.speech.stopped_by_user();
            Answer::Stopped
        } else {
            Answer::Declined
        };
        let _ = question.reply.send(answer);
    }

    /// Run or delete a saved task picked from the tray menu.
    fn saved_task(&mut self, id: usize) {
        match saved::menu_choice(id, &std::mem::take(&mut self.menu_tasks)) {
            Some(MenuChoice::Run(name)) => self.run_saved(name),
            Some(MenuChoice::Delete(name)) => {
                if self.voice_status.is_active() {
                    unsafe { set_text(self.result, STILL_WORKING) };
                    return;
                }
                self.speech.next_request();
                self.begin_reply();
                self.watch_speech();
                // The box counts as a question: a spoken stop is watched and answers
                // No, as Esc twice does.
                self.prompt_opened();
                let stop = self.controls.fresh_any_stop_check();
                let hint = self.live.is_on().then_some(live_session::ANSWER_ON_SCREEN);
                let speech = &self.speech;
                let reply = saved::delete_asking(
                    Some(self.command),
                    &name,
                    hint,
                    &|text| speech.reply(text),
                    &stop,
                );
                self.prompt_closed();
                if stop.stopped() {
                    self.speech.stopped_by_user();
                }
                if !self.begin_saved_task(None) {
                    unsafe { set_text(self.result, &reply.message) };
                    return;
                }
                self.finish(saved::finished(reply));
            }
            None => {}
        }
    }

    /// Replay a saved task as a working command, so the stop key and the wolf apply. It
    /// runs in the window the user was in, as a typed "run <name>" does.
    fn run_saved(&mut self, name: String) {
        if self.voice_status.is_active() {
            unsafe { set_text(self.result, STILL_WORKING) };
            return;
        }
        let target = self.user_window();
        if !self.begin_saved_task(target.as_ref()) {
            unsafe {
                set_text(
                    self.result,
                    "Howl could not start the saved task. Try again.",
                )
            };
            return;
        }
        self.render_voice_status();
        if !self.send(None, Job::Replay(name)) {
            self.finish_unstarted();
        }
    }

    /// Move to working for a saved-task command from the menu, whether or not the typed
    /// box is open, hide the box, and bring `target` back to the front.
    fn begin_saved_task(&mut self, target: Option<&TargetWindow>) -> bool {
        if self.voice_status != Status::Typing && !self.voice_status.update(Event::TypingOpened) {
            return false;
        }
        self.abandon_request();
        if !self.voice_status.update(Event::Submitted) {
            return false;
        }
        self.clear_hint();
        self.typed = false;
        unsafe { hand_back(self.command, target) };
        if self.overlay.is_none() {
            self.overlay = new_overlay();
        }
        true
    }

    /// The worker could not take the request, so nothing ran.
    fn finish_unstarted(&mut self) {
        let id = self.active_request;
        if id != 0 {
            self.runs.lock().end(
                id,
                Ending::of(End::Problem, "Howl could not start the command. Try again."),
                Instant::now(),
            );
        }
        self.active_request = 0;
        if self.voice_status.update(Event::Finished(None)) {
            self.ended_wolf = WolfState::Error;
            let detail = "Howl could not start the command. Try again.";
            unsafe { set_text(self.result, detail) };
            self.voice_hint_detail = Some(detail.into());
            self.hint_target = None;
            self.hint_tour = None;
            self.render_voice_status();
            self.say(reply_speech::NOT_STARTED);
            self.schedule_hide(6);
        }
        // The task never ran: a microphone waiting for it is restored now.
        self.restore_mic();
    }

    fn render_voice_status(&mut self) {
        self.sync_listening();
        let button_label = match self.voice_status {
            Status::Listening => "Stop &listening (click when done)",
            Status::Working => "&Working...",
            _ if self.mic.is_open() => "Close hands-free &mic",
            _ => "&Push to talk (hold Ctrl+Alt+Space)",
        };
        unsafe { set_text(self.talk_button, button_label) };
        let stop_applies = self.voice_status.stop_applies(self.asking);
        self.set_stop_keys(
            self.mic.watches_stop(stop_applies)
                || reply_speech::watches_stop(&self.speech_window, stop_applies, Instant::now())
                || self.controls.jobs.busy(),
        );
        self.safety.sync(
            stop_applies,
            self.voice_status == Status::Working,
            &self.controls.pause,
        );
        let notice = self.held_notice();
        if let Some(overlay) = &mut self.overlay {
            let hint = self
                .voice_status
                .hint_waiting(self.voice_hint_detail.as_deref(), self.esc_pending);
            if let Some(hint) = hint {
                let target = self.hint_target;
                let shown = self.wolf.unwrap_or_else(|| {
                    wolf::shown(self.voice_status, target.is_some(), self.ended_wolf)
                });
                match &self.hint_tour {
                    Some(tour) => {
                        let steps: Vec<GuideStep> = tour
                            .steps
                            .iter()
                            .map(|step| GuideStep {
                                target: step.bounds.map(target_rect),
                                note: &step.note,
                            })
                            .collect();
                        overlay.show_guide(shown, hint, &steps, tour.current);
                    }
                    None => match details::for_ending(
                        self.voice_status,
                        self.asking,
                        (self.last_request != 0).then_some(self.last_request),
                    ) {
                        Some(details) => overlay.show_ending(shown, hint, target, Some(details)),
                        None => overlay.show_wolf(shown, hint, target),
                    },
                }
            } else if let Some(notice) = notice {
                overlay.show_wolf(
                    WolfState::Idle,
                    Hint {
                        kind: HintKind::Result,
                        text: notice,
                    },
                    None,
                );
            } else if self.mic.is_open() {
                overlay.show_wolf(
                    WolfState::Listening,
                    Hint {
                        kind: HintKind::Progress,
                        text: OPEN_MIC_HINT,
                    },
                    None,
                );
            } else {
                overlay.hide();
            }
        }
        self.app_refresh();
    }

    /// What the listener should hear from now on.
    fn listening_mode(&self) -> ListenMode {
        live_listening_mode(
            listening_mode(
                self.voice_status == Status::Working,
                self.asking,
                self.mic.is_open(),
            ),
            self.live.is_on(),
        )
    }

    /// Match the listener thread to [`App::listening_mode`].
    fn sync_listening(&mut self) {
        let mode = self.listening_mode();
        if self.hands_free.is_none() {
            if mode == ListenMode::Off {
                return;
            }
            self.hands_free = HandsFree::start(self.command, STOP_EVENT).ok();
        }
        if let Some(hands_free) = &self.hands_free {
            hands_free.set_mode(mode, self.mic.session());
        }
    }

    /// Act on what the listener thread reported. It runs while a command is active or
    /// the open microphone is on, which is exactly when the tray timer runs.
    fn drain_heard(&mut self) {
        loop {
            let heard = match self.hands_free.as_ref().map(HandsFree::heard) {
                Some(Ok(heard)) => heard,
                _ => return,
            };
            match heard {
                Heard::Utterance {
                    session,
                    text,
                    began,
                } => {
                    // Howl's own spoken reply comes back through the microphone: what
                    // overlaps it is dropped whole, never run as an instruction, even
                    // when it arrives after the reply ended.
                    if self.mic.accepts(session) && !self.reply_mute.muted_at(began) {
                        if self.live.is_on() {
                            self.live_heard();
                            // A question on screen is never answered by voice.
                            let route = live_session::State {
                                question: self.question_open_at(began),
                                ..live_session::State::default()
                            }
                            .instruction();
                            if route == live_session::Route::AnswerOnScreen {
                                self.show_hint(live_session::ANSWER_ON_SCREEN, None);
                                continue;
                            }
                        }
                        self.mic.queue(text);
                        self.run_waiting();
                    }
                }
                Heard::Spoken { text, began } => self.spoken_while_running(text, began),
                Heard::Idle => {
                    // Live keeps listening by starting the count over, so the
                    // ordinary 30-second close works again once it ends.
                    if self.live.is_on() {
                        if let Some(hands_free) = &self.hands_free {
                            hands_free.reset_idle();
                        }
                    } else {
                        self.close_mic();
                    }
                }
                Heard::Failed => self.mic_failed(),
            }
        }
    }

    /// Run the utterances that waited: one at a time, while the microphone is open
    /// and no command runs.
    fn run_waiting(&mut self) {
        while self.mic.is_open() {
            let Some(text) = self.mic.next(self.voice_status.stop_applies(self.asking)) else {
                return;
            };
            // A queued utterance was heard before the question on screen was
            // asked: it is never the answer to it, even queued behind the task
            // that asked.
            if self.live.is_on() && self.question_open_at(Instant::now()) {
                self.show_hint(live_session::ANSWER_ON_SCREEN, None);
                continue;
            }
            self.run_heard(text);
        }
    }

    /// A complete hands-free utterance runs like a spoken push-to-talk one.
    fn run_heard(&mut self, text: String) {
        if self.voice_status.is_active() {
            return;
        }
        if self.voice_status != Status::Typing && !self.voice_status.update(Event::TypingOpened) {
            return;
        }
        let target = self.capture_target();
        self.abandon_request();
        self.voice_status.update(Event::Submitted);
        self.clear_hint();
        self.typed = false;
        if self.overlay.is_none() {
            self.overlay = new_overlay();
        }
        self.render_voice_status();
        if !self.send(target, Job::Heard(text)) {
            self.finish_unstarted();
        }
    }

    fn mic_failed(&mut self) {
        if self.live.is_on() {
            // Live cannot listen without a microphone: it ends and says so.
            self.mic.stopped();
            self.end_live(LiveEnd::Unavailable);
            return;
        }
        // A stop watch that could not start is not the user's business; the command
        // runs on without a spoken stop.
        if let Some(notice) = self.mic.failed(self.voice_status.is_active()) {
            // The microphone failed on its own: say so in the tray and take no focus.
            self.mic_changed();
            self.tray_notice(notice);
        }
    }

    /// A tray notice from the icon: no window, no focus, and it goes away by itself.
    fn tray_notice(&mut self, notice: &str) {
        let mut data = self.tray;
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = NIIF_WARNING;
        let title = wide("Howl");
        let title_len = title.len().min(data.szInfoTitle.len());
        data.szInfoTitle[..title_len].copy_from_slice(&title[..title_len]);
        let text = wide(notice);
        let len = text.len().min(data.szInfo.len());
        data.szInfo[..len].copy_from_slice(&text[..len]);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }

    /// The listen a tap started is dropped before it ran, leaving no command and no
    /// box, so the tap can open the microphone instead.
    fn dismiss_unrun_listen(&mut self) {
        self.abandon_request();
        self.question.listen_became_typing();
        if self.voice_status.update(Event::Stopped) {
            self.voice_status.update(Event::Dismissed);
        }
    }

    fn toggle_mic(&mut self) {
        if self.mic.is_open() {
            self.close_mic();
            return;
        }
        if !self.mic.enabled() || self.voice_status.is_active() {
            return;
        }
        if voice::voice_files().is_none() {
            self.open_typing(Some(voice::SETUP_UNAVAILABLE));
            return;
        }
        self.mic.toggle();
        self.mic_changed();
    }

    fn close_mic(&mut self) {
        if !self.mic.is_open() {
            return;
        }
        self.mic.stopped();
        self.mic_changed();
    }

    /// The "Hands-free mic" setting, and the microphone follows it. `keep` saves it
    /// for the next run; Live's own takeover and restore change it in memory only, so
    /// a quit during Live keeps what the user chose.
    fn apply_hands_free(&mut self, enabled: bool, keep: bool) {
        self.mic.set_enabled(enabled);
        if keep {
            // Read the file again first, so job limits edited in it since start are
            // kept.
            self.settings = Settings::load();
        }
        self.settings.hands_free = enabled;
        let save_error = if keep {
            self.settings.save().err()
        } else {
            None
        };
        self.mic_changed();
        if let Some(error) = save_error {
            self.tray_notice(&error.to_string());
        }
    }

    /// The tray tip: Live's while it is on and listening, the microphone's otherwise.
    fn tray_tip(&self) -> &'static str {
        self.live
            .tooltip(self.mic.is_open(), self.mic.tooltip(self.hotkey))
    }

    /// The open microphone changed: say so in the tray, and listen accordingly.
    fn mic_changed(&mut self) {
        self.refresh_tip();
        if self.mic.is_open() {
            if self.overlay.is_none() {
                self.overlay = new_overlay();
            }
            let _ = unsafe { SetTimer(Some(self.command), VOICE_TIMER, OPEN_MIC_POLL_MS, None) };
        } else if !self.voice_status.is_active() && self.hide_hint_at.is_none() {
            let _ = unsafe { KillTimer(Some(self.command), VOICE_TIMER) };
        }
        self.render_voice_status();
    }

    /// "Live" in the tray menu: start or end the always-on hands-free session.
    fn toggle_live(&mut self) {
        if self.live.is_on() {
            self.end_live(LiveEnd::Off);
        } else {
            self.begin_live();
        }
    }

    /// Start Live: the hands-free mic is turned on and opened, spoken replies are
    /// turned on, and the session's quiet limit is armed. Both settings' earlier
    /// values are kept to put back when it ends. Neither override is saved, so a quit
    /// during Live keeps the user's own settings.
    fn begin_live(&mut self) {
        let before = Session {
            mic: self.mic.enabled(),
            mic_open: self.mic.is_open(),
            speak: self.speech.enabled(),
        };
        let wants = self.live.start(Instant::now(), before);
        self.controls.log.record(Entry::note(live_session::LIVE_ON));
        self.apply_hands_free(wants.mic, false);
        self.apply_speak_replies(wants.speak, false, false);
        self.open_for_live();
        self.arm_live_timer();
    }

    /// End Live, putting the microphone and spoken-replies settings back exactly as
    /// they were and reopening a microphone that was open before. Nothing is saved.
    /// [`LiveEnd::Quiet`] is the session ending by itself: it says "Live ended." while
    /// replies are still on, and shows it; [`LiveEnd::Unavailable`] shows why no
    /// microphone could open.
    fn end_live(&mut self, reason: LiveEnd) {
        let Some(before) = self.live.end() else {
            return;
        };
        let _ = unsafe { KillTimer(Some(self.command), LIVE_TIMER) };
        self.controls
            .log
            .record(Entry::note(live_session::LIVE_OFF));
        self.apply_hands_free(before.mic, false);
        match reason {
            LiveEnd::Off | LiveEnd::Quiet if before.mic_open => {
                // The typed box (or a task) may hold the microphone: it is opened
                // when it is free.
                self.reopen_mic = !self.mic.is_open();
                self.restore_mic();
            }
            _ => {
                // A microphone that failed is not reopened behind the user's back.
                self.reopen_mic = false;
                self.close_mic();
            }
        }
        if reason == LiveEnd::Quiet {
            // Said first: putting replies back can switch the voice off, and a
            // default install had them off before Live turned them on.
            // About no request, so a Stop of an earlier one does not keep it quiet:
            // the hush clears with the Live end as it does with the next request.
            self.speech.live_ended();
            self.speak(live_session::ENDED);
            self.show_live_notice(live_session::ENDED);
            // The setting goes back without cutting the sentence just spoken.
            self.speech.set_offered(before.speak);
        } else {
            self.apply_speak_replies(before.speak, false, false);
            if reason == LiveEnd::Unavailable {
                self.show_live_notice(live_session::UNAVAILABLE);
            }
        }
        self.render_voice_status();
    }

    /// Show a fixed Live notice where the user sees it, even with the tray idle: the
    /// status is often Hidden when a session ends, and a hidden hint shows nothing.
    /// It stays for [`NOTICE_LIMIT`], so the first idle render does not hide it.
    fn show_live_notice(&mut self, notice: &'static str) {
        unsafe { set_text(self.result, notice) };
        self.voice_hint_detail = Some(notice.into());
        self.notice = Some((notice, Instant::now() + NOTICE_LIMIT));
        if self.overlay.is_none() {
            self.overlay = new_overlay();
        }
        self.render_voice_status();
        self.schedule_hide(NOTICE_LIMIT.as_secs());
    }

    /// The Live notice still on screen, if any: it outlives the idle status.
    fn held_notice(&self) -> Option<&'static str> {
        self.notice
            .filter(|(_, until)| Instant::now() < *until)
            .map(|(notice, _)| notice)
    }

    /// Open the microphone for Live whenever it should be listening, or end Live when
    /// it cannot be opened at all. The typed box and a held shortcut keep it closed;
    /// closing them asks again.
    fn open_for_live(&mut self) {
        let want = live_session::mic_want(
            self.live.is_on(),
            self.mic.is_open(),
            self.box_open(),
            voice::shortcut_held(),
            self.voice_status.is_active(),
            voice::voice_files().is_some(),
        );
        match want {
            live_session::MicWant::Open => self.toggle_mic(),
            live_session::MicWant::Unavailable => self.end_live(LiveEnd::Unavailable),
            live_session::MicWant::Nothing => {}
        }
    }

    /// Whether the typed command box is open.
    fn box_open(&self) -> bool {
        unsafe { IsWindowVisible(self.command).as_bool() }
    }

    /// Open the microphone again once nothing else holds it, for Live or a session
    /// that ended wanting it open. The box and a running task hold it until done.
    fn restore_mic(&mut self) {
        if self.mic.is_open() {
            self.reopen_mic = false;
            return;
        }
        if self.voice_status.is_active() || self.box_open() {
            return;
        }
        if std::mem::take(&mut self.reopen_mic) {
            self.toggle_mic();
        }
    }

    /// An utterance Live accepted: its quiet limit starts over.
    fn live_heard(&mut self) {
        if self.live.heard(Instant::now()) {
            self.arm_live_timer();
        }
    }

    /// Arm the timer for what is left of the quiet limit.
    fn arm_live_timer(&mut self) {
        if let Some(left) = self.live.time_left(Instant::now()) {
            let _ = unsafe {
                SetTimer(
                    Some(self.command),
                    LIVE_TIMER,
                    u32::try_from(left.as_millis()).unwrap_or(u32::MAX).max(1),
                    None,
                )
            };
        }
    }

    /// The quiet limit fired: end Live if it really passed, or wait out what is left.
    fn live_timer(&mut self) {
        if self.live.quiet(Instant::now()) {
            self.end_live(LiveEnd::Quiet);
        } else if self.live.is_on() {
            self.arm_live_timer();
        } else {
            // A timer that outlived its session is not left repeating.
            let _ = unsafe { KillTimer(Some(self.command), LIVE_TIMER) };
        }
    }

    /// After a command ends, Live listens again if it is still on, and a microphone
    /// that waited for the task is restored.
    fn live_after_finish(&mut self) {
        self.open_for_live();
        self.restore_mic();
    }

    /// Whether a question, approval, preview step, delete prompt, planner question or
    /// control clarification is open now, or was open when `at` was heard.
    fn question_open_at(&self, at: Instant) -> bool {
        live_session::Waiting {
            prompt: self.asking || self.controls.step.is_waiting(),
            planner_question: live_session::question_open(
                self.question.asked.map(|(_, at)| at),
                at,
            ),
            clarification: self
                .pending_clarification
                .as_ref()
                .is_some_and(|(_, asked, _)| live_session::question_open(Some(*asked), at)),
            during: self.questions.blocks(at),
        }
        .open()
    }

    /// A Preview step waiting for Go, Skip or Stop counts as a question window: what
    /// was heard during it is dropped even when it is handled after the step's answer.
    fn sync_preview_question(&mut self) {
        let waiting = self.controls.step.is_waiting();
        if waiting == self.preview_waiting {
            return;
        }
        self.preview_waiting = waiting;
        let now = Instant::now();
        if waiting {
            self.questions.opened(now);
        } else {
            self.questions.closed(now);
        }
    }

    /// Words heard while a command runs, from its stop watch: while Live is on they
    /// are the running task's correction, unless a question waits or they are
    /// Howl's own reply. They never start a second task.
    fn spoken_while_running(&mut self, text: String, began: Instant) {
        if !self.live.is_on() {
            return;
        }
        let route = live_session::State {
            task: self.voice_status.is_active(),
            question: self.question_open_at(began),
            takes: self.corrections.takes(),
            muted: self.reply_mute.muted_at(began),
        }
        .while_running();
        if route == live_session::Route::Echo {
            // Howl's own reply is not an utterance anybody made.
            return;
        }
        self.live_heard();
        match route {
            live_session::Route::Echo => {}
            live_session::Route::AnswerOnScreen => {
                self.show_hint(live_session::ANSWER_ON_SCREEN, None);
            }
            live_session::Route::Correction => {
                if let Some(entry) = live_session::take_correction(&text, &self.corrections) {
                    self.controls.log.record(entry);
                    self.voice_hint_detail = Some("Correction sent.".into());
                    self.render_voice_status();
                } else {
                    self.show_hint(correction::QUICK_COMMAND, None);
                }
            }
            live_session::Route::Refused => self.show_hint(correction::QUICK_COMMAND, None),
            live_session::Route::Late => {
                self.show_hint("The task has finished. Nothing was sent.", None);
            }
            live_session::Route::StartTask => {}
        }
    }

    fn set_tray_tip(&mut self, tip: &str) {
        set_tip(&mut self.tray, tip);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &self.tray);
        }
    }

    /// The stop keys are watched only while a command is listening or running, or its step
    /// question is open, a reply may play, or a Howl Jr job runs or is paused.
    fn set_stop_keys(&mut self, wanted: bool) {
        if wanted != self.stop_keys.is_some() {
            self.stop_keys = wanted
                .then(|| unsafe { StopKeys::watch(self.command) })
                .flatten();
        }
    }

    unsafe fn keyboard(&mut self, msg: &MSG) -> bool {
        if models_window::dialog_message(msg) || notes_window::dialog_message(msg) {
            return true;
        }
        unsafe {
            let foreground = GetForegroundWindow();
            let app = self
                .app_window
                .map(|window| window.hwnd())
                .unwrap_or_default();
            if foreground != self.command
                && foreground != self.wizard_ui.window
                && foreground != app
            {
                return false;
            }
            if foreground == app && !app.is_invalid() {
                if msg.message == WM_KEYDOWN && msg.wParam.0 == VK_ESCAPE.0 as usize {
                    // While a request runs, both Esc presses belong to the stop
                    // hook, so the window stays. Otherwise Esc closes it.
                    if !self.voice_status.is_active() {
                        self.hide_app_window();
                    }
                    return true;
                }
                if let Some(window) = self.app_window
                    && window.dialog_message(msg)
                {
                    return true;
                }
                return IsDialogMessageW(app, msg).as_bool();
            }
            if msg.message == WM_KEYDOWN {
                if msg.wParam.0 == VK_ESCAPE.0 as usize {
                    self.escape(foreground);
                    return true;
                }
                if foreground == self.wizard_ui.window
                    && msg.wParam.0 == VK_SPACE.0 as usize
                    && (msg.lParam.0 & (1 << 30)) == 0
                    && self.wizard.borrow().step == WizardStep::TryVoice
                    && !matches!(
                        self.wizard.borrow().practice,
                        PracticeState::Starting | PracticeState::Listening { .. }
                    )
                    && self.wizard.borrow().primary_button_enabled()
                {
                    self.start_practice_listening();
                    return true;
                }
            } else if msg.message == WM_KEYUP
                && foreground == self.wizard_ui.window
                && msg.wParam.0 == VK_SPACE.0 as usize
                && self.wizard.borrow().step == WizardStep::TryVoice
            {
                match self.wizard.borrow().practice {
                    PracticeState::Starting => {
                        self.voice_cancel.borrow().store(true, Ordering::Relaxed);
                        return true;
                    }
                    PracticeState::Listening { .. } => {
                        self.voice_release.borrow().store(true, Ordering::Relaxed);
                        return true;
                    }
                    _ => {}
                }
            }
            IsDialogMessageW(foreground, msg).as_bool()
        }
    }

    /// Esc in the typed box or the wizard hides it; hiding the wizard ends the demo.
    unsafe fn escape(&mut self, window: HWND) {
        unsafe {
            self.stop_active_audio();
            // Hidden first: closing the box restores the microphone it held, and an
            // open box still counts as holding it.
            let _ = ShowWindow(window, SW_HIDE);
            if window == self.command {
                if self.correcting {
                    self.correcting = false;
                    self.resume_after_correction();
                } else {
                    self.close_typing();
                }
                self.open_for_live();
            }
            if window == self.wizard_ui.window {
                self.leave_demo();
            }
        }
    }

    unsafe fn menu(&mut self, at: POINT) -> Result<()> {
        unsafe {
            self.capture_target();
            let menu = self.build_menu()?;
            let _ = SetForegroundWindow(self.command);
            // While the Stop bar shows, the menu opens above or beside it, never over
            // Continue and Stop.
            let bar = self.safety.bar_rect().map(|rect| TPMPARAMS {
                cbSize: size_of::<TPMPARAMS>() as u32,
                rcExclude: rect,
            });
            let flags = TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON;
            let selection = TrackPopupMenuEx(
                menu,
                if bar.is_some() {
                    flags | TPM_VERTICAL
                } else {
                    flags
                }
                .0,
                at.x,
                at.y,
                self.command,
                bar.as_ref().map(|params| params as *const TPMPARAMS),
            );
            let _ = PostMessageW(Some(self.command), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            self.control_event(selection.0 as usize, 0);
            Ok(())
        }
    }

    /// The tray menu's items, in order, without showing it: a test reads the real
    /// menu this way, with no desktop.
    unsafe fn build_menu(&mut self) -> Result<HMENU> {
        unsafe {
            let menu = CreatePopupMenu()?;
            let built = (|| -> Result<()> {
                AppendMenuW(menu, MF_STRING, OPEN_HOWL, w!("Open Howl"))?;
                AppendMenuW(menu, MF_STRING, OPEN, w!("Type a command..."))?;
                self.menu_tasks = saved::append_menu(menu)?;
                AppendMenuW(menu, MF_STRING, TALK, w!("Push to talk"))?;
                AppendMenuW(menu, MF_STRING, SETUP, w!("Setup guide && voice..."))?;
                AppendMenuW(menu, MF_STRING, SETTINGS, w!("Models..."))?;
                AppendMenuW(menu, MF_STRING, NOTES, w!("Notes..."))?;
                let preview_state = if self.preview_first {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                };
                AppendMenuW(menu, preview_state, PREVIEW_FIRST, w!("Preview first"))?;
                let drive_state = if self.drive_mode {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                };
                AppendMenuW(
                    menu,
                    drive_state,
                    DRIVE_MODE,
                    w!("Drive mode: type in front, key by key"),
                )?;
                let mic_state = if self.mic.enabled() {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                };
                AppendMenuW(menu, mic_state, OPEN_MIC, w!("Hands-free mic"))?;
                let speak_state = if self.speech.enabled() {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                };
                AppendMenuW(menu, speak_state, SPEAK_REPLIES, w!("Speak replies"))?;
                let live_state = if self.live.is_on() {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                };
                AppendMenuW(
                    menu,
                    live_state,
                    LIVE,
                    w!("Live (hands-free, speaks replies)"),
                )?;
                AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?;
                // Each Howl Jr job, with an item that stops it alone.
                let jobs = self.controls.jobs.list(Instant::now());
                self.menu_job = jobs.first().map(|row| row.number);
                for row in &jobs {
                    let text = HSTRING::from(row.menu_text());
                    AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, &text)?;
                    let stop = HSTRING::from(crate::jobs::stop_label(row.number));
                    let stop_state = if row.state == crate::jobs::JobState::Stopping {
                        MF_STRING | MF_GRAYED
                    } else {
                        MF_STRING
                    };
                    AppendMenuW(menu, stop_state, STOP_JOB, &stop)?;
                }
                let stop_state = if self.voice_status.is_active() || !jobs.is_empty() {
                    MF_STRING
                } else {
                    MF_STRING | MF_GRAYED
                };
                // The existing Stop ends the foreground command and every job.
                let stop_text = if jobs.is_empty() {
                    w!("Stop current command")
                } else {
                    w!("Stop everything")
                };
                AppendMenuW(menu, stop_state, STOP, stop_text)?;
                AppendMenuW(menu, MF_STRING, ACTIVITY_LOG, w!("Activity log"))?;
                AppendMenuW(menu, MF_STRING, CLEAR_LOG, w!("Clear activity log..."))?;
                AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null())?;
                AppendMenuW(menu, MF_STRING, EXIT, w!("Quit Howl"))?;
                Ok(())
            })();
            match built {
                Ok(()) => Ok(menu),
                Err(error) => {
                    let _ = DestroyMenu(menu);
                    Err(error)
                }
            }
        }
    }

    unsafe fn control_event(&mut self, id: usize, param: isize) {
        unsafe {
            match id {
                TALK if self.mic.is_open() => {
                    self.close_mic();
                    // Live keeps listening: the microphone it had is opened again.
                    self.open_for_live();
                }
                TALK => self.start_voice(HoldMode::Button),
                RUN => self.submit_typed(false),
                RUN_BACKGROUND => self.submit_typed(true),
                STOP => self.stop_command(),
                STOP_JOB => self.stop_job(),
                ACTIVITY_LOG => self.open_activity_log(),
                PREVIEW_FIRST => self.preview_first = !self.preview_first,
                DRIVE_MODE => self.drive_mode = !self.drive_mode,
                OPEN_MIC => self.apply_hands_free(!self.mic.enabled(), true),
                SPEAK_REPLIES => self.toggle_speak_replies(),
                LIVE => self.toggle_live(),
                CLEAR_LOG => self.clear_activity_log(),
                OPEN => self.open_command(),
                OPEN_HOWL => self.open_app_window(),
                SETTINGS => self.open_settings(),
                NOTES => notes_window::open(self.user_window().map(|target| target.hwnd)),
                // Only the app is taken from the run: the user writes the rule.
                REMEMBER => {
                    let app = self.runs.lock().taught_app(param as u64);
                    if let Some(app) = app {
                        notes_window::review(&app);
                    }
                }
                SETUP => self.open_wizard(decode_setup_step(param)),
                WIZ_PRIMARY => self.wizard_primary_action(),
                WIZ_SECONDARY => self.wizard_secondary_action(),
                WIZ_SETTINGS => self.open_mic_settings(),
                WIZ_BACK => self.wizard_back(),
                WIZ_SKIP => self.finish_wizard(true),
                WIZ_NEXT => self.wizard_next(),
                WINDOW_CLOSED => {
                    if !IsWindowVisible(self.wizard_ui.window).as_bool() {
                        self.leave_demo();
                    }
                    self.stop_active_audio();
                    if !IsWindowVisible(self.command).as_bool() {
                        if self.correcting {
                            self.correcting = false;
                            self.resume_after_correction();
                        }
                        self.close_typing();
                    }
                }
                EXIT => {
                    self.stop_active_audio();
                    PostQuitMessage(0);
                }
                id if id >= saved::MENU_FIRST => self.saved_task(id),
                _ => {}
            }
            if matches!(
                id,
                PREVIEW_FIRST | DRIVE_MODE | OPEN_MIC | SPEAK_REPLIES | LIVE
            ) {
                self.app_refresh();
            }
        }
    }

    /// A click on the tray icon: the left button opens the app window, the right
    /// one the menu.
    fn tray_event(&mut self, event: u32, at: POINT) -> Result<()> {
        match tray_action(event) {
            TrayAction::OpenApp => self.open_app_window(),
            TrayAction::Menu => unsafe { self.menu(at)? },
            TrayAction::None => {}
        }
        Ok(())
    }

    /// Open the app window, or bring it forward. Only a click on the tray icon calls
    /// this, so it may take the front; what happens inside it never does.
    fn open_app_window(&mut self) {
        // The window the user was in, captured before the app window takes the front.
        self.capture_target();
        if self
            .app_window
            .is_some_and(|window| unsafe { !IsWindow(Some(window.hwnd())) }.as_bool())
        {
            self.app_window = None;
        }
        let window = match self.app_window {
            Some(window) => window,
            None => {
                let dpi = unsafe { GetDpiForSystem() } as i32;
                let log = self.controls.log.path().map(std::path::Path::to_path_buf);
                let made = AppWindow::create(self.app_events.clone(), dpi, log, self.runs.clone());
                self.app_window = made;
                match made {
                    Some(window) => window,
                    None => return,
                }
            }
        };
        window.open();
        self.app_refresh();
    }

    /// The pill's Details link, or a recent run: open the app window on that run.
    /// The user asked for it, so it may come forward.
    fn open_app_window_on_run(&mut self, run_id: u64) {
        self.runs.lock().show(run_id);
        self.open_app_window();
        // An explicit Details is for that run: it shows Home, not the page the
        // window was left on. An ordinary reopen still remembers its page.
        if let Some(window) = self.app_window {
            window.show_home();
        }
    }

    /// Close the shown run with the ending the worker reported.
    fn end_run(&mut self, finished: &Finished) {
        let id = self.active_request;
        if id == 0 {
            return;
        }
        let end = End::of(finished.outcome, finished.question);
        let facts = finished.run.clone().unwrap_or_default();
        // Push-to-talk starts no run when it is sent: it gets one run here, never a
        // second. Its request is filled in by the ending below, already masked.
        self.runs.lock().ensure(
            id,
            finished.target.as_ref().map(|target| target.title.as_str()),
            SystemTime::now(),
            Instant::now(),
        );
        let ending = if facts.ending.is_empty() {
            finished
                .pill
                .clone()
                .unwrap_or_else(|| finished.detail.clone())
        } else {
            facts.ending.clone()
        };
        self.runs.lock().end(
            id,
            Ending {
                end,
                request: &facts.request,
                ending: &ending,
                reply: facts.reply.as_deref(),
            },
            Instant::now(),
        );
        if let Some(app) = &facts.teaches {
            self.runs.lock().offer(id, app);
        }
    }

    /// Hide the app window. It keeps everything it holds for the next open.
    fn hide_app_window(&mut self) {
        if let Some(window) = self.app_window {
            window.hide();
        }
    }

    /// Act on what the app window asked for. It runs on the tray's loop, never
    /// inside the window's own procedure.
    fn drain_app_events(&mut self) {
        for event in self.app_events.take() {
            match event {
                AppEvent::Run(text) => self.run_from_app(&text),
                AppEvent::Talk => self.start_voice(HoldMode::Button),
                AppEvent::Recapture(previous) => self.recapture_target(previous),
                AppEvent::Command(command) => {
                    let id = Self::section_command_id(command);
                    unsafe { self.control_event(id, 0) };
                    // The sections show what the command changed.
                    if let Some(window) = self.app_window {
                        window.set_options(self.app_options());
                    }
                }
            }
        }
    }

    /// The tray menu item a section command is: the section runs the same code.
    fn section_command_id(command: SectionCommand) -> usize {
        match command {
            SectionCommand::PreviewFirst => PREVIEW_FIRST,
            SectionCommand::DriveMode => DRIVE_MODE,
            SectionCommand::HandsFreeMic => OPEN_MIC,
            SectionCommand::SpeakReplies => SPEAK_REPLIES,
            SectionCommand::Live => LIVE,
            SectionCommand::ClearLog => CLEAR_LOG,
            SectionCommand::OpenLog => ACTIVITY_LOG,
            SectionCommand::Notes => NOTES,
        }
    }

    /// The user came back to the app window: what they type now acts in the
    /// window they left, not in the one from the earlier tray click. A window
    /// that was in front before it, unless that was Howl's own, decides; else
    /// the usual search does. Nothing is brought forward.
    fn recapture_target(&mut self, previous: isize) {
        let previous = HWND(previous as *mut _);
        let mut target = None;
        if !previous.is_invalid() {
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(previous, Some(&mut pid)) };
            if pid != std::process::id() {
                let mut buffer = [0u16; 512];
                let len = unsafe { GetWindowTextW(previous, &mut buffer) }.max(0) as usize;
                target = Some(TargetWindow {
                    hwnd: previous.0 as isize,
                    title: String::from_utf16_lossy(&buffer[..len]),
                });
            }
        }
        let target = target.or_else(|| live::find_target_window(std::process::id()));
        if let Some(target) = target
            && self.target.as_ref().map(|old| old.hwnd) != Some(target.hwnd)
        {
            self.pending_clarification = None;
            self.target = Some(target);
            self.update_target_label();
        }
    }

    /// Run a command typed in the app window, through the same entry as the small
    /// box: same safety, preview, stop, log and target.
    fn run_from_app(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        self.submit_text(text.to_owned(), false, false);
    }

    /// Show what the tray knows in the app window, if it is open. Only repaints: it
    /// never brings the window forward.
    fn app_refresh(&self) {
        if let Some(window) = self.app_window {
            window.set_status(self.app_status());
            window.note_runs();
            window.set_options(self.app_options());
        }
    }

    /// The Settings switches' states, from the same fields the tray menu reads.
    fn app_options(&self) -> log_view::Options {
        log_view::Options {
            preview_first: self.preview_first,
            drive_mode: self.drive_mode,
            hands_free: self.mic.enabled(),
            speak_replies: self.speech.enabled(),
            live: self.live.is_on(),
        }
    }

    /// The status the app window shows, from the same state as the overlay.
    fn app_status(&self) -> AppStatus {
        let line = self
            .voice_status
            .hint(self.voice_hint_detail.as_deref())
            .map(|hint| hint.text.to_owned())
            .unwrap_or_default();
        let wolf = self.wolf.unwrap_or_else(|| {
            wolf::shown(
                self.voice_status,
                self.hint_target.is_some(),
                self.ended_wolf,
            )
        });
        AppStatus {
            word: app_window::word(wolf),
            line,
            running: self.voice_status.is_active(),
            target: self.target.as_ref().map(|target| target.title.clone()),
        }
    }

    unsafe fn open_command(&mut self) {
        unsafe {
            if self.voice_status.is_active() {
                if self.corrections.takes() {
                    self.open_correction(None);
                } else {
                    show(self.command, self.command_edit);
                }
                return;
            }
            self.capture_target();
            self.open_typing(None);
        }
    }

    unsafe fn open_activity_log(&self) {
        let opened = self.controls.log.ensure().and_then(safety::open_log);
        if opened.is_err() {
            unsafe {
                MessageBoxW(
                    Some(self.command),
                    w!("Howl could not open the activity log."),
                    w!("Howl · Activity log"),
                    MB_OK | MB_ICONWARNING,
                );
            }
        }
    }

    unsafe fn clear_activity_log(&self) {
        unsafe {
            if safety::confirm_clear(self.command) && self.controls.log.clear().is_err() {
                MessageBoxW(
                    Some(self.command),
                    w!("Howl could not clear the activity log."),
                    w!("Howl · Activity log"),
                    MB_OK | MB_ICONWARNING,
                );
            }
        }
    }

    unsafe fn open_wizard(&mut self, step: Option<WizardStep>) {
        unsafe {
            if step.is_some_and(|step| step != self.wizard.borrow().step) {
                self.leave_demo();
            }
            self.refresh_voice_status();
            {
                let mut wiz = self.wizard.borrow_mut();
                if let Some(target) = step {
                    wiz.step = target;
                }
                wiz.mic_status = probe_microphone();
                wiz.models = wizard::saved_models();
            }
            self.render_wizard();
            show(self.wizard_ui.window, self.wizard_ui.next);
        }
    }

    unsafe fn open_settings(&self) {
        models_window::open();
    }

    unsafe fn wizard_primary_action(&mut self) {
        unsafe {
            let step = self.wizard.borrow().step;
            match step {
                WizardStep::VoiceModel => self.start_voice_download(),
                WizardStep::MicCheck => {
                    if matches!(
                        self.wizard.borrow().mic_test,
                        MicTestOutcome::Running { .. }
                    ) {
                        self.mic_cancel.borrow().store(true, Ordering::Relaxed);
                    } else {
                        self.start_mic_test();
                    }
                }
                WizardStep::TryIt => {
                    if self.wizard.borrow().demo == DemoState::Running {
                        self.stop_command();
                    } else {
                        self.start_demo();
                    }
                }
                WizardStep::Welcome | WizardStep::QuickGuide | WizardStep::Models => {}
                WizardStep::TryVoice => {
                    let (is_starting, is_listening) = {
                        let wiz = self.wizard.borrow();
                        (
                            matches!(wiz.practice, PracticeState::Starting),
                            matches!(wiz.practice, PracticeState::Listening { .. }),
                        )
                    };
                    if is_starting {
                        self.voice_cancel.borrow().store(true, Ordering::Relaxed);
                    } else if is_listening {
                        self.voice_release.borrow().store(true, Ordering::Relaxed);
                    } else {
                        self.start_practice_listening();
                    }
                }
            }
        }
    }

    unsafe fn wizard_secondary_action(&self) {
        unsafe {
            let step = self.wizard.borrow().step;
            if step == WizardStep::MicCheck {
                self.stop_active_audio();
                {
                    let mut wiz = self.wizard.borrow_mut();
                    wiz.mic_status = probe_microphone();
                    wiz.mic_test = MicTestOutcome::NotRun;
                }
                self.render_wizard();
            }
        }
    }

    unsafe fn open_mic_settings(&self) {
        unsafe {
            let uri = self.wizard.borrow().mic_status.settings_uri();
            if let Some(uri) = uri {
                let target = wide(uri);
                let _ = ShellExecuteW(
                    Some(self.wizard_ui.window),
                    w!("open"),
                    PCWSTR(target.as_ptr()),
                    None,
                    None,
                    SW_SHOWNORMAL,
                );
            }
        }
    }

    /// Run the Try it demo: open a scratch note and have the built-in rules type a line
    /// into it, in preview, so the step waits for the user's Go on the Stop bar.
    fn start_demo(&mut self) {
        self.demo_note = None;
        let state = if self.voice_status.is_active() {
            DemoState::Busy
        } else {
            match DemoNote::open(Some(self.wizard_ui.window)) {
                Err(_) => DemoState::Failed,
                Ok(note) => {
                    let target = note.target();
                    self.demo_note = Some(note);
                    self.abandon_request();
                    self.voice_status.update(Event::TypingOpened);
                    self.voice_status.update(Event::Submitted);
                    self.clear_hint();
                    self.typed = false;
                    if self.overlay.is_none() {
                        self.overlay = new_overlay();
                    }
                    self.render_voice_status();
                    if self.send(Some(target), Job::Demo) {
                        self.demo_request = self.active_request;
                        DemoState::Running
                    } else {
                        self.finish_unstarted();
                        self.demo_note = None;
                        DemoState::Failed
                    }
                }
            }
        };
        self.wizard.borrow_mut().demo = state;
        unsafe { self.render_wizard() };
    }

    /// Leaving the Try it step or the wizard ends the demo and closes its note. A demo
    /// still waiting for Go is stopped; its request stays known until it finishes, so
    /// its end never leaves the note as the target of later requests.
    fn leave_demo(&mut self) {
        if self.demo_request != 0
            && let Some(voice) = &self.voice
        {
            voice.stop(self.demo_request);
        }
        self.demo_note = None;
        self.wizard.borrow_mut().demo = DemoState::Idle;
    }

    unsafe fn wizard_back(&mut self) {
        unsafe {
            self.leave_demo();
            self.stop_active_audio();
            if self.wizard.borrow_mut().go_back() {
                self.render_wizard();
            }
        }
    }

    unsafe fn wizard_next(&mut self) {
        unsafe {
            self.leave_demo();
            self.stop_active_audio();
            let advanced = {
                let mut wiz = self.wizard.borrow_mut();
                let moved = wiz.go_next();
                if moved && wiz.step == WizardStep::MicCheck {
                    wiz.mic_status = probe_microphone();
                }
                moved
            };
            if advanced {
                self.render_wizard();
            } else {
                self.finish_wizard(false);
            }
        }
    }

    unsafe fn finish_wizard(&mut self, _skipped: bool) {
        unsafe {
            self.leave_demo();
            self.stop_active_audio();
            if let Some(marker) = self.first_run_marker.as_deref() {
                let _ = wizard::mark_first_run_complete(marker);
            }
            let _ = ShowWindow(self.wizard_ui.window, SW_HIDE);
        }
    }

    unsafe fn start_voice_download(&self) {
        unsafe {
            let Some(root) = self.voice_root.clone() else {
                let mut wiz = self.wizard.borrow_mut();
                wiz.download = VoiceDownloadState::Failed(SetupError::DiskOrPermission(
                    "LOCALAPPDATA folder is unavailable".into(),
                ));
                drop(wiz);
                self.render_wizard();
                return;
            };
            let reinstall = self.wizard.borrow().voice_ready();
            if let Some(worker) = &self.voice {
                worker.unload();
            }
            {
                let mut wiz = self.wizard.borrow_mut();
                wiz.download = VoiceDownloadState::Downloading(DownloadProgress {
                    stage: "Starting download",
                    percent: 1,
                    detail: "Connecting to download free offline voice files...".into(),
                });
            }
            self.render_wizard();
            let tx = self.worker_tx.clone();
            let notify_hwnd = self.command.0 as usize;
            thread::spawn(move || {
                let report = |progress| {
                    let _ = tx.send(WorkerEvent::DownloadProgress(progress));
                    post_worker_event(notify_hwnd);
                };
                let outcome = if reinstall {
                    setup::reinstall_default_voice(&root, report)
                } else {
                    setup::install_default_voice(&root, report)
                };
                let _ = tx.send(WorkerEvent::DownloadFinished(outcome));
                post_worker_event(notify_hwnd);
            });
        }
    }

    unsafe fn start_mic_test(&self) {
        unsafe {
            self.stop_active_audio();
            let cancel = Arc::new(AtomicBool::new(false));
            *self.mic_cancel.borrow_mut() = Arc::clone(&cancel);
            {
                let mut wiz = self.wizard.borrow_mut();
                wiz.mic_test = MicTestOutcome::Running { level: 0, peak: 0 };
            }
            self.render_wizard();
            let tx = self.worker_tx.clone();
            let notify_hwnd = self.command.0 as usize;
            thread::spawn(move || {
                let outcome = test_microphone_levels(MIC_TEST_DURATION, &cancel, |level| {
                    let _ = tx.send(WorkerEvent::MicLevel(level));
                    post_worker_event(notify_hwnd);
                });
                let _ = tx.send(WorkerEvent::MicFinished(outcome));
                post_worker_event(notify_hwnd);
            });
        }
    }

    unsafe fn start_practice_listening(&self) {
        unsafe {
            self.stop_active_audio();
            let paths = match &self.wizard.borrow().voice_status {
                VoiceInstallStatus::Ready(paths) => paths.clone(),
                _ => return,
            };
            let release = Arc::new(AtomicBool::new(false));
            let cancel = Arc::new(AtomicBool::new(false));
            *self.voice_release.borrow_mut() = Arc::clone(&release);
            *self.voice_cancel.borrow_mut() = Arc::clone(&cancel);
            {
                let mut wiz = self.wizard.borrow_mut();
                wiz.practice = PracticeState::Starting;
            }
            self.render_wizard();
            let tx = self.worker_tx.clone();
            let notify_hwnd = self.command.0 as usize;
            thread::spawn(move || {
                let outcome = listen_until_released(
                    &paths.dll,
                    &paths.model,
                    &release,
                    &cancel,
                    || {
                        let _ = tx.send(WorkerEvent::PracticeStarted);
                        post_worker_event(notify_hwnd);
                    },
                    |partial| {
                        let _ = tx.send(WorkerEvent::PracticePartial(partial.to_string()));
                        post_worker_event(notify_hwnd);
                    },
                );
                let _ = tx.send(WorkerEvent::PracticeFinished(outcome));
                post_worker_event(notify_hwnd);
            });
        }
    }

    fn stop_active_audio(&self) {
        self.mic_cancel.borrow().store(true, Ordering::Relaxed);
        self.voice_cancel.borrow().store(true, Ordering::Relaxed);
    }

    fn refresh_voice_status(&self) {
        let status = detect_configured_voice_install(self.voice_root.as_deref());
        self.wizard.borrow_mut().voice_status = status;
    }

    unsafe fn drain_worker_events(&self) {
        unsafe {
            let mut wizard_dirty = false;
            while let Ok(event) = self.worker_rx.try_recv() {
                match event {
                    WorkerEvent::CorrectionFinished(end) => {
                        let text = match end {
                            CorrectionEnd::Took => "Correction sent to the task.".to_owned(),
                            CorrectionEnd::Silent => "No correction was heard.".to_owned(),
                            CorrectionEnd::Late => {
                                "The task ended before your correction was heard.".to_owned()
                            }
                            CorrectionEnd::Failed(problem) => {
                                format!("Could not listen for a correction: {problem}")
                            }
                        };
                        // The box's own prompt stays while it is open.
                        if !self.correcting {
                            set_text(self.result, &text);
                        }
                    }
                    WorkerEvent::DownloadProgress(progress) => {
                        self.wizard.borrow_mut().download =
                            VoiceDownloadState::Downloading(progress);
                        wizard_dirty = true;
                    }
                    WorkerEvent::DownloadFinished(result) => {
                        {
                            let mut wiz = self.wizard.borrow_mut();
                            match result {
                                Ok(paths) => {
                                    wiz.voice_status = VoiceInstallStatus::Ready(paths);
                                    wiz.download = VoiceDownloadState::Idle;
                                }
                                Err(err) => {
                                    wiz.download = VoiceDownloadState::Failed(err);
                                }
                            }
                        }
                        wizard_dirty = true;
                    }
                    WorkerEvent::MicLevel(level) => {
                        let mut wiz = self.wizard.borrow_mut();
                        if let MicTestOutcome::Running { peak, .. } = wiz.mic_test {
                            wiz.mic_test = MicTestOutcome::Running {
                                level,
                                peak: peak.max(level),
                            };
                            wizard_dirty = true;
                        }
                    }
                    WorkerEvent::MicFinished(result) => {
                        let mut wiz = self.wizard.borrow_mut();
                        match result {
                            Ok(peak) if peak >= SPEECH_LEVEL_THRESHOLD => {
                                wiz.mic_test = MicTestOutcome::Passed { peak };
                            }
                            Ok(_) => {
                                wiz.mic_test = MicTestOutcome::NoSound;
                            }
                            Err(status) => {
                                wiz.mic_status = status.clone();
                                wiz.mic_test = MicTestOutcome::Error(status);
                            }
                        }
                        wizard_dirty = true;
                    }
                    WorkerEvent::PracticeStarted => {
                        self.wizard.borrow_mut().practice = PracticeState::Listening {
                            partial: String::new(),
                        };
                        wizard_dirty = true;
                    }
                    WorkerEvent::PracticePartial(partial) => {
                        self.wizard.borrow_mut().practice = PracticeState::Listening { partial };
                        wizard_dirty = true;
                    }
                    WorkerEvent::PracticeFinished(result) => {
                        let next_state = match result {
                            Ok(Some(transcript)) => {
                                let outcome = run_practice_demo(&transcript);
                                if outcome == StepOutcome::Completed(Verification::Verified) {
                                    PracticeState::Succeeded { transcript }
                                } else {
                                    PracticeState::Unmatched { transcript }
                                }
                            }
                            Ok(None) => PracticeState::Error(
                                "No speech was heard. Hold Space or click Start listening, speak clearly, then release.".into(),
                            ),
                            Err(message) => PracticeState::Error(message),
                        };
                        self.wizard.borrow_mut().practice = next_state;
                        wizard_dirty = true;
                    }
                }
            }
            if wizard_dirty {
                self.render_wizard();
            }
        }
    }

    unsafe fn render_wizard(&self) {
        unsafe {
            let wiz = self.wizard.borrow();
            let ui = &self.wizard_ui;
            set_text(ui.badge, wiz.step.badge());
            set_text(ui.heading, wiz.step.heading());
            let layout = wiz.step.layout();
            move_control(&ui.layout, ui.body, layout.body);
            move_control(&ui.layout, ui.status, layout.status);
            set_text(ui.body, wiz.step.body());
            set_text(ui.status, &wiz.status_text());
            set_text(ui.next, wiz.step.next_button_label());

            let _ = EnableWindow(ui.back, wiz.step.prev().is_some() && !wiz.is_busy());
            let _ = EnableWindow(ui.next, !wiz.is_busy());
            let _ = ShowWindow(
                ui.skip,
                if wiz.step == WizardStep::TryVoice {
                    SW_HIDE
                } else {
                    SW_SHOW
                },
            );
            let _ = EnableWindow(ui.skip, !wiz.is_busy());

            if let Some(label) = wiz.primary_button_label() {
                set_text(ui.primary, label);
                move_control(&ui.layout, ui.primary, layout.primary);
                let _ = ShowWindow(ui.primary, SW_SHOW);
                let _ = EnableWindow(ui.primary, wiz.primary_button_enabled());
            } else {
                let _ = ShowWindow(ui.primary, SW_HIDE);
            }

            if let Some(label) = wiz.secondary_button_label() {
                set_text(ui.secondary, label);
                let rect = match wiz.step {
                    WizardStep::MicCheck => [184, 206, 112, 30],
                    WizardStep::TryVoice => [184, 206, 196, 30],
                    _ => [282, 206, 112, 30],
                };
                move_control(&ui.layout, ui.secondary, rect);
                let _ = ShowWindow(ui.secondary, SW_SHOW);
                let _ = EnableWindow(ui.secondary, !wiz.is_busy());
            } else {
                let _ = ShowWindow(ui.secondary, SW_HIDE);
            }

            if let Some(label) = wiz.settings_button_label() {
                set_text(ui.settings_link, label);
                move_control(&ui.layout, ui.settings_link, [306, 206, 152, 30]);
                let _ = ShowWindow(ui.settings_link, SW_SHOW);
                let _ = EnableWindow(ui.settings_link, true);
            } else {
                let _ = ShowWindow(ui.settings_link, SW_HIDE);
            }

            if let Some(percent) = wiz.progress_percent() {
                let _ = ShowWindow(ui.progress, SW_SHOW);
                SendMessageW(
                    ui.progress,
                    PBM_SETPOS,
                    Some(WPARAM(usize::from(percent.min(100)))),
                    None,
                );
            } else {
                let _ = ShowWindow(ui.progress, SW_HIDE);
            }
        }
    }
}

fn run_practice_demo(transcript: &str) -> StepOutcome {
    let snapshot = Snapshot {
        version: 1,
        quality: TreeQuality::Usable,
        elements: vec![
            Element {
                reference: ElementRef { snapshot: 1, id: 1 },
                role: Role::Button,
                name: "Save".into(),
            },
            Element {
                reference: ElementRef { snapshot: 1, id: 2 },
                role: Role::Button,
                name: "Cancel".into(),
            },
        ],
    };
    let mut reader = FixtureUi::new(snapshot.clone(), []);
    let mut events = FixtureUi::new(snapshot.clone(), []);
    let mut actions = FixtureExecutor::new(snapshot, events.event_sink());
    shell::execute_command(
        &mut SplitScope {
            reader: &mut reader,
            events: &mut events,
            actions: &mut actions,
        },
        transcript,
        true,
        None,
        None,
        Duration::from_millis(200),
    )
    .outcome
}

impl Drop for App {
    fn drop(&mut self) {
        self.stop_keys = None;
        self.stop_active_audio();
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.tray);
            if self.hotkey {
                let _ = UnregisterHotKey(Some(self.command), HOTKEY);
            }
            let _ = DestroyWindow(self.command);
            let _ = DestroyWindow(self.wizard_ui.window);
            // Its windows are gone: the class is not left for the next tray in this
            // process (tests start several, one after another).
            let _ = UnregisterClassW(CLASS, Some(self.wizard_ui.layout.instance));
        }
    }
}

static STOP_WINDOW: AtomicIsize = AtomicIsize::new(0);
static STOP_TAP: Mutex<DoubleTap> = Mutex::new(DoubleTap::new());

/// While a command is active: Esc twice within a second, watched without taking the key
/// from the app in front, or Ctrl+Alt+Esc while the shortcut is still held.
struct StopKeys {
    window: HWND,
    hook: Option<HHOOK>,
    held: bool,
}

impl StopKeys {
    unsafe fn watch(window: HWND) -> Option<Self> {
        *STOP_TAP.lock().unwrap_or_else(PoisonError::into_inner) = DoubleTap::new();
        STOP_WINDOW.store(window.0 as isize, Ordering::Relaxed);
        unsafe {
            let instance = GetModuleHandleW(None)
                .ok()
                .map(|module| HINSTANCE(module.0));
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(stop_key_hook), instance, 0).ok();
            let held = RegisterHotKey(
                Some(window),
                STOP_WHILE_HELD_HOTKEY,
                MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                VK_ESCAPE.0.into(),
            )
            .is_ok();
            (hook.is_some() || held).then_some(Self { window, hook, held })
        }
    }
}

impl Drop for StopKeys {
    fn drop(&mut self) {
        unsafe {
            if let Some(hook) = self.hook {
                let _ = UnhookWindowsHookEx(hook);
            }
            if self.held {
                let _ = UnregisterHotKey(Some(self.window), STOP_WHILE_HELD_HOTKEY);
            }
        }
        STOP_WINDOW.store(0, Ordering::Relaxed);
    }
}

/// A step question's box closed without OK. If that close was the first Esc of a double
/// tap, wait out the tap window, taking only the Stop it may post, so a second Esc counts
/// as Stop and not as a no. Every other message stays queued for the main loop.
unsafe fn await_second_escape(stop: &StopCheck) {
    let waiting = || {
        STOP_TAP
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .waiting(unsafe { GetTickCount() })
    };
    while !stop.stopped() && waiting() {
        unsafe {
            // Wakes for the keyboard hook too, which runs while messages are peeked.
            let _ = MsgWaitForMultipleObjects(None, false, 20, QS_ALLINPUT);
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, STOP_EVENT, STOP_EVENT, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
        }
    }
}

/// Sees every Esc and always passes it on, so the app in front still gets it.
unsafe extern "system" fn stop_key_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if code >= 0 {
            let key = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
            if key.vkCode == u32::from(VK_ESCAPE.0) {
                let mut tap = STOP_TAP.lock().unwrap_or_else(PoisonError::into_inner);
                match wparam.0 as u32 {
                    WM_KEYDOWN | WM_SYSKEYDOWN => {
                        // The first Esc only says the second one stops; the second
                        // stops, exactly as before.
                        let shown = match tap.press(key.time) {
                            Press::Second => Some(STOP_EVENT),
                            Press::First => Some(ESC_WAITING),
                            Press::Repeat => None,
                        };
                        if let Some(message) = shown {
                            let window = STOP_WINDOW.load(Ordering::Relaxed);
                            if window != 0 {
                                let _ = PostMessageW(
                                    Some(HWND(window as *mut _)),
                                    message,
                                    WPARAM(0),
                                    LPARAM(0),
                                );
                            }
                        }
                    }
                    WM_KEYUP | WM_SYSKEYUP => tap.key_up(),
                    _ => {}
                }
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }
}

/// Copy `text` into a fixed wide buffer, cut to fit and always ended with a nul.
fn fill_wide(buffer: &mut [u16], text: &str) {
    let room = buffer.len().saturating_sub(1);
    let mut length = 0;
    for unit in text.encode_utf16().take(room) {
        buffer[length] = unit;
        length += 1;
    }
    // Do not end on half of a surrogate pair.
    if length > 0 && (0xD800..0xDC00).contains(&buffer[length - 1]) {
        length -= 1;
    }
    buffer[length..].fill(0);
}

fn post_worker_event(hwnd_raw: usize) {
    unsafe {
        let _ = PostMessageW(
            Some(HWND(hwnd_raw as *mut _)),
            WORKER_EVENT,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

unsafe fn move_control(layout: &Layout, hwnd: HWND, rect: [i32; 4]) {
    let [x, y, width, height] = rect.map(|value| layout.scale(value));
    unsafe {
        let _ = MoveWindow(hwnd, x, y, width, height, true);
    }
}

struct Fonts {
    body: HFONT,
    subheading: HFONT,
    heading: HFONT,
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.body.into());
            let _ = DeleteObject(self.subheading.into());
            let _ = DeleteObject(self.heading.into());
        }
    }
}

#[derive(Clone, Copy)]
struct Layout {
    instance: HINSTANCE,
    dpi: i32,
}

impl Layout {
    fn scale(&self, value: i32) -> i32 {
        (value * self.dpi + 48) / 96
    }

    unsafe fn window(&self, title: PCWSTR, width: i32, height: i32) -> Result<HWND> {
        unsafe {
            let mut frame = RECT {
                right: self.scale(width),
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
        // Stop, pause and Continue take effect here, even inside a menu or box's loop.
        if safety::handle_message(message) {
            return LRESULT(0);
        }
        match message {
            WM_HOTKEY if wparam.0 == STOP_WHILE_HELD_HOTKEY as usize => {
                safety::handle_message(STOP_EVENT);
            }
            WM_CLOSE => {
                let _ = ShowWindow(hwnd, SW_HIDE);
                let _ = PostMessageW(Some(hwnd), CONTROL_EVENT, WPARAM(WINDOW_CLOSED), LPARAM(0));
            }
            WM_CTLCOLORSTATIC => {
                let dc = HDC(wparam.0 as *mut _);
                SetTextColor(dc, COLORREF(GetSysColor(COLOR_WINDOWTEXT)));
                SetBkColor(dc, COLORREF(GetSysColor(COLOR_WINDOW)));
                return LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize);
            }
            DM_GETDEFID if GetDlgItem(Some(hwnd), RUN as i32).is_ok() => {
                return LRESULT(((DC_HASDEFID as isize) << 16) | RUN as isize);
            }
            DM_GETDEFID if GetDlgItem(Some(hwnd), WIZ_NEXT as i32).is_ok() => {
                return LRESULT(((DC_HASDEFID as isize) << 16) | WIZ_NEXT as isize);
            }
            WM_COMMAND => {
                if let Some(id) = control_notification(wparam) {
                    let _ = PostMessageW(Some(hwnd), CONTROL_EVENT, WPARAM(id), LPARAM(0));
                }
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

/// Whether a job starts a run when it is sent: a listen that has heard nothing yet,
/// a background job (the tray menu lists it) and an approved action (it continues
/// the run it was approved in) do not.
fn starts_run(job: &Job) -> bool {
    matches!(job, Job::Typed(_) | Job::Heard(_) | Job::Replay(_))
}

/// The tray's own hidden command window, for a callback that has no App.
pub(super) fn tray_window() -> Option<HWND> {
    unsafe { FindWindowW(CLASS, COMMAND_TITLE).ok() }
}

/// The run view's Stop: the same as Esc twice, posted so the loop of an open
/// approval box answers it too.
pub(super) fn stop_now() {
    if let Some(window) = tray_window() {
        unsafe {
            let _ = PostMessageW(Some(window), STOP_EVENT, WPARAM(0), LPARAM(0));
        }
    }
}

/// The run view's "Remember for next time...": ask the tray to open the Notes window on
/// the app run `run_id` was corrected in.
pub(super) fn remember_clicked(run_id: u64) {
    if let Some(window) = tray_window() {
        unsafe {
            let _ = PostMessageW(
                Some(window),
                CONTROL_EVENT,
                WPARAM(REMEMBER),
                LPARAM(run_id as isize),
            );
        }
    }
}

/// The pill's Details link: ask the tray to open the app window on that run. It
/// runs on the overlay's thread, so it only posts.
pub(super) fn details_clicked(run_id: u64) {
    if let Some(window) = tray_window() {
        unsafe {
            let _ = PostMessageW(
                Some(window),
                RUN_DETAILS,
                WPARAM(run_id as usize),
                LPARAM(0),
            );
        }
    }
}

/// Hide the command box and bring `target`, the window the user was in, to the front, so
/// what runs next acts there. The tray's own thread does this right after the user clicked
/// in the box or the tray menu, while Windows still lets it set the foreground; the command
/// thread's later attempt can be refused, which failed a replay's first click.
unsafe fn hand_back(command: HWND, target: Option<&TargetWindow>) {
    unsafe {
        if let Some(target) = target {
            let _ = SetForegroundWindow(HWND(target.hwnd as *mut _));
        }
        let _ = ShowWindow(command, SW_HIDE);
    }
}

unsafe fn show(window: HWND, focus: HWND) {
    unsafe {
        let _ = ShowWindow(window, SW_SHOW);
        let _ = SetForegroundWindow(window);
        let _ = SetFocus(Some(focus));
    }
}

/// Ask before a sensitive action. No answer within `CONFIRM_TIMEOUT` counts as no, and
/// so does a Stop of the request that asks.
unsafe fn confirm(
    owner: HWND,
    window_title: &str,
    prompt: &ConfirmationDetail,
    stop: &StopCheck,
    hint: Option<&str>,
) -> Answer {
    let Some(mut question) = confirmation_question(window_title, prompt) else {
        return Answer::Declined;
    };
    if let Some(hint) = hint {
        question.add_hint(hint);
    }
    unsafe {
        safety::confirm_timed(owner, &question, CONFIRM_TIMEOUT, stop, || {
            await_second_escape(stop)
        })
    }
}

pub(crate) fn confirmation_question(
    window_title: &str,
    prompt: &ConfirmationDetail,
) -> Option<Shown> {
    let target = &prompt.target;
    let kind = Kind::of_product(prompt.impact);
    if let Some(approval) = &prompt.gesture {
        return Some(
            Shown::of(kind)
                .action(format!("{} in “{window_title}”", approval.words.sentence))
                .note(format!(
                    "This asks about “{target}”. This will act on the live window."
                )),
        );
    }
    let action = match &prompt.operation {
        Operation::Invoke => format!("Activate “{target}”"),
        Operation::DoubleClick => format!("Double-click “{target}”"),
        Operation::Focus => format!("Focus “{target}”"),
        Operation::SetValue(text) if text.is_empty() => format!("Clear “{target}”"),
        Operation::SetValue(text) => format!("Type “{text}” into “{target}”"),
        Operation::Append(text) | Operation::AppendSpoken(text) => {
            format!("Add “{text}” to “{target}”")
        }
        Operation::Toggle => format!("Toggle “{target}”"),
        Operation::Select => format!("Select “{target}”"),
        Operation::Scroll { .. } => format!("Scroll “{target}”"),
        Operation::Explorer(_) => return None,
    };
    Some(
        Shown::of(kind)
            .action(format!("{action} in “{window_title}”"))
            .note("This will act on the live window."),
    )
}

fn target_rect(bounds: Bounds) -> TargetRect {
    TargetRect {
        left: bounds.left,
        top: bounds.top,
        right: bounds.right,
        bottom: bounds.bottom,
    }
}

unsafe fn window_text(window: HWND) -> String {
    unsafe {
        let mut buffer = vec![0u16; GetWindowTextLengthW(window).max(0) as usize + 1];
        let len = GetWindowTextW(window, &mut buffer).max(0) as usize;
        String::from_utf16_lossy(&buffer[..len])
    }
}

unsafe fn set_text(window: HWND, value: &str) {
    unsafe {
        let value = wide(value);
        let _ = SetWindowTextW(window, PCWSTR(value.as_ptr()));
    }
}

/// Sets the tray's tooltip, keeping the icon, callback and version flags: after
/// Explorer restarts, the icon is re-added from this same struct.
fn set_tip(tray: &mut NOTIFYICONDATAW, tip: &str) {
    tray.szTip = [0; 128];
    let text = tip_units(tip, tray.szTip.len() - 1);
    tray.szTip[..text.len()].copy_from_slice(&text);
    tray.uFlags |= NIF_TIP | NIF_SHOWTIP;
}

/// `tip` in UTF-16 within `room` units, cut only between characters, so a long tip
/// keeps the field's closing zero and never ends in half a character.
fn tip_units(tip: &str, room: usize) -> Vec<u16> {
    let mut units = Vec::with_capacity(room);
    let mut buffer = [0; 2];
    for c in tip.chars() {
        let encoded = c.encode_utf16(&mut buffer);
        if units.len() + encoded.len() > room {
            break;
        }
        units.extend_from_slice(encoded);
    }
    units
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

/// What a tray icon notification does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TrayAction {
    /// Left click: open or raise the app window.
    OpenApp,
    /// Right click: the tray menu.
    Menu,
    None,
}

fn tray_action(event: u32) -> TrayAction {
    match event {
        NIN_SELECT | NIN_KEYSELECT => TrayAction::OpenApp,
        WM_CONTEXTMENU => TrayAction::Menu,
        _ => TrayAction::None,
    }
}

fn control_notification(wparam: WPARAM) -> Option<usize> {
    let id = wparam.0 & 0xffff;
    let code = (wparam.0 >> 16) as u32;
    match (id, code) {
        (id, BN_CLICKED) => Some(id),
        _ => None,
    }
}

/// After a request ends, the window it ended in (a dialog an action opened, or the
/// window it started in) is where the typed box's clarification or retry goes next, and
/// a clarifying question is kept for that window.
fn remember_finished(
    target: &mut Option<TargetWindow>,
    pending: &mut Option<(isize, Instant, PendingClarification)>,
    ended_in: Option<&TargetWindow>,
    clarification: Option<PendingClarification>,
) {
    if let Some(ended_in) = ended_in {
        *target = Some(ended_in.clone());
    }
    *pending = clarification
        .zip(ended_in)
        .map(|(clarification, window)| (window.hwnd, Instant::now(), clarification));
}

/// The planner's open question: the window it was asked in (0 with no app window in
/// front) and when. A request takes it. A listen that turns into the typed box before it
/// runs, as a tap of the shortcut does, gives it back, so the typed answer still answers it.
#[derive(Default)]
struct OpenQuestion {
    asked: Option<(isize, Instant)>,
    /// The question a listen that has not finished took.
    listening: Option<(isize, Instant)>,
}

impl OpenQuestion {
    /// A request ended, asking a question in `window` or not.
    fn finished(&mut self, question: bool, window: Option<&TargetWindow>) {
        self.listening = None;
        self.asked = question.then(|| (window.map_or(0, |window| window.hwnd), Instant::now()));
    }

    fn clear(&mut self) {
        *self = Self::default();
    }

    /// Whether a new request to `target` answers the question, which it takes. A question
    /// asked with no app window in front is answered by a request with none in front.
    fn take_for(&mut self, target: Option<&TargetWindow>, listen: bool) -> bool {
        let question = self.asked.take();
        self.listening = question.filter(|_| listen);
        question.is_some_and(|(hwnd, at)| {
            hwnd == target.map_or(0, |target| target.hwnd) && at.elapsed() < planner::ANSWER_WINDOW
        })
    }

    /// The listen was dropped for the typed box before it ran.
    fn listen_became_typing(&mut self) {
        if let Some(question) = self.listening.take() {
            self.asked = Some(question);
        }
    }
}

fn pending_for(
    pending: Option<&(isize, Instant, PendingClarification)>,
    hwnd: isize,
) -> Option<PendingClarification> {
    pending
        .filter(|(saved_hwnd, asked, _)| {
            // After its window the planner takes no answer, so it is not attached
            // to the next request either.
            *saved_hwnd == hwnd && live_session::question_open(Some(*asked), Instant::now())
        })
        .map(|(_, _, pending)| pending.clone())
}

#[cfg(test)]
thread_local! {
    /// A short step-question timeout for the test that times one out.
    static STEP_LIMIT: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
}

/// Run `run` with step questions timing out after `limit`.
#[cfg(test)]
fn with_step_limit<T>(limit: Duration, run: impl FnOnce() -> T) -> T {
    STEP_LIMIT.with(|slot| slot.set(Some(limit)));
    let done = run();
    STEP_LIMIT.with(|slot| slot.set(None));
    done
}

/// The one lock for tests that own the tray's process-global native state: its window
/// class, the hooks' watch and the controls. A test that starts a tray window and a
/// test that drives the hooks directly must never run inside each other.
#[cfg(test)]
fn native_state() -> &'static Mutex<()> {
    &crate::safety_controls::native::hook_probe::SERIAL
}

/// Tries the lock a tray-window test takes, without waiting, so a test elsewhere in
/// the tray can prove the state is still its own. Only `WouldBlock` proves that:
/// taking it means it was free, and a poisoned lock proves nothing either way.
#[cfg(test)]
pub(crate) fn try_native_state() -> std::sync::TryLockResult<std::sync::MutexGuard<'static, ()>> {
    native_state().try_lock()
}

/// Holds the guard a tray-window test holds, for a test elsewhere in the tray that
/// must prove the drag probe waits for it.
#[cfg(test)]
pub(crate) fn app_guard() -> std::sync::MutexGuard<'static, ()> {
    tests::stop_test()
}

#[cfg(test)]
mod tests {
    use super::*;
    use howlpc::overlay::contract::Details;
    use howlpc::planner as planner_model;
    use howlpc::voice::{
        DecodeUpdate, PcmCapture, SAMPLE_RATE, SpeechDecoder,
        contract::VoiceUnavailable,
        handsfree::{Listen, ListenEvent, StopDecoder, StopHearing},
    };
    use std::collections::VecDeque;
    use std::sync::atomic::AtomicUsize;

    /// Keeps the tests that own the tray's process-global state - its window class,
    /// the Esc-twice hook's stop window, the hooks' watch and the controls - apart.
    pub(super) fn stop_test() -> std::sync::MutexGuard<'static, ()> {
        native_state()
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    #[test]
    fn a_tip_too_long_for_the_tray_is_cut_between_characters_and_keeps_its_end_zero() {
        let room = 127;
        let short = "Howl is listening\nHowl Jr job 1: running, 2 steps";
        assert_eq!(
            tip_units(short, room),
            short.encode_utf16().collect::<Vec<_>>()
        );
        let long = "a".repeat(200);
        assert_eq!(tip_units(&long, room).len(), room);
        // An emoji takes two units: one that would end half-way is left out.
        let edge = format!("{}\u{1F43A}", "a".repeat(126));
        assert_eq!(
            tip_units(&edge, room),
            "a".repeat(126).encode_utf16().collect::<Vec<_>>()
        );
        let mut tray = NOTIFYICONDATAW::default();
        set_tip(&mut tray, &long);
        assert_eq!(tray.szTip[127], 0);
    }

    #[test]
    fn every_message_id_is_its_own() {
        // Every message posted to the command window: the tray's own, the run
        // view's Details, and the safety controls' (their box loop answers
        // these too).
        let ids = [
            TRAY_CALLBACK,
            TRAY_EVENT,
            CONTROL_EVENT,
            RESTORE_TRAY,
            JOB_EVENT,
            WORKER_EVENT,
            STOP_EVENT,
            ESC_WAITING,
            RUN_DETAILS,
            crate::safety_controls::native::PAUSE_EVENT,
            crate::safety_controls::native::RESUME_EVENT,
        ];
        for (index, id) in ids.iter().enumerate() {
            assert!(
                !ids[index + 1..].contains(id),
                "two messages share {id}: the pump would answer one as the other"
            );
        }
    }

    #[test]
    fn every_menu_and_control_id_is_its_own() {
        let ids = [
            SETTINGS,
            OPEN,
            EXIT,
            TALK,
            SETUP,
            WINDOW_CLOSED,
            RUN,
            STOP,
            ACTIVITY_LOG,
            CLEAR_LOG,
            PREVIEW_FIRST,
            DRIVE_MODE,
            RUN_BACKGROUND,
            STOP_JOB,
            NOTES,
            SPEAK_REPLIES,
            OPEN_MIC,
            LIVE,
            WIZ_PRIMARY,
            WIZ_SECONDARY,
            WIZ_SETTINGS,
            WIZ_BACK,
            WIZ_SKIP,
            WIZ_NEXT,
        ];
        let unique: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len(), "{ids:?}");
    }

    #[test]
    fn a_tap_that_becomes_the_typed_box_keeps_the_planners_question_for_the_typed_answer() {
        let notepad = TargetWindow {
            hwnd: 100,
            title: "Untitled - Notepad".into(),
        };
        for window in [None, Some(&notepad)] {
            let mut question = OpenQuestion::default();
            // The planner asked "Which app?", with no window in front or in Notepad.
            question.finished(true, window);
            // A tap of Ctrl+Alt+Space starts listening, which takes the question...
            assert!(question.take_for(window, true), "{window:?}");
            // ...then the tap opens the typed box, and the listen is dropped unrun.
            question.listen_became_typing();
            // The typed answer still answers the question, so it inherits its preview.
            assert!(question.take_for(window, false), "{window:?}");
            // That answer took it: the next request starts afresh.
            assert!(!question.take_for(window, false), "{window:?}");
        }
    }

    #[test]
    fn a_listen_that_runs_or_is_stopped_gives_the_question_back_to_no_one() {
        let mut question = OpenQuestion::default();
        question.finished(true, None);
        assert!(question.take_for(None, true));
        question.finished(false, None);
        question.listen_became_typing();
        assert!(!question.take_for(None, false), "the spoken answer ran");

        question.finished(true, None);
        assert!(question.take_for(None, true));
        question.clear();
        question.listen_became_typing();
        assert!(!question.take_for(None, false), "the user stopped it");
    }

    #[test]
    fn a_clarification_asked_inside_a_followed_dialog_is_answered_in_that_dialog() {
        let parent = TargetWindow {
            hwnd: 100,
            title: "Files".into(),
        };
        let dialog = TargetWindow {
            hwnd: 200,
            title: "Clean up".into(),
        };
        let question = clarification();
        let mut target = Some(parent.clone());
        let mut pending = None;

        // The instruction started on the parent and ended asking a question inside the
        // dialog its click opened.
        remember_finished(
            &mut target,
            &mut pending,
            Some(&dialog),
            Some(question.clone()),
        );

        // The typed answer goes to the dialog, and finds the question waiting there.
        let next = target.clone().expect("a window for the typed box");
        assert_eq!(next, dialog);
        assert_eq!(pending_for(pending.as_ref(), next.hwnd), Some(question));
        assert_eq!(pending_for(pending.as_ref(), parent.hwnd), None);

        // A request that ends with no window keeps the last one.
        remember_finished(&mut target, &mut pending, None, None);
        assert_eq!(target, Some(dialog));
        assert_eq!(pending, None);
    }

    unsafe extern "system" fn plain_window(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }

    /// Activate a window from the test. A fresh test process has no foreground rights, so
    /// this taps Alt first: Windows then allows activation.
    fn bring_to_front(window: HWND) {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
            SendInput, VIRTUAL_KEY, VK_MENU,
        };
        let key = |flags| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(VK_MENU.0),
                    dwFlags: flags,
                    ..Default::default()
                },
            },
        };
        let start = Instant::now();
        while unsafe { GetForegroundWindow() } != window {
            unsafe {
                SendInput(
                    &[key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)],
                    size_of::<INPUT>() as i32,
                );
                let _ = SetForegroundWindow(window);
            }
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "the test can activate a window"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// Pump the test thread's messages and the tray's updates until `done`.
    fn settle(app: &mut App, what: &str, done: impl Fn(&App) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done(app) {
            assert!(Instant::now() < deadline, "timed out: {what}");
            unsafe {
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            app.poll_voice();
            thread::sleep(Duration::from_millis(10));
        }
    }

    /// One Esc in the wizard and a `--setup-step` that moves the open wizard to another
    /// step both leave the Try it step: the note closes, the step waiting for Go is
    /// stopped without typing, and the note is never the target of a later request.
    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn leaving_the_try_it_step_by_esc_or_a_setup_step_ends_the_demo() {
        let _stop = stop_test();
        let mut app = unsafe {
            App::new(LaunchOptions {
                open_setup: true,
                setup_step: Some(WizardStep::TryIt),
            })
        }
        .expect("start the tray");
        for route in ["Esc", "--setup-step 3"] {
            unsafe { app.open_wizard(Some(WizardStep::TryIt)) };
            unsafe { app.wizard_primary_action() };
            assert_eq!(app.wizard.borrow().demo, DemoState::Running, "{route}");
            let note = app
                .demo_note
                .as_ref()
                .expect("the demo opened its note")
                .target();
            settle(&mut app, "the demo waits for Go", |app| {
                app.controls.step.is_waiting()
            });

            unsafe {
                match route {
                    "Esc" => app.escape(app.wizard_ui.window),
                    _ => app.control_event(SETUP, encode_setup_step(WizardStep::from_one_based(3))),
                }
            }
            assert!(
                !unsafe { IsWindow(Some(HWND(note.hwnd as *mut _))) }.as_bool(),
                "{route} closes the note"
            );
            assert_eq!(app.wizard.borrow().demo, DemoState::Idle, "{route}");
            settle(&mut app, "the demo's request ends", |app| {
                !app.voice_status.is_active()
            });
            assert!(
                !app.controls.step.is_waiting(),
                "{route} stopped the wait for Go"
            );
            assert_eq!(app.wizard.borrow().demo, DemoState::Idle, "{route}");
            assert_eq!(app.demo_request, 0, "{route}");
            assert_ne!(
                app.target.as_ref().map(|target| target.hwnd),
                Some(note.hwnd),
                "{route} leaves no request aimed at the note"
            );
            println!("  {route} closed the note and stopped the demo before it typed");
        }
        assert_eq!(app.wizard.borrow().step, WizardStep::QuickGuide);
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn a_saved_task_run_from_the_tray_menu_starts_in_the_window_the_user_was_in() -> Result<()> {
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSW {
                lpfnWndProc: Some(plain_window),
                hInstance: instance,
                lpszClassName: w!("HowlPCHandBackTest"),
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&class), 0);
            let open = |title| {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class.lpszClassName,
                    title,
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                    100,
                    100,
                    400,
                    300,
                    None,
                    None,
                    Some(instance),
                    None,
                )
            };
            let user = open(w!("Untitled - Notepad"))?;
            let other = open(w!("Another app"))?;
            let command = open(COMMAND_TITLE)?;
            // The user was in Notepad when they opened the tray menu, which captured it.
            // Another app sits next in line behind the command window, which the menu
            // brings to the front.
            bring_to_front(user);
            let target = TargetWindow {
                hwnd: user.0 as isize,
                title: "Untitled - Notepad".into(),
            };
            bring_to_front(other);
            bring_to_front(command);

            // Run picked in Saved tasks hands the foreground back before the replay starts.
            hand_back(command, Some(&target));
            let front = GetForegroundWindow();
            let command_hidden = !IsWindowVisible(command).as_bool();

            for window in [user, other, command] {
                DestroyWindow(window)?;
            }
            UnregisterClassW(class.lpszClassName, Some(instance))?;
            assert_eq!(
                front, user,
                "the replay starts in the window the user was in"
            );
            assert!(command_hidden);
            Ok(())
        }
    }

    /// A Windows Forms window with one text box, run in its own process. Each change
    /// to the box's text is written to `HOWL_FIXTURE_OUT`, so the test can read it
    /// without touching the window.
    const JOB_FIXTURE: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
$form = New-Object Windows.Forms.Form
$form.Text = 'Howl Jr job fixture'
$form.Width = 400
$form.Height = 160
$edit = New-Object Windows.Forms.TextBox
$edit.AccessibleName = 'Customer name'
$edit.Dock = 'Top'
$edit.Add_TextChanged({
  $watch = [System.Diagnostics.Stopwatch]::StartNew()
  [System.IO.File]::AppendAllText($env:HOWL_FIXTURE_TIMING, "start=$([DateTime]::UtcNow.ToString('o'))`n")
  if ($env:HOWL_FIXTURE_DELAY_MS) { Start-Sleep -Milliseconds ([int]$env:HOWL_FIXTURE_DELAY_MS) }
  Set-Content -LiteralPath $env:HOWL_FIXTURE_OUT -Value $edit.Text -NoNewline
  $watch.Stop()
  [System.IO.File]::AppendAllText($env:HOWL_FIXTURE_TIMING, "end ms=$([math]::Round($watch.Elapsed.TotalMilliseconds,1)) $([DateTime]::UtcNow.ToString('o'))`n")
})
$form.Controls.Add($edit)
[Windows.Forms.Application]::Run($form)
"#;

    /// Types the goal's name into the first text box the planner lists, then says done.
    /// It types once: a second try could hide a first one that failed, or overwrite text
    /// that did land, so a step that is not confirmed fails the test.
    struct FillFirstEdit {
        turn: usize,
    }

    impl planner_model::Model for FillFirstEdit {
        fn reply<'a>(
            &'a mut self,
            prompt: &planner_model::Prompt,
        ) -> Box<dyn Iterator<Item = std::result::Result<String, planner_model::ModelError>> + 'a>
        {
            self.turn += 1;
            let edit = prompt.user.lines().find_map(|row| {
                let mut cells = row.split('|');
                let id = cells.next()?.trim().parse::<u32>().ok()?;
                (cells.next()? == "edit").then_some(id)
            });
            eprintln!("DIAG model turn={} edit={edit:?}", self.turn);
            let reply = match edit {
                Some(id) if self.turn == 1 => format!(
                    "{{\"step\":1,\"goal\":\"Customer name is Asha Rao\"}}\n{{\"act\":1,\"step\":1,\"do\":\"type\",\"control\":{id},\"text\":\"Asha Rao\"}}\n{{\"done\":\"Filled in.\"}}\n"
                ),
                Some(_) => "{\"done\":\"Filled in.\"}\n".to_owned(),
                None => "{\"ask\":\"No text box listed.\"}\n".to_owned(),
            };
            Box::new(std::iter::once(Ok(reply)))
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn a_background_job_sets_text_in_a_window_while_another_window_keeps_the_focus() -> Result<()> {
        use crate::jobs::{EndKind, JobLimits, JobPeople, Progress, run_job};
        use std::process::{Command, Stdio};

        unsafe { env::set_var("HOWL_DIAG_TARGET", "1") };
        let out = env::temp_dir().join(format!("howl-jr-fixture-{}.txt", std::process::id()));
        let timing =
            env::temp_dir().join(format!("howl-jr-fixture-timing-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&out);
        let _ = std::fs::remove_file(&timing);
        /// Closes the fixture however the test ends.
        struct Fixture(std::process::Child);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let mut fixture = Fixture(
            Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-STA",
                    "-Command",
                    JOB_FIXTURE,
                ])
                .env("HOWL_FIXTURE_OUT", &out)
                .env("HOWL_FIXTURE_TIMING", &timing)
                .stdout(Stdio::null())
                .spawn()
                .expect("launch the Windows Forms fixture"),
        );
        let started = Instant::now();
        let form = loop {
            let found = unsafe { FindWindowW(None, w!("Howl Jr job fixture")) };
            if let Ok(form) = found
                && !form.is_invalid()
            {
                break form;
            }
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "the fixture window opens"
            );
            thread::sleep(Duration::from_millis(100));
        };
        // The form exists before it is shown, and showing it activates it. Wait for that
        // to settle so the window below is in front before the job starts, not after.
        while !unsafe { IsWindowVisible(form) }.as_bool() {
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "the fixture window shows"
            );
            thread::sleep(Duration::from_millis(100));
        }
        thread::sleep(Duration::from_millis(500));
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSW {
                lpfnWndProc: Some(plain_window),
                hInstance: instance,
                lpszClassName: w!("HowlPCJobFocusTest"),
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&class), 0);
            let other = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class.lpszClassName,
                w!("The window the user works in"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                500,
                100,
                400,
                300,
                None,
                None,
                Some(instance),
                None,
            )?;
            bring_to_front(other);
            thread::sleep(Duration::from_millis(300));
            assert_eq!(
                GetForegroundWindow(),
                other,
                "the window the user works in is in front before the job starts"
            );

            let target = TargetWindow {
                hwnd: form.0 as isize,
                title: "Howl Jr job fixture".into(),
            };
            let mut desk = planner::LiveDesk::for_target(&target).expect("read the fixture window");
            let mut questions = Vec::new();
            let logged = std::cell::RefCell::new(Vec::new());
            let job_started = Instant::now();
            let end = run_job(
                1,
                "fill in the customer name Asha Rao",
                &mut FillFirstEdit { turn: 0 },
                &mut desk,
                JobPeople {
                    ask: &mut |question| {
                        questions.push(question.clone());
                        None
                    },
                    log: &|entry| logged.borrow_mut().push(entry.line()),
                    stopped: &|| false,
                    model_on: &|| true,
                    limits: JobLimits::default(),
                    progress: &Progress::default(),
                    changed: &|| {},
                },
                &howlpc::planner::SystemClock::default(),
                // The fixture is a PowerShell Windows Forms window, whose change event
                // can come late while other desktop tests run.
                Duration::from_secs(3),
            );
            let front = GetForegroundWindow();
            let front_title = window_text(front);
            let typed = std::fs::read_to_string(&out).unwrap_or_default();
            let handler_timing = std::fs::read_to_string(&timing).unwrap_or_default();
            let fixture_exit = fixture.0.try_wait();
            let window_alive = unsafe { IsWindow(Some(form)) }.as_bool();
            eprintln!(
                "DIAG test total_ms={} job_ms={} fixture_exit={fixture_exit:?} window_alive={window_alive} typed={typed:?} timing={handler_timing:?} end={:?} message={:?}",
                started.elapsed().as_millis(),
                job_started.elapsed().as_millis(),
                end.kind,
                end.message
            );

            DestroyWindow(other)?;
            UnregisterClassW(class.lpszClassName, Some(instance))?;
            drop(fixture);
            let _ = std::fs::remove_file(&out);
            let _ = std::fs::remove_file(&timing);

            // The log hides typed text, so it can be shown in full when the job fails.
            let log = logged.borrow();
            assert!(
                questions.is_empty(),
                "the job asked {} question(s)\n{log:#?}\ntyped={typed:?}\ntiming={handler_timing:?}",
                questions.len()
            );
            assert_eq!(
                end.kind,
                EndKind::Finished,
                "{}\n{log:#?}\ntyped={typed:?}\ntiming={handler_timing:?}",
                end.message
            );
            assert_eq!(typed, "Asha Rao", "the job set the text in its window");
            assert_eq!(
                front, other,
                "the window the user works in kept the focus, but {front_title:?} has it"
            );
            unsafe { env::remove_var("HOWL_DIAG_TARGET") };
            Ok(())
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn a_job_question_opens_without_taking_the_focus_and_stop_closes_it() -> Result<()> {
        use crate::safety_controls::StopCheck;
        use std::sync::{Arc, atomic::AtomicBool};

        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSW {
                lpfnWndProc: Some(plain_window),
                hInstance: instance,
                lpszClassName: w!("HowlPCJobQuestionFocusTest"),
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&class), 0);
            let other = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class.lpszClassName,
                w!("The window the user types in"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                500,
                100,
                400,
                300,
                None,
                None,
                Some(instance),
                None,
            )?;
            bring_to_front(other);
            thread::sleep(Duration::from_millis(300));
            assert_eq!(GetForegroundWindow(), other, "the test window is in front");

            let stop = Arc::new(AtomicBool::new(false));
            let asking = {
                let stop = StopCheck::job(stop.clone());
                thread::spawn(move || {
                    safety::ask_without_focus(
                        &crate::safety_controls::question::Question::titled(
                            Kind::Send,
                            "Howl Jr job 1 (\"test\") wants to press Send. Run this step?",
                        ),
                        CONFIRM_TIMEOUT,
                        &stop,
                    )
                })
            };
            let started = Instant::now();
            let question = loop {
                if let Ok(found) = FindWindowW(w!("HowlPCQuestion"), None)
                    && !found.is_invalid()
                    && IsWindowVisible(found).as_bool()
                {
                    break found;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(10),
                    "the question opens"
                );
                thread::sleep(Duration::from_millis(50));
            };
            thread::sleep(Duration::from_millis(300));
            let front = GetForegroundWindow();
            let front_title = window_text(front);
            stop.store(true, Ordering::SeqCst);
            let answer = asking.join().expect("the question's thread ends");
            let closed = !IsWindow(Some(question)).as_bool();
            let _ = DestroyWindow(other);
            let _ = UnregisterClassW(class.lpszClassName, Some(instance));

            assert_eq!(
                front, other,
                "the question left the focus where it was, but {front_title:?} has it"
            );
            assert_eq!(answer, Answer::Stopped);
            assert!(closed, "Stop closed the question");

            let quiet = StopCheck::job(Arc::new(AtomicBool::new(false)));
            assert_eq!(
                safety::ask_without_focus(
                    &crate::safety_controls::question::Question::titled(
                        Kind::Send,
                        "Nobody answers this."
                    ),
                    Duration::from_secs(1),
                    &quiet,
                ),
                Answer::TimedOut,
                "an unanswered question is a no"
            );
        }
        Ok(())
    }

    #[test]
    fn only_button_clicks_become_control_events() {
        let change = (EN_CHANGE as usize) << 16;
        assert_eq!(control_notification(WPARAM(WIZ_NEXT)), Some(WIZ_NEXT));
        assert_eq!(control_notification(WPARAM(RUN)), Some(RUN));
        assert_eq!(control_notification(WPARAM(RUN | change)), None);
    }

    /// A command box and a wizard with their default buttons, as the tray opens them,
    /// checking the default ids each advertises before and after its button exists.
    /// Each run registers a class of its own, so it can run beside the tray's window.
    fn default_buttons() -> Result<()> {
        let mut fixture = Fixture::open()?;
        unsafe {
            let layout = Layout {
                instance: fixture.instance,
                dpi: 96,
            };
            let command = fixture.window(w!("Howl test command"), 520, 100)?;
            let before = SendMessageW(command, DM_GETDEFID, None, None);
            layout.button(
                command,
                w!("&Run"),
                [8, 8, 100, 30],
                RUN,
                HFONT::default(),
                true,
            )?;
            let after_command = SendMessageW(command, DM_GETDEFID, None, None);

            let wizard = fixture.window(w!("Howl test wizard"), 560, 100)?;
            layout.button(
                wizard,
                w!("&Next"),
                [8, 8, 100, 30],
                WIZ_NEXT,
                HFONT::default(),
                true,
            )?;
            let after_wizard = SendMessageW(wizard, DM_GETDEFID, None, None);

            assert_eq!(before.0, 0);
            assert_eq!(after_command.0 & 0xffff, RUN as isize);
            assert_eq!(after_command.0 >> 16, DC_HASDEFID as isize);
            assert_eq!(after_wizard.0 & 0xffff, WIZ_NEXT as isize);
            assert_eq!(after_wizard.0 >> 16, DC_HASDEFID as isize);
        }
        fixture.close()
    }

    /// The prefix of the class each default-button run registers for itself.
    const DEFAULT_BUTTONS_CLASS: &str = "HowlPCDefaultButtonsTest";

    /// One run's own window class and windows, named for the run so it never collides
    /// with the tray's class or with another run, and destroyed and unregistered
    /// however the run ends.
    struct Fixture {
        instance: HINSTANCE,
        name: Vec<u16>,
        windows: Vec<HWND>,
        released: bool,
    }

    impl Fixture {
        fn open() -> Result<Self> {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let name: Vec<u16> = format!(
                "{DEFAULT_BUTTONS_CLASS}{}\0",
                NEXT.fetch_add(1, Ordering::Relaxed)
            )
            .encode_utf16()
            .collect();
            unsafe {
                let instance = HINSTANCE(GetModuleHandleW(None)?.0);
                let class = WNDCLASSW {
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance,
                    lpszClassName: PCWSTR(name.as_ptr()),
                    ..Default::default()
                };
                assert_ne!(RegisterClassW(&class), 0);
                Ok(Self {
                    instance,
                    name,
                    windows: Vec::new(),
                    released: false,
                })
            }
        }

        /// Releases the class and every window still owned, attempting all of them and
        /// reporting the first failure. What a failed attempt left is retried on drop.
        fn close(mut self) -> Result<()> {
            match self.release() {
                Some(error) => Err(error),
                None => Ok(()),
            }
        }

        fn release(&mut self) -> Option<Error> {
            if self.released {
                return None;
            }
            let mut first = None;
            let mut left = Vec::new();
            for window in self.windows.drain(..).rev() {
                if let Err(error) = unsafe { DestroyWindow(window) } {
                    first = first.or(Some(error));
                    left.push(window);
                }
            }
            self.windows = left;
            match unsafe { UnregisterClassW(PCWSTR(self.name.as_ptr()), Some(self.instance)) } {
                Ok(()) => self.released = true,
                Err(error) => first = first.or(Some(error)),
            }
            first
        }

        unsafe fn window(&mut self, title: PCWSTR, width: i32, height: i32) -> Result<HWND> {
            let window = unsafe {
                CreateWindowExW(
                    FRAME_EX,
                    PCWSTR(self.name.as_ptr()),
                    title,
                    FRAME,
                    0,
                    0,
                    width,
                    height,
                    None,
                    None,
                    Some(self.instance),
                    None,
                )
            }?;
            self.windows.push(window);
            Ok(window)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = self.release();
        }
    }

    #[test]
    fn command_box_and_wizard_advertise_their_default_buttons() -> Result<()> {
        default_buttons()
    }

    /// A window of the tray's own class, open for as long as the value lives: what the
    /// tray itself holds while any test that starts it runs.
    struct TrayWindow {
        instance: HINSTANCE,
        window: Option<HWND>,
    }

    impl TrayWindow {
        fn open() -> Result<Self> {
            unsafe {
                let instance = HINSTANCE(GetModuleHandleW(None)?.0);
                let class = WNDCLASSW {
                    lpfnWndProc: Some(window_proc),
                    hInstance: instance,
                    lpszClassName: CLASS,
                    ..Default::default()
                };
                assert_ne!(RegisterClassW(&class), 0);
                let created = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    CLASS,
                    w!("Howl"),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    Some(instance),
                    None,
                );
                match created {
                    Ok(window) => Ok(Self {
                        instance,
                        window: Some(window),
                    }),
                    Err(error) => {
                        // The class was this open's, and no window holds it now.
                        let _ = UnregisterClassW(CLASS, Some(instance));
                        Err(error)
                    }
                }
            }
        }

        /// Destroys the window and unregisters the class, attempting both and
        /// reporting the first failure. What a failed attempt left is retried on drop.
        fn close(mut self) -> Result<()> {
            let Some(window) = self.window else {
                return Ok(());
            };
            let destroyed = unsafe { DestroyWindow(window) };
            if destroyed.is_ok() {
                self.window = None;
            }
            let unregistered = unsafe { UnregisterClassW(CLASS, Some(self.instance)) };
            destroyed.and(unregistered)
        }
    }

    impl Drop for TrayWindow {
        fn drop(&mut self) {
            let Some(window) = self.window.take() else {
                return;
            };
            unsafe {
                let _ = DestroyWindow(window);
                let _ = UnregisterClassW(CLASS, Some(self.instance));
            }
        }
    }

    #[test]
    fn command_and_wizard_keep_their_default_buttons_alongside_another_window() -> Result<()> {
        let _stop = stop_test();
        let other = TrayWindow::open()?;
        default_buttons()?;
        other.close()
    }

    /// A tray window that fails to open gives its class back, so the next owner can
    /// register it and start.
    #[test]
    fn tray_fixture_creation_failure_releases_its_class() -> Result<()> {
        unsafe extern "system" fn veto(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
            if code == HCBT_CREATEWND as i32 {
                return LRESULT(1);
            }
            unsafe { CallNextHookEx(None, code, w, l) }
        }
        let _stop = stop_test();
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let registered =
                || GetClassInfoW(Some(instance), CLASS, &mut WNDCLASSW::default()).is_ok();
            // A normal open and close leaves nothing behind.
            drop(TrayWindow::open()?);
            assert!(!registered());
            let thread = ::windows::Win32::System::Threading::GetCurrentThreadId();
            let hook = SetWindowsHookExW(WH_CBT, Some(veto), None, thread)?;
            let failed = TrayWindow::open();
            UnhookWindowsHookEx(hook)?;
            assert!(failed.is_err(), "the veto rejects the window");
            // Under the same guard, a real tray can start now.
            let app = App::new(LaunchOptions {
                open_setup: false,
                setup_step: None,
            });
            if app.is_err() {
                let _ = UnregisterClassW(CLASS, Some(instance));
            }
            drop(app?);
        }
        Ok(())
    }

    /// A window that cannot be destroyed is a failed cleanup, not a silent success:
    /// each fixture reports it, and its drop releases what the first attempt could not.
    #[test]
    fn failed_fixture_cleanup_is_reported() -> Result<()> {
        static VETOED: Mutex<Vec<usize>> = Mutex::new(Vec::new());
        unsafe extern "system" fn veto(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
            if code == HCBT_DESTROYWND as i32 {
                // Only the fixtures' own windows: their buttons and IME windows go too.
                let mut class = [0u16; 64];
                let length =
                    unsafe { GetClassNameW(HWND(w.0 as *mut _), &mut class) }.max(0) as usize;
                let class = String::from_utf16_lossy(&class[..length]);
                let tray = unsafe { CLASS.to_string() }.unwrap_or_default();
                let ours = class.starts_with(DEFAULT_BUTTONS_CLASS) || class == tray;
                let mut vetoed = VETOED.lock().unwrap_or_else(PoisonError::into_inner);
                if ours && !vetoed.contains(&w.0) {
                    vetoed.push(w.0);
                    return LRESULT(1);
                }
            }
            unsafe { CallNextHookEx(None, code, w, l) }
        }
        let _stop = stop_test();
        unsafe {
            let thread = ::windows::Win32::System::Threading::GetCurrentThreadId();
            let hook = SetWindowsHookExW(WH_CBT, Some(veto), None, thread)?;
            let buttons = default_buttons();
            let tray = TrayWindow::open().and_then(TrayWindow::close);
            UnhookWindowsHookEx(hook)?;
            assert_eq!(
                VETOED.lock().unwrap_or_else(PoisonError::into_inner).len(),
                3,
                "each of the three windows was refused once"
            );
            assert!(
                buttons.is_err(),
                "the command box's cleanup failure must reach the test"
            );
            assert!(
                tray.is_err(),
                "the tray window's cleanup failure must reach the test"
            );
            // Nothing was left registered, so the next owner can take the class.
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: CLASS,
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&class), 0);
            UnregisterClassW(CLASS, Some(instance))?;
        }
        Ok(())
    }

    #[test]
    fn a_spoken_stop_is_heard_only_while_a_command_runs() {
        assert_eq!(listening_mode(false, false, false), ListenMode::Off);
        assert_eq!(listening_mode(true, false, false), ListenMode::Stop);
        assert_eq!(listening_mode(false, true, false), ListenMode::Stop);
        assert_eq!(listening_mode(false, false, true), ListenMode::Open);
        assert_eq!(listening_mode(true, false, true), ListenMode::Stop);
    }

    #[test]
    fn live_hears_with_the_stop_watch_and_reports_the_rest() {
        assert_eq!(
            live_listening_mode(ListenMode::Stop, true),
            ListenMode::Live
        );
        assert_eq!(
            live_listening_mode(ListenMode::Stop, false),
            ListenMode::Stop,
            "without Live, the running command hears only stops"
        );
        assert_eq!(
            live_listening_mode(ListenMode::Open, true),
            ListenMode::Open,
            "an idle Live session hears instructions as the open mic does"
        );
        assert_eq!(live_listening_mode(ListenMode::Off, true), ListenMode::Off);
    }

    /// One Esc event, as the low-level keyboard hook sees it.
    unsafe fn escape_event(message: u32, time: u32) {
        let key = KBDLLHOOKSTRUCT {
            vkCode: u32::from(VK_ESCAPE.0),
            time,
            ..Default::default()
        };
        unsafe {
            stop_key_hook(
                0,
                WPARAM(message as usize),
                LPARAM(&key as *const _ as isize),
            );
        }
    }

    /// Two Esc taps, as the low-level keyboard hook sees them.
    unsafe fn double_escape() {
        let now = unsafe { GetTickCount() };
        for time in [now, now + 100] {
            unsafe {
                escape_event(WM_KEYDOWN, time);
                escape_event(WM_KEYUP, time);
            }
        }
    }

    /// A spoken stop and Esc twice cancel the same way: the listener posts STOP_EVENT
    /// for a stop phrase, and this drives the real Esc-twice hook and finds that same
    /// message. The tray answers STOP_EVENT in one place, whatever posted it.
    #[test]
    #[ignore = "requires a Windows message queue: the Windows CI job runs it with --ignored"]
    fn a_spoken_stop_matches_esc_twice() {
        let _stop = stop_test();
        unsafe {
            let instance = GetModuleHandleW(None).expect("the test module");
            let class = w!("Howl stop test");
            let registered = WNDCLASSW {
                lpfnWndProc: Some(plain_window),
                hInstance: HINSTANCE(instance.0),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassW(&registered);
            let window = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class,
                w!("Howl stop test"),
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                None,
                None,
                Some(HINSTANCE(instance.0)),
                None,
            )
            .expect("a test window");

            *STOP_TAP.lock().unwrap_or_else(PoisonError::into_inner) = DoubleTap::new();
            STOP_WINDOW.store(window.0 as isize, Ordering::Relaxed);
            double_escape();
            STOP_WINDOW.store(0, Ordering::Relaxed);

            let mut msg = MSG::default();
            let posted =
                PeekMessageW(&mut msg, Some(window), STOP_EVENT, STOP_EVENT, PM_REMOVE).as_bool();
            assert!(posted, "Esc twice posted the stop message");
            assert_eq!(msg.message, STOP_EVENT);

            // The listener posts the very same message for a spoken stop.
            let _ = PostMessageW(Some(window), STOP_EVENT, WPARAM(0), LPARAM(0));
            let mut msg = MSG::default();
            assert!(
                PeekMessageW(&mut msg, Some(window), STOP_EVENT, STOP_EVENT, PM_REMOVE).as_bool()
            );
            assert_eq!(msg.message, STOP_EVENT);

            let _ = DestroyWindow(window);
            let _ = UnregisterClassW(class, Some(HINSTANCE(instance.0)));
        }
    }

    /// The first Esc of a double tap posts the waiting message the pill shows, and the
    /// second still posts the one stop message.
    #[test]
    #[ignore = "requires a Windows message queue: the Windows CI job runs it with --ignored"]
    fn the_waiting_esc_message_shows_the_hint_and_the_second_esc_still_stops() {
        let _stop = stop_test();
        unsafe {
            let instance = GetModuleHandleW(None).expect("the test module");
            let class = w!("Howl esc waiting test");
            let registered = WNDCLASSW {
                lpfnWndProc: Some(plain_window),
                hInstance: HINSTANCE(instance.0),
                lpszClassName: class,
                ..Default::default()
            };
            RegisterClassW(&registered);
            let window = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class,
                w!("Howl esc waiting test"),
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                None,
                None,
                Some(HINSTANCE(instance.0)),
                None,
            )
            .expect("a test window");

            *STOP_TAP.lock().unwrap_or_else(PoisonError::into_inner) = DoubleTap::new();
            STOP_WINDOW.store(window.0 as isize, Ordering::Relaxed);
            let now = GetTickCount();
            escape_event(WM_KEYDOWN, now);
            escape_event(WM_KEYUP, now);
            let mut msg = MSG::default();
            assert!(
                PeekMessageW(&mut msg, Some(window), ESC_WAITING, ESC_WAITING, PM_REMOVE).as_bool(),
                "the first Esc waits for its second"
            );
            assert!(
                !PeekMessageW(&mut msg, Some(window), STOP_EVENT, STOP_EVENT, PM_REMOVE).as_bool(),
                "nothing stops on the first Esc"
            );
            escape_event(WM_KEYDOWN, now + 100);
            escape_event(WM_KEYUP, now + 100);
            STOP_WINDOW.store(0, Ordering::Relaxed);
            assert!(
                PeekMessageW(&mut msg, Some(window), STOP_EVENT, STOP_EVENT, PM_REMOVE).as_bool(),
                "the second Esc stops, as before"
            );
            assert!(
                !PeekMessageW(&mut msg, Some(window), ESC_WAITING, ESC_WAITING, PM_REMOVE)
                    .as_bool(),
                "and posts nothing else"
            );
            let _ = DestroyWindow(window);
            let _ = UnregisterClassW(class, Some(HINSTANCE(instance.0)));
        }
    }

    /// The first Esc's hint shows on the pill until the second Esc stops the command.
    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn the_first_esc_hint_shows_until_the_second_esc_stops() {
        let _stop = stop_test();
        let mut app = test_app();
        app.apply_speak_replies(false, false, false);
        let shown = Shown::default();
        let seen = shown.0.clone();
        app.overlay = Some(Box::new(shown));
        app.voice_status = Status::Working;
        app.voice_hint_detail = Some("Step 1 of 2: Click 'Save'".into());
        *STOP_TAP.lock().unwrap_or_else(PoisonError::into_inner) = DoubleTap::new();
        assert_eq!(
            STOP_TAP
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .press(unsafe { GetTickCount() }),
            Press::First
        );
        app.show_esc_hint();
        assert!(app.esc_pending);
        assert_eq!(
            seen.borrow().last().map(String::as_str),
            Some("Press Esc again to stop")
        );
        app.stop_command();
        assert!(!app.esc_pending, "the second Esc takes the hint with it");
        app.voice_status = Status::Hidden;
        app.clear_hint();
    }

    /// The ending pill keeps the model's whole reply and gets Details for its run.
    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn the_ending_pill_keeps_the_full_line_and_gets_details() {
        let _stop = stop_test();
        let mut app = test_app();
        app.apply_speak_replies(false, false, false);
        let shown = Shown::default();
        let seen = shown.0.clone();
        app.overlay = Some(Box::new(shown));
        app.voice_status = Status::Working;
        app.last_request = 7;
        let long = format!(
            "Done: {}",
            "Saved the note as notes-december.txt. ".repeat(8)
        );
        app.finish(Finished {
            outcome: Some(StepOutcome::Completed(Verification::Verified)),
            detail: "Done: Saved the note as notes-december.txt.…".into(),
            pill: Some(long.clone()),
            clarification: None,
            confirmation: None,
            bounds: None,
            target: None,
            voice_unavailable: false,
            wolf: None,
            question: false,
            executed_any: true,
            tour: None,
            preview: false,
            speech: None,
            run: None,
        });
        let expected = format!("{long} [details 7]");
        assert_eq!(
            seen.borrow().last().map(String::as_str),
            Some(expected.as_str()),
            "{:?}",
            seen.borrow()
        );
        app.hide_hint();
        app.clear_hint();
    }

    #[test]
    #[ignore = "requires Windows: the Windows CI job runs it with --ignored"]
    fn updating_the_tooltip_keeps_the_tray_icon_and_menu_after_explorer_restarts() {
        // Explorer's restart re-adds the icon from the same data, so a tooltip change
        // must keep the icon and callback flags.
        let mut tray = NOTIFYICONDATAW {
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            ..Default::default()
        };
        set_tip(&mut tray, "Howl is listening");
        for flag in [NIF_MESSAGE, NIF_ICON, NIF_TIP, NIF_SHOWTIP] {
            assert!(tray.uFlags.contains(flag), "kept {flag:?}");
        }
        let tip: String = tray
            .szTip
            .iter()
            .take_while(|c| **c != 0)
            .map(|c| char::from(*c as u8))
            .collect();
        assert_eq!(tip, "Howl is listening");
    }

    /// A tray app for one test, with the default launch options.
    fn test_app() -> App {
        unsafe {
            App::new(LaunchOptions {
                open_setup: false,
                setup_step: None,
            })
        }
        .expect("start the tray")
    }

    /// A tray with one run in flight, as `send` leaves it.
    fn running_app(app: &mut App) {
        app.open_app_window();
        app.voice_status = Status::Working;
        app.active_request = 7;
        app.last_request = 7;
        app.controls.active.store(7, Ordering::SeqCst);
        app.runs
            .lock()
            .begin(7, None, SystemTime::now(), Instant::now());
        app.app_refresh();
    }

    /// The worker's one-action confirmation, as `finish` receives it.
    fn approval_finished() -> Finished {
        Finished {
            target: Some(TargetWindow {
                hwnd: 0,
                title: "Compose".into(),
            }),
            outcome: Some(StepOutcome::NeedsConfirmation(
                howlpc::safety::contract::Impact::Send,
            )),
            confirmation: Some(ConfirmationDetail {
                impact: howlpc::safety::contract::Impact::Send,
                target: "Send".into(),
                role: howlpc::uia::contract::Role::Button,
                operation: Operation::Invoke,
                clause: "click Send".into(),
                remaining: String::new(),
                clarification: None,
                gesture: None,
                typed: Default::default(),
                earlier: Default::default(),
            }),
            detail: "Needs confirmation".into(),
            pill: None,
            run: None,
            question: false,
            voice_unavailable: false,
            executed_any: false,
            tour: None,
            preview: false,
            wolf: None,
            clarification: None,
            bounds: None,
            speech: None,
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn a_single_approval_is_waiting_until_answered() {
        let _stop = stop_test();
        let mut app = test_app();
        running_app(&mut app);
        let runs = app.runs.clone();
        let controls = app.controls.clone();
        let watch = thread::spawn(move || {
            thread::sleep(Duration::from_millis(500));
            let run = runs.lock().shown().cloned().expect("the run");
            controls.request_stop();
            run
        });
        app.finish(approval_finished());
        let observed = watch.join().expect("the watcher");
        assert!(
            observed.waiting,
            "during={observed:?}, after={:?}",
            app.runs.lock().shown()
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn the_header_stop_ends_a_modal_approval() {
        let _stop = stop_test();
        let mut app = test_app();
        running_app(&mut app);
        let stop = app
            .app_window
            .expect("the app window")
            .run_view()
            .expect("the run view")
            .stop_button()
            .0 as isize;
        let controls = app.controls.clone();
        let runs = app.runs.clone();
        let click = thread::spawn(move || {
            thread::sleep(Duration::from_millis(450));
            assert!(runs.lock().shown().expect("the run").waiting);
            unsafe {
                let button = HWND(stop as *mut _);
                assert!(IsWindowVisible(button).as_bool());
                SendMessageW(
                    button,
                    windows::Win32::UI::WindowsAndMessaging::BM_CLICK,
                    None,
                    None,
                );
            }
            thread::sleep(Duration::from_millis(400));
            let user_stop = controls.stop_check(7).stopped_by_user();
            // A fallback, so a broken Stop cannot hold the box for its limit.
            controls.request_stop();
            user_stop
        });
        let (ask, answer) = planner::Ask::for_test("Send?", "send");
        with_step_limit(Duration::from_secs(4), || app.answer_step(ask));
        let user_stop = click.join().expect("the click");
        let queued = app.app_events.take();
        assert!(
            user_stop,
            "Stop not latched 400 ms after the click; events={queued:?}; after the fallback cancellation={:?}",
            answer.try_recv()
        );
    }

    /// A recent run's row clicked inside an approval box's own loop switches
    /// the header and the reply together, as a click does when idle: the box
    /// keeps Home enabled, and its loop may be the only pump.
    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn recent_reply_updates_during_modal_approval() {
        use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
        let _stop = stop_test();
        let mut app = test_app();
        app.open_app_window();
        let window = app.app_window.expect("the app window");
        let panel = window.run_view().expect("the run view");
        app.voice_status = Status::Working;
        app.active_request = 2;
        app.last_request = 2;
        app.controls.active.store(2, Ordering::SeqCst);
        {
            let mut runs = app.runs.lock();
            let (now, at) = (Instant::now(), SystemTime::now());
            runs.begin(1, Some("Compose"), at, now);
            runs.end(
                1,
                Ending {
                    reply: Some("first reply"),
                    ..Ending::of(End::Done, "first ended")
                },
                now,
            );
            runs.begin(2, Some("Compose"), at, now);
        }
        let mut client = RECT::default();
        unsafe { GetClientRect(panel.hwnd(), &mut client).expect("the panel's size") };
        let dpi = unsafe { GetDpiForSystem() } as i32;
        let row = crate::run_view::layout(
            client.right,
            client.bottom,
            dpi,
            crate::run_view::Content {
                recent: 2,
                ..Default::default()
            },
        )
        .recent[1];
        let (x, y) = ((row.left + row.right) / 2, (row.top + row.bottom) / 2);
        let panel_hwnd = panel.hwnd().0 as isize;
        let edit_hwnd = panel.reply().0 as isize;
        let command_hwnd = app.command.0 as isize;
        let runs = app.runs.clone();
        let watch = thread::spawn(move || {
            thread::sleep(Duration::from_millis(500));
            let panel = HWND(panel_hwnd as *mut _);
            let enabled = unsafe { IsWindowEnabled(panel).as_bool() };
            unsafe {
                PostMessageW(
                    Some(panel),
                    WM_LBUTTONDOWN,
                    WPARAM(0),
                    LPARAM(((y << 16) | x) as isize),
                )
                .expect("the click");
            }
            // The click switches the header, then the edit: wait for the edit
            // itself, so a slow runner is not mistaken for a stale one.
            let read = || {
                let mut buffer = [0u16; 32];
                let len =
                    unsafe { GetWindowTextW(HWND(edit_hwnd as *mut _), &mut buffer) } as usize;
                String::from_utf16_lossy(&buffer[..len])
            };
            let until = Instant::now() + Duration::from_secs(3);
            let mut seen = read();
            while seen != "first reply" && Instant::now() < until {
                thread::sleep(Duration::from_millis(20));
                seen = read();
            }
            let selected = runs.lock().shown().map(|run| run.id);
            unsafe {
                PostMessageW(
                    Some(HWND(command_hwnd as *mut _)),
                    STOP_EVENT,
                    WPARAM(0),
                    LPARAM(0),
                )
                .expect("the stop");
            }
            (enabled, selected, seen)
        });
        let (ask, answer) = planner::Ask::for_test("Click Send?", "This may send something.");
        with_step_limit(Duration::from_secs(4), || app.answer_step(ask));
        assert_eq!(answer.try_recv(), Ok(Answer::Stopped));
        let (enabled, selected, seen) = watch.join().expect("the watcher");
        assert!(enabled, "Home is enabled during the approval");
        assert_eq!(selected, Some(1), "the modal loop dispatched Home's click");
        assert_eq!(
            seen, "first reply",
            "the header switched but the reply edit did not"
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn a_saved_step_approval_shows_waiting() {
        let _stop = stop_test();
        let mut app = test_app();
        running_app(&mut app);
        let runs = app.runs.clone();
        let controls = app.controls.clone();
        let watch = thread::spawn(move || {
            thread::sleep(Duration::from_millis(550));
            let run = runs.lock().shown().cloned().expect("the run");
            controls.request_stop();
            run
        });
        let (reply, answer) = mpsc::channel();
        app.confirm_saved_step(SavedStepQuestion {
            task: "send draft".into(),
            typed: Default::default(),
            reply,
            request: howlpc::skills::replay::Confirmation {
                step: 0,
                impact: howlpc::safety::contract::Impact::Send,
                value: None,
                description: howlpc::skills::task::Description::default().words("click Send"),
            },
        });
        assert_eq!(answer.try_recv(), Ok(Answer::Stopped));
        let observed = watch.join().expect("the watcher");
        assert!(
            observed.waiting,
            "during a saved task approval: {observed:?}"
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn a_spoken_delete_approval_shows_waiting() {
        let _stop = stop_test();
        let mut app = test_app();
        running_app(&mut app);
        let runs = app.runs.clone();
        let hwnd = app.command.0 as isize;
        let watch = thread::spawn(move || {
            thread::sleep(Duration::from_millis(500));
            let run = runs.lock().shown().cloned().expect("the run");
            unsafe {
                PostMessageW(Some(HWND(hwnd as *mut _)), STOP_EVENT, WPARAM(0), LPARAM(0))
                    .expect("the stop");
            }
            run
        });
        let (reply, answer) = mpsc::channel();
        app.answer_delete(DeleteQuestion {
            question: "Delete morning?".into(),
            reply,
        });
        assert_eq!(answer.try_recv(), Ok(Answer::Stopped));
        let observed = watch.join().expect("the watcher");
        assert!(observed.waiting, "during a delete approval: {observed:?}");
    }

    #[test]
    fn a_user_pause_never_opens_home() {
        let _stop = stop_test();
        let mut app = test_app();
        app.open_app_window();
        app.voice_status = Status::Working;
        app.active_request = 7;
        app.last_request = 7;
        app.controls.active.store(7, Ordering::SeqCst);
        app.runs
            .lock()
            .begin(7, None, SystemTime::now(), Instant::now());
        app.app_refresh();
        let window = app.app_window.expect("the app window");
        window.hide();
        assert!(!window.is_visible());
        // The hook's real pause: the latch is set, and only the message comes in.
        app.controls.pause.arm();
        app.controls.pause.touched();
        unsafe {
            PostMessageW(Some(app.command), safety::PAUSE_EVENT, WPARAM(0), LPARAM(0))
                .expect("the pause message");
            PostQuitMessage(0);
            app.pump().expect("the pump");
        }
        assert!(
            !window.is_visible(),
            "a pause opened Home (PAUSE_EVENT {} is RUN_DETAILS {})",
            safety::PAUSE_EVENT,
            RUN_DETAILS
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn a_spoken_stop_answers_no_to_the_delete_prompt() {
        let _stop = stop_test();
        let mut app = test_app();
        let window = app.command.0 as isize;
        let spoken = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            // What the listener posts when it hears a stop phrase.
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(window as *mut _)),
                    STOP_EVENT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });
        let (reply, answer) = mpsc::channel();
        app.answer_delete(DeleteQuestion {
            question: "Delete the saved task \"morning\"?".into(),
            reply,
        });
        spoken.join().unwrap();
        assert_eq!(
            answer.recv_timeout(Duration::from_secs(5)),
            Ok(Answer::Stopped),
            "the spoken stop closed the prompt as No"
        );
        super::safety::take_pending();
    }

    /// `Result` in this module is the Windows one; the voice contract has its own error.
    type VoiceResult<T> = std::result::Result<T, VoiceUnavailable>;

    /// A microphone that hands out the frames it was given, one read each.
    struct Frames(VecDeque<Vec<i16>>);

    impl PcmCapture for Frames {
        fn start(&mut self) -> VoiceResult<()> {
            Ok(())
        }
        fn read(&mut self) -> VoiceResult<Option<Vec<i16>>> {
            Ok(self.0.pop_front())
        }
        fn stop(&mut self) -> VoiceResult<()> {
            Ok(())
        }
        fn discard(&mut self) {}
    }

    /// An instruction decoder that the stop watch never uses.
    struct NoWords;

    impl SpeechDecoder for NoWords {
        fn start(&mut self) -> VoiceResult<()> {
            Ok(())
        }
        fn accept(&mut self, _pcm: &[i16]) -> VoiceResult<DecodeUpdate> {
            Ok(DecodeUpdate::Partial(String::new()))
        }
        fn finish(&mut self) -> VoiceResult<String> {
            Ok(String::new())
        }
        fn discard(&mut self) {}
    }

    /// The stop check, with one scripted hearing per frame fed to it.
    struct Script(VecDeque<Option<StopHearing>>);

    impl StopDecoder for Script {
        fn start(&mut self) -> VoiceResult<()> {
            Ok(())
        }
        fn accept(&mut self, _pcm: &[i16]) -> VoiceResult<Option<StopHearing>> {
            Ok(self.0.pop_front().flatten())
        }
        fn finish(&mut self) -> VoiceResult<Option<StopHearing>> {
            Ok(None)
        }
        fn discard(&mut self) {}
    }

    /// Half a second of audio per frame, so a stop hold settles in a few frames.
    fn half_second() -> Vec<i16> {
        vec![0; SAMPLE_RATE as usize / 2]
    }

    fn stop_hearing(text: &str) -> Option<StopHearing> {
        Some(StopHearing {
            open: text.into(),
            started_ms: Some(600),
        })
    }

    fn listen_events(listen: &mut Listen<Frames, NoWords, Script>) -> Vec<ListenEvent> {
        let mut events = Vec::new();
        while let Ok(Some(event)) = listen.poll() {
            events.push(event);
        }
        events
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn the_menu_delete_prompt_from_idle_listens_for_stop() {
        let _stop = stop_test();
        let mut app = test_app();
        // Hands-free is on and its microphone is open; Live is idle.
        app.mic.set_enabled(true);
        app.mic.toggle();
        app.render_voice_status();
        assert_eq!(
            app.listening_mode(),
            ListenMode::Open,
            "idle, the open microphone hears instructions"
        );
        // The tray menu's Delete prompt opens the way saved_task opens it.
        app.prompt_opened();
        assert_eq!(
            app.listening_mode(),
            ListenMode::Stop,
            "the prompt listens for a stop, as a running task does"
        );
        // In that mode a "stop" is a Stop, never an instruction utterance.
        let mut listen = Listen::new(
            Frames(VecDeque::from([
                half_second(),
                half_second(),
                half_second(),
            ])),
            NoWords,
            Script(VecDeque::from([stop_hearing("stop"), None, None])),
        );
        listen.set_mode(ListenMode::Stop);
        assert_eq!(listen_events(&mut listen), [ListenEvent::Stop]);
        app.prompt_closed();
        assert_eq!(
            app.listening_mode(),
            ListenMode::Open,
            "the microphone is back after the prompt"
        );
    }

    /// The menu's saved-task delete prompt starts a reply only when spoken replies
    /// are on. With them off the box still opens and a Stop still closes it, but no
    /// reply starts and the hands-free microphone is not muted for one.
    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn the_delete_prompt_mutes_only_when_spoken_replies_are_on() {
        let _stop = stop_test();
        let mut app = test_app();
        let hwnd = app.command.0 as isize;
        let stop_the_box = || {
            thread::spawn(move || {
                thread::sleep(Duration::from_millis(300));
                unsafe {
                    let _ =
                        PostMessageW(Some(HWND(hwnd as *mut _)), STOP_EVENT, WPARAM(0), LPARAM(0));
                }
                Instant::now()
            })
        };

        app.apply_speak_replies(false, false, false);
        app.menu_tasks = vec!["morning".into()];
        let stop = stop_the_box();
        app.saved_task(saved::MENU_FIRST + 1);
        let at_stop = stop.join().expect("the stop was posted");
        let _ = super::safety::take_pending();
        assert!(
            !app.reply_mute.muted_at(at_stop),
            "with replies off the delete prompt must not mute the microphone"
        );
        assert!(
            app.speech.hushed(),
            "the prompt opened and the Stop closed its box"
        );
        assert_eq!(
            app.voice_hint_detail.as_deref(),
            Some("Kept \"morning\"."),
            "the box still answered No for the saved task"
        );

        app.apply_speak_replies(true, false, false);
        app.menu_tasks = vec!["evening".into()];
        let stop = stop_the_box();
        app.saved_task(saved::MENU_FIRST + 1);
        let at_stop = stop.join().expect("the stop was posted");
        let _ = super::safety::take_pending();
        assert!(
            app.reply_mute.muted_at(at_stop),
            "with replies on the spoken delete prompt still mutes the microphone"
        );
        assert!(
            app.speech.hushed(),
            "the prompt opened and the Stop closed its box"
        );
        assert_eq!(
            app.voice_hint_detail.as_deref(),
            Some("Kept \"evening\"."),
            "the box still answered No for the saved task"
        );
    }

    /// Records what the tray asks the overlay to show, for a test that cannot see
    /// the desktop.
    #[derive(Clone, Default)]
    struct Shown(std::rc::Rc<RefCell<Vec<String>>>);

    impl Overlay for Shown {
        fn show(&mut self, hint: Hint<'_>) {
            self.0.borrow_mut().push(hint.text.to_owned());
        }
        fn show_ending(
            &mut self,
            _wolf: WolfState,
            hint: Hint<'_>,
            _target: Option<TargetRect>,
            details: Option<Details>,
        ) {
            let details =
                details.map_or_else(String::new, |details| format!(" [details {}]", details.run));
            self.0.borrow_mut().push(format!("{}{details}", hint.text));
        }
        fn hide(&mut self) {
            self.0.borrow_mut().push("hide".into());
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn the_live_ended_notice_stays_visible_when_idle() {
        let _stop = stop_test();
        let mut app = test_app();
        let shown = Shown::default();
        let seen = shown.0.clone();
        app.overlay = Some(Box::new(shown));
        // The tray is idle: a session ends by itself.
        assert_eq!(app.voice_status, Status::Hidden);
        app.live.start(Instant::now(), Session::default());
        app.end_live(LiveEnd::Quiet);
        let last = || seen.borrow().last().cloned();
        assert_eq!(
            last().as_deref(),
            Some("Live ended."),
            "the notice is on screen"
        );
        // The next idle render does not hide it before its few seconds are up.
        app.render_voice_status();
        assert_eq!(
            last().as_deref(),
            Some("Live ended."),
            "it stays for its few seconds"
        );
    }

    fn clarification() -> PendingClarification {
        PendingClarification {
            earlier: Default::default(),
            original_command: "click Delete".into(),
            spoken: false,
            remaining: String::new(),
            guide: None,
            typed: crate::activity_log::Typed::default(),
        }
    }

    #[test]
    fn a_clarification_older_than_300s_is_not_attached_to_the_next_request() {
        let target = TargetWindow {
            hwnd: 100,
            title: "Untitled - Notepad".into(),
        };
        let mut current = Some(target.clone());
        let mut pending = None;
        remember_finished(
            &mut current,
            &mut pending,
            Some(&target),
            Some(clarification()),
        );
        // An answer inside the window still resolves the clarification.
        assert!(pending_for(pending.as_ref(), target.hwnd).is_some());
        // At +301 s the planner takes no answer, so the next request does not get it.
        if let Some((_, asked, _)) = &mut pending {
            *asked = Instant::now() - planner::ANSWER_WINDOW - Duration::from_secs(1);
        }
        assert!(pending_for(pending.as_ref(), target.hwnd).is_none());
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn a_stop_during_a_live_typed_run_keeps_the_mic_closed_after_finish() {
        let _stop = stop_test();
        let mut app = test_app();
        app.mic.set_enabled(true);
        // A mic was open before Live, and the typed run is holding the listener.
        app.live.start(
            Instant::now(),
            Session {
                mic: true,
                mic_open: true,
                speak: false,
            },
        );
        app.voice_status = Status::Working;
        app.end_live(LiveEnd::Off);
        assert!(app.reopen_mic, "the mic waits for the typed run");
        // Esc twice (or the Stop bar) stops it.
        unsafe { app.control_event(STOP, 0) };
        assert!(!app.reopen_mic, "an explicit stop keeps it closed");
        // The stopped run finishes.
        app.live_after_finish();
        assert!(!app.mic.is_open(), "nothing reopens it after the finish");
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn an_expired_or_dismissed_clarification_no_longer_blocks_live_speech() {
        let _stop = stop_test();
        let mut app = test_app();
        let route = |app: &App| {
            live_session::State {
                question: app.question_open_at(Instant::now()),
                ..live_session::State::default()
            }
            .instruction()
        };
        let target = TargetWindow {
            hwnd: 100,
            title: "Untitled - Notepad".into(),
        };
        let question = clarification();
        // A clarification waits for the typed answer...
        remember_finished(
            &mut app.target,
            &mut app.pending_clarification,
            Some(&target),
            Some(question.clone()),
        );
        assert_eq!(route(&app), live_session::Route::AnswerOnScreen);
        // ...but the planner takes no answer after its window:
        if let Some((_, asked, _)) = &mut app.pending_clarification {
            *asked = Instant::now() - planner::ANSWER_WINDOW - Duration::from_secs(1);
        }
        assert_eq!(
            route(&app),
            live_session::Route::StartTask,
            "at 301 s idle speech starts a task"
        );
        // ...and a dismissed one blocks nothing at once.
        remember_finished(
            &mut app.target,
            &mut app.pending_clarification,
            Some(&target),
            Some(question),
        );
        app.close_typing();
        assert_eq!(
            route(&app),
            live_session::Route::StartTask,
            "right after dismissal"
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn unticking_live_then_esc_restores_the_mic() {
        let _stop = stop_test();
        let mut app = test_app();
        app.mic.set_enabled(true);
        app.mic.toggle();
        app.live.start(
            Instant::now(),
            Session {
                mic: true,
                mic_open: true,
                speak: false,
            },
        );
        app.open_typing(None);
        app.end_live(LiveEnd::Off);
        assert!(!app.mic.is_open(), "the box still has the microphone");
        // Esc is the ordinary way to dismiss the box.
        unsafe { app.escape(app.command) };
        assert!(
            app.mic.is_open(),
            "the mic that was open before Live is back"
        );
        app.mic.stopped();
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn unticking_live_then_run_restores_the_mic() {
        let _stop = stop_test();
        let mut app = test_app();
        app.mic.set_enabled(true);
        app.mic.toggle();
        app.live.start(
            Instant::now(),
            Session {
                mic: true,
                mic_open: true,
                speak: false,
            },
        );
        app.open_typing(None);
        app.end_live(LiveEnd::Off);
        // Run submits the typed command instead of closing the box.
        unsafe { set_text(app.command_edit, "open notepad") };
        app.submit_typed(false);
        // The task holds the listener: the restore waits for it, then opens.
        settle(&mut app, "the typed task ends", |app| {
            !app.voice_status.is_active()
        });
        assert!(
            app.mic.is_open(),
            "the mic that was open before Live is back"
        );
        app.mic.stopped();
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn live_utterances_after_the_tray_talk_item_are_accepted() {
        let _stop = stop_test();
        let mut app = test_app();
        app.mic.set_enabled(true);
        app.mic.toggle();
        let before = app.mic.session();
        app.live.start(Instant::now(), Session::default());
        unsafe { app.control_event(TALK, 0) };
        assert_ne!(
            app.mic.session(),
            before,
            "the mic reopened as a new session"
        );
        assert!(app.mic.accepts(app.mic.session()), "its words are accepted");
        assert!(!app.mic.accepts(before), "the closed session's are not");
        app.end_live(LiveEnd::Off);
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn unticking_live_with_the_box_open_restores_the_mic_when_it_closes() {
        let _stop = stop_test();
        let mut app = test_app();
        // A hands-free microphone was open before Live.
        app.mic.set_enabled(true);
        app.mic.toggle();
        app.live.start(
            Instant::now(),
            Session {
                mic: true,
                mic_open: true,
                speak: false,
            },
        );
        // The typed box opens, which closes the microphone...
        app.open_typing(None);
        assert!(!app.mic.is_open());
        // ...and Live is unticked while it is open.
        app.end_live(LiveEnd::Off);
        assert!(!app.mic.is_open(), "the box still has the microphone");
        // Closing the box puts back the microphone that was open before Live.
        let _ = unsafe { ShowWindow(app.command, SW_HIDE) };
        app.close_typing();
        assert!(
            app.mic.is_open(),
            "the mic that was open before Live is back"
        );
        app.mic.stopped();
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn live_reopens_the_mic_after_the_tray_talk_item() {
        let _stop = stop_test();
        let mut app = test_app();
        app.mic.set_enabled(true);
        app.mic.toggle();
        app.live.start(Instant::now(), Session::default());
        app.render_voice_status();
        assert!(app.mic.is_open(), "Live's microphone is open");
        unsafe { app.control_event(TALK, 0) };
        assert!(
            app.mic.is_open(),
            "Live takes the microphone back after Push to talk"
        );
        app.end_live(LiveEnd::Off);
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn a_queued_utterance_never_answers_a_new_question() {
        let _stop = stop_test();
        let mut app = test_app();
        app.mic.set_enabled(true);
        app.mic.toggle();
        app.mic.queue("yes".into());
        // The task that was running asked a question just now, and Live is on.
        app.question.finished(true, None);
        app.live.start(Instant::now(), Session::default());
        let before = app.active_request;
        app.run_waiting();
        assert_eq!(
            app.active_request, before,
            "the queued words were not sent as the answer"
        );
        assert_eq!(
            app.voice_hint_detail.as_deref(),
            Some(live_session::ANSWER_ON_SCREEN),
            "they are dropped with the hint"
        );
        app.end_live(LiveEnd::Off);
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn live_timeout_shows_and_speaks_live_ended_with_default_settings() {
        let _stop = stop_test();
        let mut app = test_app();
        // A command is active, so Live does not open a microphone here: this is
        // about what the timeout says, not about capturing sound.
        app.voice_status = Status::Working;
        let replies = app.speech.enabled();
        unsafe { app.control_event(LIVE, 0) };
        assert!(app.live.is_on());
        app.end_live(LiveEnd::Quiet);
        assert!(!app.live.is_on());
        assert_eq!(
            app.voice_hint_detail.as_deref(),
            Some("Live ended."),
            "the notice is shown even when the tray is idle"
        );
        assert!(
            app.reply_mute.muted_at(Instant::now()),
            "Live ended. was given to the voice before replies went back"
        );
        assert_eq!(
            app.speech.enabled(),
            replies,
            "replies are back as they were"
        );
        app.voice_status = Status::Hidden;
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn quitting_during_live_keeps_the_users_settings() {
        let _stop = stop_test();
        let mut app = test_app();
        // A command is active, so Live does not open a microphone here.
        app.voice_status = Status::Working;
        let saved = Settings::load();
        let replies = app.speak_setting.load();
        unsafe { app.control_event(LIVE, 0) };
        assert!(app.live.is_on());
        // A quit during Live leaves nothing behind: neither override reached the file.
        assert_eq!(
            Settings::load(),
            saved,
            "the microphone setting is the user's"
        );
        assert_eq!(
            app.speak_setting.load(),
            replies,
            "so is the replies setting"
        );
        app.end_live(LiveEnd::Off);
        app.voice_status = Status::Hidden;
    }

    #[test]
    #[ignore = "requires Windows: the Windows CI job runs it with --ignored"]
    fn done_status_is_not_speaking() {
        // SAPI reports a finished reply as SPRS_DONE (1), not as 0: only the
        // SPRS_IS_SPEAKING bit (2) means sound is still coming out.
        use howlpc::voice::windows::is_speaking;
        assert!(!is_speaking(0), "a silent voice");
        assert!(!is_speaking(1), "SPRS_DONE: the reply has finished");
        assert!(is_speaking(2), "SPRS_IS_SPEAKING");
        assert!(is_speaking(3), "speaking while the last words finish");
    }

    #[test]
    fn a_section_command_is_the_tray_menus_own_id() {
        use crate::log_view::Command;
        let table = [
            (Command::PreviewFirst, PREVIEW_FIRST),
            (Command::DriveMode, DRIVE_MODE),
            (Command::HandsFreeMic, OPEN_MIC),
            (Command::SpeakReplies, SPEAK_REPLIES),
            (Command::Live, LIVE),
            (Command::ClearLog, CLEAR_LOG),
            (Command::OpenLog, ACTIVITY_LOG),
            (Command::Notes, NOTES),
        ];
        for (command, id) in table {
            assert_eq!(App::section_command_id(command), id, "{command:?}");
        }
        // No two section commands run the same menu item.
        let ids: std::collections::HashSet<_> = table.iter().map(|(_, id)| *id).collect();
        assert_eq!(ids.len(), table.len());
    }

    /// A click in the middle of `rect`, as the mouse sends it.
    fn press(window: HWND, rect: crate::models_picker::Rect) {
        let x = (rect.left + rect.right) / 2;
        let y = (rect.top + rect.bottom) / 2;
        let packed = ((y as isize) << 16) | (x as isize & 0xffff);
        unsafe {
            SendMessageW(
                window,
                WM_LBUTTONDOWN,
                Some(WPARAM(0)),
                Some(LPARAM(packed)),
            );
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn a_settings_toggle_matches_the_tray_menu_both_ways() {
        use crate::log_view::{Row, Toggle};
        let _stop = stop_test();
        let mut app = test_app();
        app.open_app_window();
        let window = app.app_window.expect("the app window");
        let mut client = RECT::default();
        let _ = unsafe { GetClientRect(window.hwnd(), &mut client) };
        let home = crate::app_window::layout(
            client.right,
            client.bottom,
            96,
            crate::app_window::Section::Home,
        );
        press(window.hwnd(), home.nav[3].1);
        for toggle in Toggle::ALL {
            let before = app.app_options().get(toggle);
            // The section's own click flips it, through the menu's setter.
            let page = crate::app_window::layout(
                client.right,
                client.bottom,
                96,
                crate::app_window::Section::Settings,
            )
            .content;
            let rows = crate::log_view::settings_layout(page, 96, Default::default());
            let row = rows
                .rows
                .iter()
                .find(|row| row.row == Row::Toggle(toggle))
                .expect("its row");
            press(window.hwnd(), row.rect);
            app.drain_app_events();
            assert_eq!(
                app.app_options().get(toggle),
                !before,
                "{toggle:?} changed in the tray"
            );
            assert_eq!(
                window.options().expect("the switches").get(toggle),
                !before,
                "{toggle:?} is shown changed"
            );
            // And the menu's own id flips it back, as using the menu does.
            unsafe { app.control_event(App::section_command_id(toggle.command()), 0) };
            assert_eq!(
                app.app_options().get(toggle),
                before,
                "{toggle:?} back from the menu"
            );
            assert_eq!(
                window.options().expect("the switches").get(toggle),
                before,
                "{toggle:?} is shown back"
            );
        }
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn left_click_on_the_tray_opens_the_app_window() {
        let _stop = stop_test();
        let mut app = test_app();
        assert!(app.app_window.is_none(), "nothing is made before a click");
        // The mouse's left click on the icon.
        app.tray_event(NIN_SELECT, POINT::default())
            .expect("the click");
        let window = app.app_window.expect("the app window was made");
        assert!(window.is_visible());
        let first = window.hwnd();
        // A second click brings the same window forward; it makes no second one.
        app.tray_event(NIN_SELECT, POINT::default())
            .expect("the click");
        assert_eq!(app.app_window.expect("still there").hwnd(), first);
        assert!(window.is_visible());
        // The left click no longer opens the small command box.
        assert!(!unsafe { IsWindowVisible(app.command) }.as_bool());
        // The keyboard's activation key does the same.
        app.tray_event(NIN_KEYSELECT, POINT::default())
            .expect("the click");
        assert_eq!(app.app_window.expect("still there").hwnd(), first);
        unsafe {
            let _ = SendMessageW(first, WM_CLOSE, None, None);
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn right_click_keeps_the_tray_menu_with_open_howl_first() {
        let _stop = stop_test();
        // The routing: a left click opens the window, a right click the menu.
        assert_eq!(tray_action(NIN_SELECT), TrayAction::OpenApp);
        assert_eq!(tray_action(NIN_KEYSELECT), TrayAction::OpenApp);
        assert_eq!(tray_action(WM_CONTEXTMENU), TrayAction::Menu);
        assert_eq!(tray_action(WM_LBUTTONDOWN), TrayAction::None);

        let mut app = test_app();
        let menu = unsafe { app.build_menu() }.expect("the tray menu");
        unsafe {
            assert!(GetMenuItemCount(Some(menu)) > 4);
            assert_eq!(GetMenuItemID(menu, 0), OPEN_HOWL as u32);
            let mut text = [0u16; 64];
            let len = GetMenuStringW(menu, 0, Some(&mut text), MF_BYPOSITION);
            assert!(len > 0, "the first item has its words");
            assert_eq!(String::from_utf16_lossy(&text[..len as usize]), "Open Howl");
            // The command box's item is still there, right after it.
            assert_eq!(GetMenuItemID(menu, 1), OPEN as u32);
            let _ = DestroyMenu(menu);
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn progress_updates_never_bring_the_app_window_forward() -> Result<()> {
        let _stop = stop_test();
        use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
        let mut app = test_app();
        app.open_app_window();
        let app_window = app.app_window.expect("the app window");
        let window = app_window.hwnd();
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSW {
                lpfnWndProc: Some(plain_window),
                hInstance: instance,
                lpszClassName: w!("HowlPCAppFocusTest"),
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&class), 0);
            let other = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class.lpszClassName,
                w!("The window the user works in"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                500,
                100,
                400,
                300,
                None,
                None,
                Some(instance),
                None,
            )?;
            bring_to_front(other);
            thread::sleep(Duration::from_millis(300));
            assert_eq!(
                GetForegroundWindow(),
                other,
                "the user's window is in front"
            );

            let before = app_window.status();
            // A running request's progress, through the tray's own status path.
            app.voice_status = Status::Working;
            app.voice_hint_detail = Some("Step 3 of 4: Choose 'Save as'".into());
            app.render_voice_status();
            let after = app_window.status();
            let front = GetForegroundWindow();
            let active = GetActiveWindow();

            let _ = DestroyWindow(other);
            let _ = UnregisterClassW(class.lpszClassName, Some(instance));

            assert_eq!(
                front, other,
                "a progress update never brings the app window forward"
            );
            assert_ne!(active, window, "the app window is not active");
            assert_ne!(before, after, "the update was applied");
            assert!(IsWindowVisible(window).as_bool(), "it is still open");
            Ok(())
        }
    }

    /// A window another process owns, titled `title`, until it is killed.
    struct TargetFixture(std::process::Child);

    impl Drop for TargetFixture {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn target_window(title: &str) -> TargetFixture {
        use std::process::{Command, Stdio};
        const FORM: &str = r#"
Add-Type -AssemblyName System.Windows.Forms
$form = New-Object Windows.Forms.Form
$form.Text = $env:HOWL_FIXTURE_TITLE
$form.Width = 420
$form.Height = 320
[Windows.Forms.Application]::Run($form)
"#;
        let child = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-STA", "-Command", FORM])
            .env("HOWL_FIXTURE_TITLE", title)
            .stdout(Stdio::null())
            .spawn()
            .expect("launch the window fixture");
        let fixture = TargetFixture(child);
        let wanted = wide(title);
        let started = Instant::now();
        loop {
            let found = unsafe { FindWindowW(None, PCWSTR(wanted.as_ptr())) };
            if let Ok(found) = found
                && !found.is_invalid()
                && unsafe { IsWindowVisible(found) }.as_bool()
            {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "the fixture window opens"
            );
            thread::sleep(Duration::from_millis(100));
        }
        // Showing the form activates it: let that settle.
        thread::sleep(Duration::from_millis(300));
        fixture
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn a_command_typed_in_the_app_window_targets_the_window_that_was_in_front() -> Result<()> {
        let _stop = stop_test();
        let _a = target_window("Howl D3 target A");
        let _b = target_window("Howl D3 target B");
        let (titles_a, titles_b) = (wide("Howl D3 target A"), wide("Howl D3 target B"));
        let window_a = unsafe { FindWindowW(None, PCWSTR(titles_a.as_ptr())) }?;
        let window_b = unsafe { FindWindowW(None, PCWSTR(titles_b.as_ptr())) }?;
        assert!(!window_a.is_invalid() && !window_b.is_invalid());

        // The user is in A when they click the tray wolf.
        bring_to_front(window_a);
        let mut app = test_app();
        app.open_app_window();
        assert_eq!(
            app.target.as_ref().map(|target| target.hwnd),
            Some(window_a.0 as isize),
            "the window in front was captured"
        );

        // They go back to B. A command typed in the app window still acts in A.
        bring_to_front(window_b);
        assert_eq!(unsafe { GetForegroundWindow() }, window_b);
        assert_eq!(
            app.user_window().map(|target| target.hwnd),
            Some(window_a.0 as isize),
            "the command targets the window that was in front before the app window"
        );
        app.run_from_app("hello");
        settle(&mut app, "the command ends", |app| {
            !app.voice_status.is_active()
        });
        assert_eq!(
            app.target.as_ref().map(|target| target.hwnd),
            Some(window_a.0 as isize),
            "the request ended in A"
        );
        unsafe {
            let window = app.app_window.expect("the app window").hwnd();
            let _ = SendMessageW(window, WM_CLOSE, None, None);
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn esc_twice_stops_while_the_app_window_is_open() {
        let _stop = stop_test();
        let mut app = test_app();
        app.open_app_window();
        let window = app.app_window.expect("the app window").hwnd();
        bring_to_front(window);
        // A request is running: its id is active and the stop watch is armed.
        app.controls.active.store(7, Ordering::SeqCst);
        let check = app.controls.stop_check(7);
        app.set_stop_keys(true);
        unsafe { double_escape() };
        // The hook posted STOP_EVENT to the tray window: handle it as the loop does.
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, Some(app.command), 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
                app.show_safety_changes();
            }
        }
        app.set_stop_keys(false);
        assert!(
            check.stopped_by_user(),
            "Esc twice stopped request 7 while the app window was in front"
        );
        unsafe {
            let _ = SendMessageW(window, WM_CLOSE, None, None);
        }
    }

    #[test]
    fn every_ending_closes_the_hint_windows() {
        let _stop = stop_test();
        let mut app = test_app();
        app.apply_speak_replies(false, false, false);
        // Each row: the ending the worker reports, the hint on screen when it arrives,
        // and the status if it is not Working.
        type Ending = (
            &'static str,
            Option<StepOutcome>,
            bool,
            &'static str,
            Option<Status>,
        );
        let rows: [Ending; 10] = [
            (
                "done",
                Some(StepOutcome::Completed(Verification::Verified)),
                false,
                "Done: clicked \"Save\".",
                None,
            ),
            (
                "done unconfirmed",
                Some(StepOutcome::Completed(Verification::Unknown)),
                false,
                "Sent to \"Save\", but no change was confirmed.",
                None,
            ),
            (
                "stopped by the user",
                Some(StepOutcome::Stopped),
                false,
                "Stopped.",
                None,
            ),
            (
                "failed",
                Some(StepOutcome::ActionFailed(
                    howlpc::actions::contract::ActionError::Unavailable,
                )),
                false,
                "Could not act on \"Save\".",
                None,
            ),
            (
                "asked",
                Some(StepOutcome::Ambiguous),
                true,
                "Which one: \"Save\" or \"Save as\"?",
                None,
            ),
            (
                "timed out",
                Some(StepOutcome::Stopped),
                false,
                "Stopped: the task is not finished after 180 seconds.",
                None,
            ),
            (
                "question unanswered",
                Some(StepOutcome::Stopped),
                false,
                "Waiting for your answer",
                None,
            ),
            (
                "blocked",
                Some(StepOutcome::Blocked),
                false,
                "Blocked: Howl never runs administrator actions.",
                None,
            ),
            (
                "a second ending after the first",
                Some(StepOutcome::Completed(Verification::Verified)),
                false,
                "Waiting for your answer",
                Some(Status::NeedsInput),
            ),
            (
                "esc twice, then the worker's ending",
                Some(StepOutcome::Stopped),
                false,
                "Stopping...",
                None,
            ),
        ];
        for (label, outcome, question, hint, status) in rows {
            let shown = Shown::default();
            let seen = shown.0.clone();
            app.overlay = Some(Box::new(shown));
            app.voice_status = status.unwrap_or(Status::Working);
            app.voice_hint_detail = Some(hint.into());
            app.hint_target = Some(TargetRect {
                left: 10,
                top: 10,
                right: 110,
                bottom: 40,
            });
            app.render_voice_status();
            if label.starts_with("esc twice") {
                app.stop_command();
            }
            let finished = Finished {
                outcome,
                detail: format!("{label} detail"),
                pill: None,
                clarification: None,
                confirmation: None,
                bounds: None,
                target: None,
                voice_unavailable: false,
                wolf: None,
                question,
                executed_any: true,
                tour: None,
                preview: false,
                speech: None,
                run: None,
            };
            app.finish(finished);
            // The deadline passes, as the hint timer does.
            app.hide_hint();
            assert_eq!(
                seen.borrow().last().map(String::as_str),
                Some("hide"),
                "{label}: the hint windows are closed: {:?}",
                seen.borrow()
            );
            assert_eq!(app.voice_hint_detail, None, "{label}: no hint is kept");
            assert_eq!(app.hint_target, None, "{label}: no outline is kept");
            app.voice_status = Status::Hidden;
            app.clear_hint();
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn a_run_refused_while_a_task_runs_says_why_in_the_app_window() {
        let _stop = stop_test();
        let mut app = test_app();
        app.open_app_window();
        let window = app.app_window.expect("the app window");
        let command = window.command();
        unsafe {
            let _ = SetWindowTextW(command, w!("hello"));
        }
        // A request is already running.
        app.voice_status = Status::Working;
        app.run_from_app("hello");
        let mut typed = [0u16; 64];
        let len = unsafe { GetWindowTextW(command, &mut typed) }.max(0) as usize;
        let mut label = [0u16; 256];
        let label_len = unsafe { GetWindowTextW(app.result, &mut label) }.max(0) as usize;
        let shown = window.status().expect("a status").line;
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
        assert_eq!(
            String::from_utf16_lossy(&typed[..len]),
            "hello",
            "the text stays"
        );
        assert_eq!(
            shown,
            String::from_utf16_lossy(&label[..label_len]),
            "the app window says what the small box says"
        );
        assert_eq!(shown, QUICK_COMMAND);
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn a_command_typed_after_returning_to_the_app_window_targets_the_window_left_last() -> Result<()>
    {
        let _a = target_window("Howl D3 target A");
        let _b = target_window("Howl D3 target B");
        let (titles_a, titles_b) = (wide("Howl D3 target A"), wide("Howl D3 target B"));
        let window_a = unsafe { FindWindowW(None, PCWSTR(titles_a.as_ptr())) }?;
        let window_b = unsafe { FindWindowW(None, PCWSTR(titles_b.as_ptr())) }?;
        // The user is in A when they click the tray wolf.
        bring_to_front(window_a);
        let mut app = test_app();
        app.open_app_window();
        let app_hwnd = app.app_window.expect("the app window").hwnd();
        assert_eq!(
            app.target.as_ref().map(|target| target.hwnd),
            Some(window_a.0 as isize),
            "the tray click captured A"
        );
        // They work in B, then click back into the app window to type.
        bring_to_front(window_b);
        bring_to_front(app_hwnd);
        app.drain_app_events();
        assert_eq!(
            app.user_window().map(|target| target.hwnd),
            Some(window_b.0 as isize),
            "coming back makes the window left last the target"
        );
        // And the command really runs in B.
        app.run_from_app("hello");
        settle(&mut app, "the command ends", |app| {
            !app.voice_status.is_active()
        });
        let target = app.target.as_ref().map(|target| target.hwnd);
        unsafe { SendMessageW(app_hwnd, WM_CLOSE, None, None) };
        assert_eq!(target, Some(window_b.0 as isize), "the command acted in B");
        Ok(())
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn the_run_button_runs_the_typed_command_through_the_tray_loop() {
        let _stop = stop_test();
        use crate::app_window::RUN_ID;
        let mut app = test_app();
        app.open_app_window();
        let window = app.app_window.expect("the app window");
        let command = window.command();
        let run =
            unsafe { GetDlgItem(Some(window.hwnd()), RUN_ID as i32) }.expect("the Run button");
        unsafe {
            let _ = SetWindowTextW(command, w!("hello"));
            SendMessageW(run, BM_CLICK, None, None);
        }
        assert!(!app.typed, "the click alone runs nothing");
        // The loop's own tail: this is what turns the click into a request.
        app.after_message();
        let typed = app.typed;
        settle(&mut app, "the command ends", |app| {
            !app.voice_status.is_active()
        });
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
        assert!(typed, "the loop started the typed command");
    }

    #[test]
    fn a_closed_question_takes_its_waiting_hint_with_it() {
        let _stop = stop_test();
        let mut app = test_app();
        app.apply_speak_replies(false, false, false);
        let shown = Shown::default();
        let seen = shown.0.clone();
        app.overlay = Some(Box::new(shown));
        // The hint a preview left just before the question.
        app.voice_status = Status::Working;
        app.voice_hint_detail = Some("Typing into the box".into());
        app.hint_target = Some(TargetRect {
            left: 10,
            top: 10,
            right: 110,
            bottom: 40,
        });
        app.render_voice_status();
        let (ask, answered) = planner::Ask::for_test(
            "Type \"Hello\" into \"Text editor\"?",
            "This may delete something.",
        );
        // What the listener posts when it hears a stop phrase, which closes the box.
        let window = app.command.0 as isize;
        let spoken = thread::spawn(move || {
            thread::sleep(Duration::from_millis(300));
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(window as *mut _)),
                    STOP_EVENT,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        });
        app.answer_step(ask);
        spoken.join().unwrap();
        assert_eq!(
            answered.recv_timeout(Duration::from_secs(5)),
            Ok(Answer::Stopped),
            "the spoken stop closed the question"
        );
        assert_eq!(
            app.voice_hint_detail,
            None,
            "the waiting hint goes with the question: {:?}",
            seen.borrow()
        );
        assert_ne!(
            seen.borrow().last().map(String::as_str),
            Some("Waiting for your answer"),
            "the overlay no longer shows it: {:?}",
            seen.borrow()
        );
        super::safety::take_pending();
    }

    /// A step question that runs out its time leaves no hint window up: the hint that
    /// waited with it goes with it, the ending renders its own, and that one expires.
    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn a_step_question_that_runs_out_of_time_takes_every_hint_window_with_it() {
        let _stop = stop_test();
        let mut app = test_app();
        app.apply_speak_replies(false, false, false);
        let shown = Shown::default();
        let seen = shown.0.clone();
        app.overlay = Some(Box::new(shown));
        // The request a step question belongs to, as a running task has it.
        app.active_request = 1;
        app.voice_status = Status::Working;
        app.voice_hint_detail = Some("Typing into the box".into());
        app.hint_target = Some(TargetRect {
            left: 10,
            top: 10,
            right: 110,
            bottom: 40,
        });
        app.render_voice_status();
        let (ask, answered) = planner::Ask::for_test(
            "Type \"Hello\" into \"Text editor\"?",
            "This may delete something.",
        );
        // The product waits 30 s; the test cuts it short.
        with_step_limit(Duration::from_millis(300), || app.answer_step(ask));
        assert_eq!(
            answered.recv_timeout(Duration::from_secs(5)),
            Ok(Answer::TimedOut),
            "nobody answered, so the question timed out"
        );
        assert_eq!(
            app.voice_hint_detail,
            None,
            "the waiting hint goes with the question: {:?}",
            seen.borrow()
        );
        // The planner stops for the unanswered question and the worker says so.
        app.finish(Finished {
            outcome: Some(StepOutcome::Stopped),
            detail: "Stopped: no answer in 30 s, so Howl did not type.".into(),
            pill: None,
            clarification: None,
            confirmation: None,
            bounds: None,
            target: None,
            voice_unavailable: false,
            wolf: None,
            question: false,
            executed_any: true,
            tour: None,
            preview: false,
            speech: None,
            run: None,
        });
        // The deadline passes, as the hint timer does.
        app.hide_hint();
        assert_eq!(
            seen.borrow().last().map(String::as_str),
            Some("hide"),
            "every hint window is closed: {:?}",
            seen.borrow()
        );
        assert_eq!(app.voice_hint_detail, None, "no hint is kept");
        assert_eq!(app.hint_target, None, "no outline is kept");
        super::safety::take_pending();
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn a_task_started_by_voice_shows_in_the_run_view() {
        let _stop = stop_test();
        let mut app = test_app();
        app.open_app_window();
        let window = app.app_window.expect("the app window");
        // The hands-free entry: what a heard utterance runs.
        app.run_heard("hello".into());
        let id = app.active_request;
        let shown = app.runs.lock().shown().cloned().expect("a run for it");
        settle(&mut app, "the command ends", |app| {
            !app.voice_status.is_active()
        });
        let ended = app.runs.lock().shown().cloned().expect("still shown");
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
        assert_ne!(id, 0, "the request started");
        assert_eq!(shown.id, id);
        assert_eq!(
            shown.request,
            crate::run_view::WORKING_REQUEST,
            "the heard words are never kept, even while it runs"
        );
        assert!(shown.is_running(), "it shows while it runs");
        assert_eq!(ended.id, id);
        assert!(!ended.is_running(), "and keeps the ending after");
        assert!(!ended.ending.is_empty(), "the ending line is kept");
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn a_finished_command_keeps_no_word_of_the_saved_notes() {
        let _stop = stop_test();
        let file = notes_window::file().expect("a test's notes file");
        let mut notes = howlpc::planner::notes::Notes::default();
        notes.set_about("My case is Wisteriacrescent");
        file.save(&notes).unwrap();
        let mut app = test_app();
        app.open_app_window();
        app.voice_status = Status::Working;
        app.active_request = 7;
        app.last_request = 7;
        app.controls.active.store(7, Ordering::SeqCst);
        app.runs.lock().begin(
            7,
            Some("Wisteriacrescent - Editor"),
            SystemTime::now(),
            Instant::now(),
        );
        let detail = "Sent to \"Open the file ---- Wiste…\", but no change was confirmed.";
        app.finish(Finished {
            outcome: Some(StepOutcome::Completed(Verification::Unknown)),
            executed_any: true,
            confirmation: None,
            detail: detail.into(),
            ..approval_finished()
        });
        let kept = app.runs.lock().shown().cloned().expect("the run");
        file.save(&howlpc::planner::notes::Notes::default())
            .unwrap();
        assert_eq!(app.voice_hint_detail.as_deref(), Some(detail));
        assert_eq!(kept.target.as_deref(), Some("[from your notes] - Editor"));
        assert!(kept.ending.starts_with("Sent to"), "{}", kept.ending);
        assert!(!kept.ending.contains("Wist"), "{}", kept.ending);
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn the_activity_log_file_holds_no_word_of_the_saved_notes() {
        let _stop = stop_test();
        let file = notes_window::file().expect("a test's notes file");
        let mut notes = howlpc::planner::notes::Notes::default();
        notes.set_about("My case is Wisteriacrescent");
        file.save(&notes).unwrap();
        let app = test_app();
        let log = &app.controls.log;
        log.record(Entry::window_step(
            "click Wisteriacrescent".into(),
            "Wisteriacrescent".into(),
            "click".into(),
            StepOutcome::Completed(Verification::Verified),
            false,
        ));
        file.save(&howlpc::planner::notes::Notes::default())
            .unwrap();
        let written = std::fs::read_to_string(log.path().expect("the log")).unwrap();
        let line = written.lines().last().expect("a line");
        assert!(
            line.ends_with(
                " | instruction: click [from your notes] | control: [from your notes] | action: click | result: done | approval: not needed"
            ),
            "{line}"
        );
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn stop_in_the_run_view_is_a_user_stop() {
        let _stop = stop_test();
        let mut app = test_app();
        // Preview holds a step until Go or Stop, so the Stop lands in flight.
        app.preview_first = true;
        app.open_app_window();
        let window = app.app_window.expect("the app window");
        app.run_heard("hello".into());
        let id = app.active_request;
        assert_ne!(id, 0, "the request started");
        let panel = window.run_view().expect("the run view");
        panel.refresh();
        let stop = panel.stop_button();
        assert!(!stop.is_invalid(), "Stop shows while the run runs");
        // The click alone runs nothing: it posts the tray's stop message, which
        // the loop answers in one place, whatever posted it.
        unsafe {
            SendMessageW(
                stop,
                windows::Win32::UI::WindowsAndMessaging::BM_CLICK,
                None,
                None,
            )
        };
        let mut msg = MSG::default();
        let posted = unsafe {
            PeekMessageW(
                &mut msg,
                Some(app.command),
                STOP_EVENT,
                STOP_EVENT,
                PM_REMOVE,
            )
        }
        .as_bool();
        assert!(posted, "the Stop posts the tray's stop message");
        unsafe { DispatchMessageW(&msg) };
        let user_stop = app.controls.stop_check(id).stopped_by_user();
        settle(&mut app, "the request ends", |app| {
            !app.voice_status.is_active()
        });
        let ended = app.runs.lock().shown().cloned().expect("still shown");
        // A Stop after the ending changes nothing: it is not carried over.
        let before = ended.ending.clone();
        app.after_message();
        let after = app.runs.lock().shown().cloned().expect("still shown");
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
        assert!(user_stop, "the Stop is marked as the user's");
        // The ending itself is the planner's: with no model set up here it is the
        // model error, never a second "Stopped" invented by the tray.
        assert_eq!(after.ending, before, "a late Stop rewrites nothing");
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn the_run_view_never_brings_the_app_window_forward_during_a_task() -> Result<()> {
        let _stop = stop_test();
        use windows::Win32::UI::Input::KeyboardAndMouse::GetActiveWindow;
        let mut app = test_app();
        app.open_app_window();
        let window = app.app_window.expect("the app window");
        let hwnd = window.hwnd();
        unsafe {
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSW {
                lpfnWndProc: Some(plain_window),
                hInstance: instance,
                lpszClassName: w!("HowlRunViewFocusTest"),
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&class), 0);
            let other = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class.lpszClassName,
                w!("The window the user works in"),
                WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                500,
                100,
                400,
                300,
                None,
                None,
                Some(instance),
                None,
            )?;
            bring_to_front(other);
            thread::sleep(Duration::from_millis(300));
            assert_eq!(
                GetForegroundWindow(),
                other,
                "the user's window is in front"
            );

            // A task's whole life, through the run view's own store and refresh.
            let now = Instant::now();
            {
                let mut runs = app.runs.lock();
                runs.begin(9, Some("notes - Notepad"), SystemTime::now(), now);
                runs.preview("Step 1 of 2: click File (menu)");
                runs.entry(&Entry::note("the menu opened"));
            }
            app.app_refresh();
            let front = GetForegroundWindow();
            let active = GetActiveWindow();

            let _ = DestroyWindow(other);
            let _ = UnregisterClassW(class.lpszClassName, Some(instance));

            assert_eq!(
                front, other,
                "a run update never brings the app window forward"
            );
            assert_ne!(active, hwnd, "the app window is not active");
            assert!(IsWindowVisible(hwnd).as_bool(), "it is still open");
            Ok(())
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn details_opens_the_app_window_on_that_run() {
        let _stop = stop_test();
        let mut app = test_app();
        app.runs
            .lock()
            .begin(7, None, SystemTime::now(), Instant::now());
        details::open_run_details(7);
        let mut msg = MSG::default();
        let posted = unsafe {
            PeekMessageW(
                &mut msg,
                Some(app.command),
                RUN_DETAILS,
                RUN_DETAILS,
                PM_REMOVE,
            )
        }
        .as_bool();
        assert!(posted, "Details posts the run to the tray");
        assert_eq!(msg.wParam.0, 7, "the run it names");
        // The loop's own arm opens the window on it.
        app.open_app_window_on_run(msg.wParam.0 as u64);
        let window = app.app_window.expect("the app window");
        assert!(window.is_visible());
        assert_eq!(app.runs.lock().shown().map(|run| run.id), Some(7));
        unsafe { SendMessageW(window.hwnd(), WM_CLOSE, None, None) };
    }

    /// Preview first holds the quick open until Go: the draft it would open is
    /// never shown in Home, live or in the stopped run's skipped row.
    #[test]
    fn stopped_mail_preview_never_shows_draft() {
        let _stop = stop_test();
        let mut app = test_app();
        app.apply_speak_replies(false, false, false);
        app.preview_first = true;
        app.open_app_window();
        app.target = None;
        let draft = "open mailto:?body=ReviewCanary";
        app.run_from_app(draft);
        let id = app.active_request;
        assert_ne!(id, 0);
        settle(&mut app, "the real quick-open preview is present", |app| {
            app.runs.lock().shown().is_some_and(|run| {
                run.id == id
                    && run
                        .steps
                        .iter()
                        .any(|step| step.action.starts_with("Opening"))
            })
        });
        assert!(
            app.controls.step.is_waiting(),
            "nothing is allowed to start before Go"
        );
        let live = app
            .runs
            .lock()
            .shown()
            .expect("live run")
            .steps
            .iter()
            .find(|step| step.action.starts_with("Opening"))
            .expect("quick open row")
            .action
            .clone();
        app.stop_command();
        settle(&mut app, "the unopened draft is canceled", |app| {
            !app.voice_status.is_active()
        });
        app.open_app_window_on_run(id);
        let kept = app.runs.lock().shown().expect("recent run").clone();
        assert_eq!(
            kept.end,
            End::Stopped,
            "the draft was never opened: {kept:?}"
        );
        assert!(kept.ending.contains("Nothing was opened"), "{kept:?}");
        assert!(
            !live.contains("ReviewCanary")
                && kept
                    .steps
                    .iter()
                    .all(|step| !step.action.contains("ReviewCanary")),
            "Home exposes the draft body live ({live:?}) and keeps it after Stop: {:?}",
            kept.steps
        );
    }

    /// A Details click is for that run: it shows Home, even when the window was
    /// left on another page, instead of reopening the remembered one.
    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn opus_c_details_from_models_reveals_run() {
        let _stop = stop_test();
        let mut app = test_app();
        running_app(&mut app);
        app.runs
            .lock()
            .end(7, Ending::of(End::Done, "done"), Instant::now());
        app.voice_status = Status::Done;
        let window = app.app_window.expect("the app window");
        let panel = window.run_view().expect("the run view");
        let mut client = RECT::default();
        unsafe { GetClientRect(window.hwnd(), &mut client).expect("the window's size") };
        let row =
            app_window::layout(client.right, client.bottom, 96, app_window::Section::Home).nav[2].1;
        unsafe {
            SendMessageW(
                window.hwnd(),
                WM_LBUTTONDOWN,
                None,
                Some(LPARAM((((row.top + 6) << 16) | (row.left + 8)) as isize)),
            )
        };
        assert_eq!(
            window.section(),
            Some(app_window::Section::Models),
            "the click opened Models"
        );
        window.hide();
        app.open_app_window_on_run(7);
        assert_eq!(window.section(), Some(app_window::Section::Home));
        assert!(
            unsafe { IsWindowVisible(panel.hwnd()).as_bool() },
            "Details left the run panel hidden on {:?}",
            window.section()
        );
    }

    /// Send what waits for the thread's windows, as the tray's loop does.
    fn deliver(app: &mut App) {
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                match msg.message {
                    CONTROL_EVENT => app.control_event(msg.wParam.0, msg.lParam.0),
                    _ => {
                        DispatchMessageW(&msg);
                    }
                }
            }
        }
    }

    /// The whole way from a corrected run to a saved preference, by the real controls:
    /// the finished run opens nothing by itself, its button opens the Notes window on
    /// the app with the rule left for the user to write, and only Save keeps it.
    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn a_corrected_run_is_remembered_only_through_the_notes_windows_save() {
        use windows::Win32::UI::{
            Input::KeyboardAndMouse::GetFocus, WindowsAndMessaging::BM_CLICK,
        };
        let _stop = stop_test();
        let file = notes_window::file().expect("a test's notes file");
        let mut notes = howlpc::planner::notes::Notes::default();
        notes.set_app("synth", "Sign as Fay").unwrap();
        file.save(&notes).unwrap();

        let mut app = test_app();
        running_app(&mut app);
        let window = app.app_window.expect("the app window");
        let panel = window.run_view().expect("the run view");
        let remember =
            || unsafe { GetDlgItem(Some(panel.hwnd()), crate::run_view::REMEMBER_ID as i32) };
        assert!(remember().is_err(), "nothing is offered while a task runs");
        let front = unsafe { GetForegroundWindow() };
        app.finish(Finished {
            outcome: Some(StepOutcome::Completed(Verification::Verified)),
            executed_any: true,
            run: Some(crate::run_view::RunFacts {
                request: "print the report".into(),
                ending: "Done: Opened the preview.".into(),
                reply: Some("Opened the preview.".into()),
                teaches: Some("synth".into()),
            }),
            target: None,
            confirmation: None,
            detail: "Done: Opened the preview.".into(),
            ..approval_finished()
        });
        app.app_refresh();
        deliver(&mut app);
        assert_eq!(unsafe { GetForegroundWindow() }, front, "no focus is taken");
        assert!(
            notes_window::controls().is_none(),
            "nothing opens by itself"
        );
        let button = remember().expect("the finished run offers it");
        assert!(unsafe { IsWindowVisible(button) }.as_bool());
        let dir = PathBuf::from("target/app-window-renders");
        let dpi = unsafe { GetDpiForSystem() };
        crate::models_picker::save_window_png(window.hwnd(), &dir, &format!("remember-run-{dpi}"))
            .expect("the render");

        let click = |button: HWND| unsafe {
            SendMessageW(button, BM_CLICK, None, None);
        };
        click(button);
        deliver(&mut app);
        let [notes_hwnd, status, named, rule, note, save] =
            notes_window::controls().expect("the Notes window");
        assert!(unsafe { IsWindowVisible(notes_hwnd) }.as_bool());
        assert_eq!(unsafe { GetFocus() }, rule, "ready for the rule");
        let text = |control| unsafe { window_text(control) };
        assert_eq!(text(status), notes_window::REVIEW);
        assert_eq!(text(named), "synth");
        assert_eq!(text(note), "Sign as Fay");
        assert_eq!(text(rule), "", "nothing from the task is filled in");
        assert_eq!(file.load().unwrap(), notes, "opening it saves nothing");

        crate::models_picker::save_window_png(notes_hwnd, &dir, &format!("remember-review-{dpi}"))
            .expect("the render");
        unsafe { set_text(rule, "Use Print Preview rather than Print") };
        // Closed without Save, then opened again: the rule is gone.
        unsafe { SendMessageW(notes_hwnd, WM_CLOSE, None, None) };
        deliver(&mut app);
        assert_eq!(file.load().unwrap(), notes, "closing it saves nothing");
        click(button);
        deliver(&mut app);
        assert_eq!(text(rule), "");

        // A rule never follows a changed app name.
        unsafe {
            set_text(rule, "Use Print Preview rather than Print");
            set_text(named, "other");
        }
        click(save);
        deliver(&mut app);
        assert_eq!(text(status), notes_window::OTHER_APP);
        assert_eq!(file.load().unwrap(), notes);

        // The user names the app again and moves on to the rule.
        unsafe {
            let _ = SetFocus(Some(named));
            set_text(named, "synth");
            let _ = SetFocus(Some(rule));
        }
        deliver(&mut app);
        assert_eq!(text(note), "Sign as Fay", "the app's own note is back");
        unsafe { set_text(rule, "Use Print Preview rather than Print") };
        click(save);
        deliver(&mut app);
        let saved = file.load().unwrap();
        assert_eq!(
            saved.preferences("synth"),
            Some("Use Print Preview rather than Print")
        );
        assert_eq!(saved.app("synth"), Some("Sign as Fay"));

        let forget = unsafe { GetDlgItem(Some(notes_hwnd), notes_window::FORGET as i32) };
        click(forget.expect("Forget preferences"));
        deliver(&mut app);
        assert_eq!(file.load().unwrap(), notes, "forgotten, and the note stays");

        // The next run offers nothing of its own.
        app.runs
            .lock()
            .begin(8, None, SystemTime::now(), Instant::now());
        app.app_refresh();
        assert!(!unsafe { IsWindowVisible(button) }.as_bool());
        unsafe {
            SendMessageW(notes_hwnd, WM_CLOSE, None, None);
            SendMessageW(window.hwnd(), WM_CLOSE, None, None);
        }
        let _ = file.save(&Default::default());
    }

    /// The Notes window as the run view opens it, laid out for each of these work areas
    /// and scales: the whole window is in the work area, every control is inside it, Tab
    /// reaches each one in reading order, and Alt+S saves.
    /// The last case is this screen's own work area and scale.
    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn every_notes_control_is_reachable_on_short_and_scaled_screens() {
        use windows::Win32::Graphics::Gdi::ClientToScreen;
        use windows::Win32::UI::{
            Input::KeyboardAndMouse::GetFocus,
            WindowsAndMessaging::{
                GW_CHILD, GW_HWNDNEXT, GetNextDlgTabItem, GetSystemMetrics, GetWindow,
                SM_CXMAXTRACK, WM_SYSCHAR,
            },
        };
        let _stop = stop_test();
        let mut app = test_app();
        let file = notes_window::file().expect("a test's notes file");
        let dir = PathBuf::from("target/app-window-renders");
        for case in [
            Some((1920, 1080, 96)),
            Some((1366, 768, 120)),
            Some((1280, 720, 144)),
            Some((1920, 1080, 168)),
            None,
        ] {
            file.save(&Default::default()).unwrap();
            let (name, work, dpi) = match case {
                Some((width, height, dpi)) => {
                    // Windows makes no window wider than this, whatever is asked for.
                    let widest = unsafe { GetSystemMetrics(SM_CXMAXTRACK) };
                    if notes_window::WIDE.size[0] * dpi / 96 > widest {
                        println!("{width}x{height}-{dpi}: not run, this screen is too narrow");
                        continue;
                    }
                    let work = [0, 0, width, height - 48 * dpi / 96];
                    notes_window::show_in(Some("synth"), true, dpi, work);
                    (format!("{width}x{height}-{dpi}"), work, dpi)
                }
                None => {
                    notes_window::review("synth");
                    let mut work = RECT::default();
                    unsafe {
                        SystemParametersInfoW(
                            SPI_GETWORKAREA,
                            0,
                            Some(&mut work as *mut RECT as *mut _),
                            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                        )
                    }
                    .unwrap();
                    let work = [work.left, work.top, work.right, work.bottom];
                    ("own".to_owned(), work, unsafe { GetDpiForSystem() } as i32)
                }
            };
            deliver(&mut app);
            let [window, status, named, rule, note, save] =
                notes_window::controls().expect("the Notes window");
            let mut frame = RECT::default();
            let mut client = RECT::default();
            unsafe {
                GetWindowRect(window, &mut frame).unwrap();
                GetClientRect(window, &mut client).unwrap();
            }
            println!("{name}: dpi {dpi}, work {work:?}, window {frame:?}, client {client:?}");
            assert!(
                frame.left >= work[0]
                    && frame.top >= work[1]
                    && frame.right <= work[2]
                    && frame.bottom <= work[3],
                "{name}: {frame:?} in {work:?}"
            );
            let mut origin = POINT::default();
            let _ = unsafe { ClientToScreen(window, &mut origin) };
            let place = |child: HWND| {
                let mut at = RECT::default();
                unsafe { GetWindowRect(child, &mut at) }.unwrap();
                [
                    at.left - origin.x,
                    at.top - origin.y,
                    at.right - origin.x,
                    at.bottom - origin.y,
                ]
            };
            let mut child = unsafe { GetWindow(window, GW_CHILD) };
            let mut seen = 0;
            while let Ok(control) = child {
                let [left, top, right, bottom] = place(control);
                assert!(
                    left >= 0 && top >= 0 && right <= client.right && bottom <= client.bottom,
                    "{name}: a control at {:?} in {client:?}",
                    [left, top, right, bottom]
                );
                seen += 1;
                child = unsafe { GetWindow(control, GW_HWNDNEXT) };
            }
            assert!(seen >= 14, "{name}: {seen} controls");
            assert_eq!(unsafe { GetFocus() }, rule, "{name}: ready for the rule");
            assert_eq!(unsafe { window_text(status) }, notes_window::REVIEW);
            let mut order = vec![named];
            loop {
                let last = *order.last().unwrap();
                let next = unsafe { GetNextDlgTabItem(window, Some(last), false) }.unwrap();
                if next == named {
                    break;
                }
                order.push(next);
                assert!(order.len() <= 8, "{name}: Tab never comes back");
            }
            assert_eq!(order.len(), 8, "{name}: Tab reaches every control");
            assert_eq!((order[2], order[3], order[6]), (note, rule, save), "{name}");
            crate::models_picker::save_window_png(window, &dir, &format!("notes-{name}"))
                .expect("the render");

            let alt = |key: char| {
                let message = MSG {
                    hwnd: unsafe { GetFocus() },
                    message: WM_SYSCHAR,
                    wParam: WPARAM(key as usize),
                    lParam: LPARAM(1 << 29),
                    ..Default::default()
                };
                unsafe { IsDialogMessageW(window, &message) }.as_bool()
            };
            unsafe {
                let _ = SetFocus(Some(save));
            }
            // Wine's dialog manager moves nothing for a label's key in a window that is not
            // a dialog, so what this screen does is only shown.
            alt('p');
            println!(
                "{name}: Alt+P moves to the rule: {}",
                unsafe { GetFocus() } == rule
            );
            unsafe { set_text(rule, "Use Print Preview") };
            assert!(alt('s'));
            deliver(&mut app);
            assert_eq!(
                file.load().unwrap().preferences("synth"),
                Some("Use Print Preview"),
                "{name}: Alt+S"
            );
            unsafe { SendMessageW(window, WM_CLOSE, None, None) };
        }
        let _ = file.save(&Default::default());
    }
}
