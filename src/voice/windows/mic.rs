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
        Foundation::{ERROR_SUCCESS, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Media::{
            Audio::{
                CALLBACK_FUNCTION, HWAVEIN, WAVE_FORMAT_PCM, WAVE_FORMAT_QUERY, WAVE_MAPPER,
                WAVEFORMATEX, WAVEHDR, WAVEINCAPSW, waveInAddBuffer, waveInClose,
                waveInGetDevCapsW, waveInGetNumDevs, waveInOpen, waveInPrepareHeader, waveInReset,
                waveInStart, waveInStop, waveInUnprepareHeader,
            },
            MM_WIM_DATA,
        },
        System::{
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
    mic_check::{MicConsent, MicStatus, evaluate_windows_mic_consent, pcm_level_percent},
};

pub(super) const BUFFER_COUNT: usize = 4;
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

struct Buffer {
    header: UnsafeCell<WAVEHDR>,
    pcm: UnsafeCell<[i16; CHUNK]>,
    done: AtomicBool,
}

pub struct Microphone {
    event: Rc<OwnedHandle>,
    session: Option<Session>,
}

impl Microphone {
    pub(super) fn probe() -> Result<(), VoiceUnavailable> {
        check(unsafe {
            waveInOpen(
                None,
                WAVE_MAPPER,
                &INPUT_FORMAT,
                None,
                None,
                WAVE_FORMAT_QUERY,
            )
        })
    }

    pub fn new() -> Result<Self, VoiceUnavailable> {
        let event =
            unsafe { CreateEventW(None, false, false, None) }.map_err(|_| VoiceUnavailable)?;
        let event = unsafe { OwnedHandle::from_raw_handle(event.0) };
        Ok(Self {
            event: Rc::new(event),
            session: None,
        })
    }

    pub(super) fn event(&self) -> HANDLE {
        HANDLE(self.event.as_raw_handle())
    }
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
        let session = self.session.as_mut().ok_or(VoiceUnavailable)?;
        session.check_overrun()?;
        check(unsafe { waveInStop(session.handle) })?;
        check(unsafe { waveInReset(session.handle) })?;
        session.running = false;
        Ok(())
    }

    fn discard(&mut self) {
        self.session = None;
    }
}

struct Session {
    handle: HWAVEIN,
    event: Rc<OwnedHandle>,
    queue: VecDeque<Box<Buffer>>,
    running: bool,
}

impl Session {
    fn start(event: Rc<OwnedHandle>) -> Result<Self, VoiceUnavailable> {
        let mut handle = HWAVEIN::default();
        check(unsafe {
            waveInOpen(
                Some(&mut handle),
                WAVE_MAPPER,
                &INPUT_FORMAT,
                Some(on_wave_input as *const () as usize),
                Some(event.as_raw_handle() as usize),
                CALLBACK_FUNCTION,
            )
        })?;
        let mut session = Self {
            handle,
            event,
            queue: VecDeque::with_capacity(BUFFER_COUNT),
            running: true,
        };
        for _ in 0..BUFFER_COUNT {
            session.enqueue(Box::new(Buffer {
                header: UnsafeCell::new(WAVEHDR::default()),
                pcm: UnsafeCell::new([0; CHUNK]),
                done: AtomicBool::new(false),
            }))?;
        }
        check(unsafe { waveInStart(handle) })?;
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
        check(unsafe { waveInPrepareHeader(self.handle, header, HEADER_SIZE) })?;
        check(unsafe { waveInAddBuffer(self.handle, header, HEADER_SIZE) })
    }

    fn check_overrun(&self) -> Result<(), VoiceUnavailable> {
        if let Some(buffer) = self.queue.back()
            && buffer.done.load(Ordering::Acquire)
        {
            // No buffer remained queued: the device may have dropped speech.
            return Err(VoiceUnavailable);
        }
        Ok(())
    }

    fn read(&mut self) -> Result<Option<Vec<i16>>, VoiceUnavailable> {
        if self.running {
            self.check_overrun()?;
        }
        while let Some(buffer) = self.queue.front() {
            if !buffer.done.load(Ordering::Acquire) {
                return if self.running {
                    Ok(None)
                } else {
                    Err(VoiceUnavailable)
                };
            }
            check(unsafe { waveInUnprepareHeader(self.handle, buffer.header.get(), HEADER_SIZE) })?;
            let buffer = self.queue.pop_front().ok_or(VoiceUnavailable)?;
            // The callback signaled completion before Rust reads device-written data.
            let bytes = unsafe { (*buffer.header.get()).dwBytesRecorded as usize };
            if bytes > CHUNK * 2 || !bytes.is_multiple_of(2) {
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
}

impl Drop for Session {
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

fn check(code: u32) -> Result<(), VoiceUnavailable> {
    (code == 0).then_some(()).ok_or(VoiceUnavailable)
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

    let count = unsafe { waveInGetNumDevs() } as usize;
    if count == 0 {
        return MicStatus::NoMicrophone;
    }

    let mut caps = WAVEINCAPSW::default();
    let device_name =
        if unsafe { waveInGetDevCapsW(0, &mut caps, size_of::<WAVEINCAPSW>() as u32) } == 0 {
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
        if ready == WAIT_TIMEOUT {
            continue;
        }
        if ready != WAIT_OBJECT_0 {
            mic.discard();
            return Err(MicStatus::DeviceBusy);
        }
        for _ in 0..BUFFER_COUNT {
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
