use std::{
    cell::UnsafeCell,
    collections::VecDeque,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{ERROR_SUCCESS, HANDLE, RPC_E_CHANGED_MODE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Media::{
            Audio::{
                AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_S_BUFFER_EMPTY, AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, CALLBACK_FUNCTION, DEVICE_STATE_ACTIVE,
                HWAVEIN, IAudioCaptureClient, IAudioClient, IMMDevice, IMMDeviceEnumerator,
                MMDeviceEnumerator, WAVE_FORMAT_PCM, WAVE_FORMAT_QUERY, WAVE_MAPPED, WAVE_MAPPER,
                WAVEFORMATEX, WAVEHDR, WAVEINCAPSW, eCapture, eCommunications, eConsole,
                waveInAddBuffer, waveInClose, waveInGetDevCapsW, waveInGetNumDevs, waveInOpen,
                waveInPrepareHeader, waveInReset, waveInStart, waveInStop, waveInUnprepareHeader,
            },
            MM_WIM_DATA,
        },
        System::{
            Com::{
                CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
                CoUninitialize,
            },
            Registry::{
                HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
                RegGetValueW,
            },
            Threading::{CreateEventW, SetEvent, WaitForSingleObject},
        },
    },
    core::{PCWSTR, PSTR, w},
};

use super::super::{
    PcmCapture, SAMPLE_RATE,
    contract::VoiceUnavailable,
    diag,
    mic_check::{MicConsent, MicStatus, evaluate_windows_mic_consent, pcm_level_percent},
    pcm::{AudioFormat, PcmResampler, WAVE_FORMAT_EXTENSIBLE_TAG, parse_wave_format},
};

/// Maximum packets to drain per wake/poll cycle (covers RDP burst delivery).
pub(super) const DRAIN_LIMIT: usize = 32;
/// 500 ms shared-mode WASAPI capture buffer (in 100-ns units) to absorb RDP Remote Audio bursts.
const WASAPI_BUFFER_HNS: i64 = 5_000_000;
const WINMM_BUFFER_COUNT: usize = 8;
const CHUNK: usize = SAMPLE_RATE as usize / 10;
const HEADER_SIZE: u32 = size_of::<WAVEHDR>() as u32;
const INPUT_FORMAT: WAVEFORMATEX = WAVEFORMATEX {
    wFormatTag: WAVE_FORMAT_PCM as u16,
    nChannels: 1,
    nSamplesPerSec: SAMPLE_RATE,
    nAvgBytesPerSec: SAMPLE_RATE * 2,
    nBlockAlign: 2,
    wBitsPerSample: 16,
    cbSize: 0,
};

struct ComGuard {
    uninit: bool,
}

impl ComGuard {
    fn init() -> Result<Self, windows::core::Error> {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self { uninit: true })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self { uninit: false })
        } else {
            Err(windows::core::Error::from(hr))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.uninit {
            unsafe { CoUninitialize() };
        }
    }
}

struct CoTaskMemGuard(*mut WAVEFORMATEX);

impl Drop for CoTaskMemGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CoTaskMemFree(Some(self.0.cast())) };
        }
    }
}

struct PacketGuard<'a> {
    capture: &'a IAudioCaptureClient,
    frames: u32,
}

impl Drop for PacketGuard<'_> {
    fn drop(&mut self) {
        let _ = unsafe { self.capture.ReleaseBuffer(self.frames) };
    }
}

fn default_capture_device() -> Result<IMMDevice, windows::core::Error> {
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }?;
    unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) }
        .or_else(|_| unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eCommunications) })
}

fn active_wasapi_capture_count() -> Option<usize> {
    let _com = ComGuard::init().ok()?;
    let enumerator: IMMDeviceEnumerator =
        unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok()?;
    let collection =
        unsafe { enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) }.ok()?;
    let count = unsafe { collection.GetCount() }.ok()? as usize;
    Some(count)
}

unsafe fn parse_mix_format(ptr: *const WAVEFORMATEX) -> Option<AudioFormat> {
    if ptr.is_null() {
        return None;
    }
    let wfx = unsafe { ptr.read_unaligned() };
    let format_tag = wfx.wFormatTag;
    let channels = wfx.nChannels;
    let sample_rate = wfx.nSamplesPerSec;
    let bits_per_sample = wfx.wBitsPerSample;
    let block_align = wfx.nBlockAlign;
    let cb_size = wfx.cbSize;
    let sub_format = if format_tag == WAVE_FORMAT_EXTENSIBLE_TAG && cb_size >= 22 {
        let mut guid = [0u8; 16];
        unsafe {
            std::ptr::copy_nonoverlapping(ptr.cast::<u8>().add(24), guid.as_mut_ptr(), 16);
        }
        Some(guid)
    } else {
        None
    };
    parse_wave_format(
        format_tag,
        channels,
        sample_rate,
        bits_per_sample,
        block_align,
        sub_format,
    )
}

struct WasapiSession {
    capture: IAudioCaptureClient,
    client: IAudioClient,
    resampler: PcmResampler,
    _event: Rc<OwnedHandle>,
    running: bool,
    // Keep last so COM stays initialized until the WASAPI interfaces above are dropped.
    _com: ComGuard,
}

impl WasapiSession {
    fn start(event: Rc<OwnedHandle>) -> Result<Self, String> {
        let com = ComGuard::init().map_err(|err| format!("CoInitializeEx: {err}"))?;
        let device = default_capture_device()
            .map_err(|err| format!("GetDefaultAudioEndpoint(eCapture): {err}"))?;

        let event_handle = HANDLE(event.as_raw_handle());
        let autoconvert_err = match Self::open_autoconvert(&device, event_handle) {
            Ok((client, capture)) => {
                diag::record_info("mic.start", "WASAPI shared autoconvert 16000Hz 1ch i16");
                return Ok(Self {
                    capture,
                    client,
                    resampler: PcmResampler::new(AudioFormat::TARGET_16K_MONO_I16, SAMPLE_RATE),
                    _event: event,
                    running: true,
                    _com: com,
                });
            }
            Err(err) => err,
        };

        let event_mix_err = match Self::open_mix_format(&device, Some(event_handle)) {
            Ok((client, capture, format)) => {
                diag::record_info(
                    "mic.start",
                    &format!("WASAPI shared mix-event {}", format.describe()),
                );
                return Ok(Self {
                    capture,
                    client,
                    resampler: PcmResampler::new(format, SAMPLE_RATE),
                    _event: event,
                    running: true,
                    _com: com,
                });
            }
            Err(err) => err,
        };

        match Self::open_mix_format(&device, None) {
            Ok((client, capture, format)) => {
                diag::record_info(
                    "mic.start",
                    &format!("WASAPI shared mix-poll {}", format.describe()),
                );
                Ok(Self {
                    capture,
                    client,
                    resampler: PcmResampler::new(format, SAMPLE_RATE),
                    _event: event,
                    running: true,
                    _com: com,
                })
            }
            Err(poll_err) => Err(format!(
                "autoconvert({autoconvert_err}); mix-event({event_mix_err}); mix-poll({poll_err})"
            )),
        }
    }

    fn open_autoconvert(
        device: &IMMDevice,
        event: HANDLE,
    ) -> Result<(IAudioClient, IAudioCaptureClient), String> {
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|err| format!("Activate: {err}"))?;
        let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                WASAPI_BUFFER_HNS,
                0,
                &INPUT_FORMAT,
                None,
            )
        }
        .map_err(|err| format!("Initialize: {err}"))?;
        unsafe { client.SetEventHandle(event) }.map_err(|err| format!("SetEventHandle: {err}"))?;
        let capture: IAudioCaptureClient =
            unsafe { client.GetService() }.map_err(|err| format!("GetService: {err}"))?;
        unsafe { client.Start() }.map_err(|err| format!("Start: {err}"))?;
        Ok((client, capture))
    }

    fn open_mix_format(
        device: &IMMDevice,
        event: Option<HANDLE>,
    ) -> Result<(IAudioClient, IAudioCaptureClient, AudioFormat), String> {
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|err| format!("Activate: {err}"))?;
        let mix_ptr =
            unsafe { client.GetMixFormat() }.map_err(|err| format!("GetMixFormat: {err}"))?;
        let _mix_guard = CoTaskMemGuard(mix_ptr);
        let format = unsafe { parse_mix_format(mix_ptr) }
            .ok_or_else(|| "unsupported WASAPI mix format".to_string())?;
        let flags = if event.is_some() {
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK
        } else {
            0
        };
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                flags,
                WASAPI_BUFFER_HNS,
                0,
                mix_ptr,
                None,
            )
        }
        .map_err(|err| format!("Initialize({}): {err}", format.describe()))?;
        if let Some(handle) = event {
            unsafe { client.SetEventHandle(handle) }
                .map_err(|err| format!("SetEventHandle: {err}"))?;
        }
        let capture: IAudioCaptureClient =
            unsafe { client.GetService() }.map_err(|err| format!("GetService: {err}"))?;
        unsafe { client.Start() }.map_err(|err| format!("Start: {err}"))?;
        Ok((client, capture, format))
    }

    fn read(&mut self) -> Result<Option<Vec<i16>>, VoiceUnavailable> {
        loop {
            let next_frames = unsafe { self.capture.GetNextPacketSize() }.map_err(|err| {
                diag::record_error("mic.read", &format!("WASAPI GetNextPacketSize: {err}"));
                VoiceUnavailable
            })?;
            if next_frames == 0 {
                return Ok(None);
            }
            let mut data: *mut u8 = std::ptr::null_mut();
            let mut frames: u32 = 0;
            let mut flags: u32 = 0;
            if let Err(err) = unsafe {
                self.capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
            } {
                if err.code() == AUDCLNT_S_BUFFER_EMPTY {
                    return Ok(None);
                }
                diag::record_error("mic.read", &format!("WASAPI GetBuffer: {err}"));
                return Err(VoiceUnavailable);
            }
            if frames == 0 {
                return Ok(None);
            }
            let _packet = PacketGuard {
                capture: &self.capture,
                frames,
            };
            let pcm = if (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                self.resampler.push_silence(frames as usize)
            } else {
                let byte_len = (frames as usize)
                    .checked_mul(self.resampler.format().block_align)
                    .ok_or(VoiceUnavailable)?;
                let bytes = unsafe { std::slice::from_raw_parts(data, byte_len) };
                self.resampler.convert_bytes(bytes)
            };
            if !pcm.is_empty() {
                return Ok(Some(pcm));
            }
        }
    }

    fn stop(&mut self) -> Result<(), VoiceUnavailable> {
        if self.running {
            self.running = false;
            unsafe { self.client.Stop() }.map_err(|err| {
                diag::record_error("mic.stop", &format!("WASAPI Stop: {err}"));
                VoiceUnavailable
            })?;
        }
        Ok(())
    }
}

impl Drop for WasapiSession {
    fn drop(&mut self) {
        if self.running {
            self.running = false;
            let _ = unsafe { self.client.Stop() };
        }
    }
}

struct Buffer {
    header: UnsafeCell<WAVEHDR>,
    pcm: UnsafeCell<[i16; CHUNK]>,
    done: AtomicBool,
}

struct WinMmSession {
    handle: HWAVEIN,
    event: Rc<OwnedHandle>,
    queue: VecDeque<Box<Buffer>>,
    running: bool,
}

impl WinMmSession {
    fn start(event: Rc<OwnedHandle>) -> Result<Self, String> {
        let mut handle = HWAVEIN::default();
        let code = unsafe {
            waveInOpen(
                Some(&mut handle),
                WAVE_MAPPER,
                &INPUT_FORMAT,
                Some(on_wave_input as *const () as usize),
                Some(event.as_raw_handle() as usize),
                CALLBACK_FUNCTION | WAVE_MAPPED,
            )
        };
        if code != 0 {
            return Err(format!("waveInOpen MMRESULT {code}"));
        }
        let mut session = Self {
            handle,
            event,
            queue: VecDeque::with_capacity(WINMM_BUFFER_COUNT),
            running: true,
        };
        for _ in 0..WINMM_BUFFER_COUNT {
            session
                .enqueue(Box::new(Buffer {
                    header: UnsafeCell::new(WAVEHDR::default()),
                    pcm: UnsafeCell::new([0; CHUNK]),
                    done: AtomicBool::new(false),
                }))
                .map_err(|_| "waveInPrepareHeader/waveInAddBuffer failed".to_string())?;
        }
        let start_code = unsafe { waveInStart(handle) };
        if start_code != 0 {
            return Err(format!("waveInStart MMRESULT {start_code}"));
        }
        diag::record_info("mic.start", "WinMM fallback 16000Hz 1ch i16");
        Ok(session)
    }

    fn enqueue(&mut self, buffer: Box<Buffer>) -> Result<(), VoiceUnavailable> {
        // Store the box before handing its stable address to the driver.
        self.queue.push_back(buffer);
        let buffer = self.queue.back().ok_or(VoiceUnavailable)?;
        let header = buffer.header.get();
        buffer.done.store(false, Ordering::Relaxed);
        unsafe {
            *header = WAVEHDR {
                lpData: PSTR(buffer.pcm.get().cast()),
                dwBufferLength: (CHUNK * size_of::<i16>()) as u32,
                dwUser: std::ptr::from_ref(&buffer.done) as usize,
                ..WAVEHDR::default()
            };
        }
        check_mm("waveInPrepareHeader", unsafe {
            waveInPrepareHeader(self.handle, header, HEADER_SIZE)
        })?;
        check_mm("waveInAddBuffer", unsafe {
            waveInAddBuffer(self.handle, header, HEADER_SIZE)
        })
    }

    fn read(&mut self) -> Result<Option<Vec<i16>>, VoiceUnavailable> {
        while let Some(buffer) = self.queue.front() {
            if !buffer.done.load(Ordering::Acquire) {
                return Ok(None);
            }
            check_mm("waveInUnprepareHeader", unsafe {
                waveInUnprepareHeader(self.handle, buffer.header.get(), HEADER_SIZE)
            })?;
            let buffer = self.queue.pop_front().ok_or(VoiceUnavailable)?;
            // The callback signaled completion before Rust reads device-written data.
            let bytes = unsafe { (*buffer.header.get()).dwBytesRecorded as usize };
            if bytes > CHUNK * 2 || !bytes.is_multiple_of(2) {
                diag::record_error("mic.read", &format!("WinMM invalid byte count {bytes}"));
                return Err(VoiceUnavailable);
            }
            let pcm = unsafe { &*buffer.pcm.get() }[..bytes / 2].to_vec();
            if self.running {
                self.enqueue(buffer)?;
            }
            if !pcm.is_empty() {
                return Ok(Some(pcm));
            }
        }
        Ok(None)
    }

    fn stop(&mut self) -> Result<(), VoiceUnavailable> {
        check_mm("waveInStop", unsafe { waveInStop(self.handle) })?;
        check_mm("waveInReset", unsafe { waveInReset(self.handle) })?;
        self.running = false;
        Ok(())
    }
}

impl Drop for WinMmSession {
    fn drop(&mut self) {
        unsafe { waveInReset(self.handle) };
        for buffer in &self.queue {
            unsafe { waveInUnprepareHeader(self.handle, buffer.header.get(), HEADER_SIZE) };
        }
        if unsafe { waveInClose(self.handle) } != 0 {
            // A failed close can leave the driver holding the event and buffer pointers.
            std::mem::forget(std::mem::take(&mut self.queue));
            std::mem::forget(Rc::clone(&self.event));
        }
    }
}

enum Session {
    Wasapi(WasapiSession),
    WinMm(WinMmSession),
}

impl Session {
    fn start(event: Rc<OwnedHandle>) -> Result<Self, VoiceUnavailable> {
        diag::clear_last_error();
        match WasapiSession::start(Rc::clone(&event)) {
            Ok(session) => Ok(Self::Wasapi(session)),
            Err(wasapi_err) => {
                diag::record_info(
                    "mic.start",
                    &format!("WASAPI failed ({wasapi_err}); trying WinMM"),
                );
                match WinMmSession::start(event) {
                    Ok(session) => Ok(Self::WinMm(session)),
                    Err(winmm_err) => {
                        diag::record_error(
                            "mic.start",
                            &format!("WASAPI: {wasapi_err}; WinMM: {winmm_err}"),
                        );
                        Err(VoiceUnavailable)
                    }
                }
            }
        }
    }

    fn read(&mut self) -> Result<Option<Vec<i16>>, VoiceUnavailable> {
        match self {
            Self::Wasapi(session) => session.read(),
            Self::WinMm(session) => session.read(),
        }
    }

    fn stop(&mut self) -> Result<(), VoiceUnavailable> {
        match self {
            Self::Wasapi(session) => session.stop(),
            Self::WinMm(session) => session.stop(),
        }
    }
}

pub struct Microphone {
    event: Rc<OwnedHandle>,
    session: Option<Session>,
}

impl Microphone {
    pub(super) fn probe() -> Result<(), VoiceUnavailable> {
        diag::clear_last_error();
        let wasapi_err = match probe_wasapi() {
            Ok(()) => return Ok(()),
            Err(err) => err,
        };
        let winmm_code = unsafe {
            waveInOpen(
                None,
                WAVE_MAPPER,
                &INPUT_FORMAT,
                None,
                None,
                WAVE_FORMAT_QUERY | WAVE_MAPPED,
            )
        };
        if winmm_code == 0 {
            return Ok(());
        }
        diag::record_error(
            "mic.probe",
            &format!("WASAPI: {wasapi_err}; WinMM MMRESULT {winmm_code}"),
        );
        Err(VoiceUnavailable)
    }

    pub fn new() -> Result<Self, VoiceUnavailable> {
        let event = unsafe { CreateEventW(None, false, false, None) }.map_err(|err| {
            diag::record_error("mic.new", &format!("CreateEventW: {err}"));
            VoiceUnavailable
        })?;
        let event = unsafe { OwnedHandle::from_raw_handle(event.0) };
        Ok(Self {
            event: Rc::new(event),
            session: None,
        })
    }

    /// The event the capture session signals when audio is ready, for a caller that
    /// waits on it itself.
    pub fn event(&self) -> HANDLE {
        HANDLE(self.event.as_raw_handle())
    }
}

fn probe_wasapi() -> Result<(), String> {
    let _com = ComGuard::init().map_err(|err| format!("CoInitializeEx: {err}"))?;
    let device = default_capture_device()
        .map_err(|err| format!("GetDefaultAudioEndpoint(eCapture): {err}"))?;
    let client: IAudioClient =
        unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(|err| format!("Activate: {err}"))?;
    let mix_ptr = unsafe { client.GetMixFormat() }.map_err(|err| format!("GetMixFormat: {err}"))?;
    let _guard = CoTaskMemGuard(mix_ptr);
    if unsafe { parse_mix_format(mix_ptr) }.is_none() {
        return Err("unsupported WASAPI mix format".into());
    }
    Ok(())
}

impl PcmCapture for Microphone {
    fn start(&mut self) -> Result<(), VoiceUnavailable> {
        self.discard();
        self.session = Some(Session::start(Rc::clone(&self.event))?);
        Ok(())
    }

    fn read(&mut self) -> Result<Option<Vec<i16>>, VoiceUnavailable> {
        self.session.as_mut().ok_or(VoiceUnavailable)?.read()
    }

    fn stop(&mut self) -> Result<(), VoiceUnavailable> {
        self.session.as_mut().ok_or(VoiceUnavailable)?.stop()
    }

    fn discard(&mut self) {
        self.session = None;
    }
}

unsafe extern "system" fn on_wave_input(
    _: HWAVEIN,
    message: u32,
    event: usize,
    header: usize,
    _: usize,
) {
    if message == MM_WIM_DATA {
        // Only this header's completion flag is shared between the callback and reader.
        let done = unsafe { (*(header as *const WAVEHDR)).dwUser } as *const AtomicBool;
        unsafe { &*done }.store(true, Ordering::Release);
        let _ = unsafe { SetEvent(HANDLE(event as *mut _)) };
    }
}

fn check_mm(stage: &str, code: u32) -> Result<(), VoiceUnavailable> {
    if code == 0 {
        Ok(())
    } else {
        diag::record_error(stage, &format!("WinMM MMRESULT {code}"));
        Err(VoiceUnavailable)
    }
}

pub fn probe_microphone() -> MicStatus {
    let policy = read_reg_dword(
        HKEY_LOCAL_MACHINE,
        w!(r"SOFTWARE\Policies\Microsoft\Windows\AppPrivacy"),
        w!("LetAppsAccessMicrophone"),
    );
    let machine = read_reg_string(
        HKEY_LOCAL_MACHINE,
        w!(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone"
        ),
        w!("Value"),
    );
    let user = read_reg_string(
        HKEY_CURRENT_USER,
        w!(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone"
        ),
        w!("Value"),
    );
    let non_packaged = read_reg_string(
        HKEY_CURRENT_USER,
        w!(
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\microphone\NonPackaged"
        ),
        w!("Value"),
    );
    match evaluate_windows_mic_consent(
        policy,
        machine.as_deref(),
        user.as_deref(),
        non_packaged.as_deref(),
    ) {
        MicConsent::RestrictedByPolicy => return MicStatus::RestrictedByPolicy,
        MicConsent::Denied => return MicStatus::PermissionDenied,
        MicConsent::Allowed => {}
    }

    let wasapi_count = active_wasapi_capture_count().unwrap_or(0);
    let winmm_count = unsafe { waveInGetNumDevs() } as usize;
    let count = wasapi_count.max(winmm_count);
    if count == 0 {
        return MicStatus::NoMicrophone;
    }

    let mut caps = WAVEINCAPSW::default();
    let device_name = if winmm_count > 0
        && unsafe { waveInGetDevCapsW(0, &mut caps, size_of::<WAVEINCAPSW>() as u32) } == 0
    {
        let pname = caps.szPname;
        let end = pname.iter().position(|&ch| ch == 0).unwrap_or(pname.len());
        let name = String::from_utf16_lossy(&pname[..end]).trim().to_string();
        if name.is_empty() {
            "Default Windows microphone".into()
        } else {
            name
        }
    } else {
        "Default Windows microphone".into()
    };

    MicStatus::Ready {
        device_name,
        device_count: count,
    }
}

pub fn test_microphone_levels(
    duration: Duration,
    cancel: &AtomicBool,
    mut on_level: impl FnMut(u8),
) -> Result<u8, MicStatus> {
    let status = probe_microphone();
    if !status.is_ready() {
        return Err(status);
    }
    let mut mic = Microphone::new().map_err(|_| MicStatus::DeviceBusy)?;
    mic.start().map_err(|_| MicStatus::DeviceBusy)?;

    let deadline = Instant::now() + duration;
    let mut peak = 0u8;
    while !cancel.load(Ordering::Relaxed) {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let wait_ms = remaining.as_millis().clamp(1, 50) as u32;
        let ready = unsafe { WaitForSingleObject(mic.event(), wait_ms) };
        if ready != WAIT_OBJECT_0 && ready != WAIT_TIMEOUT {
            mic.discard();
            return Err(MicStatus::DeviceBusy);
        }
        for _ in 0..DRAIN_LIMIT {
            match mic.read() {
                Ok(Some(pcm)) => {
                    let level = pcm_level_percent(&pcm);
                    peak = peak.max(level);
                    on_level(level);
                }
                Ok(None) => break,
                Err(_) => {
                    mic.discard();
                    return Err(MicStatus::DeviceBusy);
                }
            }
        }
    }
    let _ = mic.stop();
    mic.discard();
    Ok(peak)
}

fn read_reg_dword(root: HKEY, subkey: PCWSTR, value: PCWSTR) -> Option<u32> {
    let mut data = 0u32;
    let mut size = size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            root,
            subkey,
            value,
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut size),
        )
    };
    (status == ERROR_SUCCESS).then_some(data)
}

fn read_reg_string(root: HKEY, subkey: PCWSTR, value: PCWSTR) -> Option<String> {
    let mut buffer = [0u16; 64];
    let mut size = (buffer.len() * size_of::<u16>()) as u32;
    let status = unsafe {
        RegGetValueW(
            root,
            subkey,
            value,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let len = (size as usize / size_of::<u16>()).min(buffer.len());
    let end = buffer[..len].iter().position(|&ch| ch == 0).unwrap_or(len);
    Some(String::from_utf16_lossy(&buffer[..end]))
}
