use std::{
    env, fs,
    io::{self, BufReader},
    os::windows::ffi::OsStrExt,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use windows::{
    Win32::{
        Media::Audio::{PlaySoundW, SND_FILENAME, SND_NODEFAULT, SND_SYNC},
        System::{
            ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::GetCurrentProcess,
        },
    },
    core::PCWSTR,
};
use zipline::{
    actions::{
        FixtureExecutor,
        contract::{Action, ActionError, ActionExecutor, Operation, Receipt, Route},
    },
    commands::Grammar,
    core::contract::{Engine, StepOutcome},
    safety::FixedPolicy,
    uia::{
        FixtureUi,
        contract::{Element, ElementRef, Role, Snapshot, TreeQuality},
    },
    verification::{EventVerifier, contract::Verification},
    voice::{
        PcmCapture, PushToTalk, SAMPLE_RATE,
        contract::VoiceInput,
        diag,
        windows::{Microphone, Vosk},
    },
};

use super::{word_errors, words};

const PAD: Duration = Duration::from_millis(180);
const POLL: Duration = Duration::from_millis(10);
const PLAYBACK_TIMEOUT: Duration = Duration::from_secs(12);
const TARGET: ElementRef = ElementRef { snapshot: 1, id: 1 };
const PROBE_TONE_MS: u32 = 600;
const PROBE_TONE_PEAK: f32 = 12_000.0;
const PROBE_AUDIBLE_PEAK: u16 = 1_000;

type TestResult<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Deserialize, Serialize)]
struct Case {
    id: String,
    source: String,
    accent: String,
    noise_db_snr: Option<i32>,
    wav: PathBuf,
    reference: String,
    target: String,
    #[serde(default)]
    smoke: bool,
}

#[derive(Serialize)]
struct Sample {
    #[serde(flatten)]
    case: Case,
    transcript: String,
    reference_words: usize,
    word_errors: usize,
    word_error_rate: f64,
    playback_ms: u128,
    playback_end_to_final_ms: u128,
    release_to_final_ms: u128,
    playback_end_to_verified_ms: Option<u128>,
    task_success: bool,
    outcome: String,
    dispatched: Option<String>,
}

#[derive(Serialize)]
struct Report {
    schema_version: u32,
    status: &'static str,
    engine: &'static str,
    capture: &'static str,
    playback: &'static str,
    cases: usize,
    exact_transcripts: usize,
    successful_tasks: usize,
    reference_words: usize,
    word_errors: usize,
    word_error_rate: f64,
    peak_working_set_bytes: usize,
    samples: Vec<Sample>,
}

#[test]
#[ignore = "requires a configured virtual cable and pinned offline voice fixtures; see docs/voice-harness.md"]
fn default_microphone_voice_tasks() -> TestResult<()> {
    let manifest = env_path("ZIPLINE_VOICE_CASES")?;
    let root = manifest
        .parent()
        .ok_or("manifest needs a parent directory")?;
    let cases: Vec<Case> = serde_json::from_reader(BufReader::new(fs::File::open(&manifest)?))?;
    if !cases.iter().any(|case| case.smoke) {
        return Err("manifest needs a clean smoke case".into());
    }
    let decoder = Vosk::load(&env_path("VOSK_DLL")?, &env_path("VOSK_MODEL")?)?;
    let mut voice = PushToTalk::new(Microphone::new()?, decoder);
    let mut samples = Vec::new();
    for case in cases {
        let id = case.id.clone();
        samples.push(
            measure(case, root, &mut voice)
                .map_err(|err| io::Error::other(format!("{id}: {err}")))?,
        );
    }
    let reference_words = samples.iter().map(|sample| sample.reference_words).sum();
    let word_errors = samples.iter().map(|sample| sample.word_errors).sum();
    let smoke_passed = samples
        .iter()
        .filter(|sample| sample.case.smoke)
        .all(|sample| sample.task_success && sample.word_errors == 0);
    let report = Report {
        schema_version: 1,
        status: if smoke_passed {
            "passed"
        } else {
            "smoke_failed"
        },
        engine: "Zipline Engine, Grammar, FixedPolicy, EventVerifier and FixtureExecutor",
        capture: "production Microphone (WASAPI shared mode, WinMM fallback) + PushToTalk + Vosk",
        playback: "WinMM PlaySoundW (default render endpoint)",
        cases: samples.len(),
        exact_transcripts: samples.iter().filter(|s| s.word_errors == 0).count(),
        successful_tasks: samples.iter().filter(|s| s.task_success).count(),
        reference_words,
        word_errors,
        word_error_rate: word_errors as f64 / reference_words as f64,
        peak_working_set_bytes: peak_working_set()?,
        samples,
    };
    serde_json::to_writer_pretty(
        fs::File::create(env_path("ZIPLINE_VOICE_REPORT")?)?,
        &report,
    )?;
    println!(
        "{} cases, {}/{} exact, {}/{} tasks verified, WER {:.1}%",
        report.cases,
        report.exact_transcripts,
        report.cases,
        report.successful_tasks,
        report.cases,
        report.word_error_rate * 100.0,
    );
    assert!(
        smoke_passed,
        "clean TTS control did not transcribe and verify"
    );
    Ok(())
}

#[derive(Serialize)]
struct Probe {
    schema_version: u32,
    capture: &'static str,
    reason: String,
}

/// Reports whether sound played on the default playback endpoint reaches Zipline's
/// `Microphone`. It recognizes no speech, so a passing probe is not a voice result.
#[test]
#[ignore = "plays a tone on the default playback endpoint; run scripts/voice-harness/probe.ps1"]
fn default_microphone_hears_default_playback() -> TestResult<()> {
    let report = env_path("ZIPLINE_VOICE_PROBE")?;
    let tone = report.with_extension("wav");
    fs::write(&tone, probe_tone())?;
    let (capture, reason) = match hear(&tone.canonicalize()?) {
        Ok(peak) if peak >= PROBE_AUDIBLE_PEAK => (
            "available",
            format!("Zipline's Microphone heard the probe tone (peak {peak} of 32767)."),
        ),
        Ok(peak) => (
            "unavailable",
            format!(
                "Zipline's Microphone opened the default capture endpoint but the probe tone did not reach it (peak {peak} of 32767)."
            ),
        ),
        Err(reason) => ("unavailable", reason),
    };
    println!("voice capture probe: {capture}: {reason}");
    serde_json::to_writer_pretty(
        fs::File::create(report)?,
        &Probe {
            schema_version: 1,
            capture,
            reason,
        },
    )?;
    Ok(())
}

fn probe_tone() -> Vec<u8> {
    let samples = SAMPLE_RATE * PROBE_TONE_MS / 1000;
    let mut wav = Vec::new();
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + samples * 2).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&(SAMPLE_RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(samples * 2).to_le_bytes());
    for sample in 0..samples {
        let phase = sample as f32 * 440.0 * std::f32::consts::TAU / SAMPLE_RATE as f32;
        wav.extend_from_slice(&((phase.sin() * PROBE_TONE_PEAK) as i16).to_le_bytes());
    }
    wav
}

fn hear(tone: &Path) -> Result<u16, String> {
    let failed = |stage: &str| {
        format!(
            "Zipline's Microphone could not {stage} the default capture endpoint ({}).",
            diag::last_error().unwrap_or_else(|| "no diagnostic was recorded".into())
        )
    };
    let mut mic = Microphone::new().map_err(|_| failed("open"))?;
    mic.start().map_err(|_| failed("open"))?;
    let playback = play(tone);
    let deadline = Instant::now() + PLAYBACK_TIMEOUT;
    let mut peak = 0;
    let mut listen_until = None;
    loop {
        for _ in 0..64 {
            let Some(pcm) = mic.read().map_err(|_| failed("read"))? else {
                break;
            };
            peak = pcm.iter().map(|s| s.unsigned_abs()).fold(peak, u16::max);
        }
        match listen_until {
            Some(end) if Instant::now() >= end => return Ok(peak),
            Some(_) => {}
            None => match playback.try_recv() {
                Ok((true, _, end)) => listen_until = Some(end + PAD),
                Ok((false, _, _)) => {
                    return Err(
                        "Windows could not play the probe tone on the default playback endpoint."
                            .into(),
                    );
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    return Err("The probe playback thread exited.".into());
                }
                Err(mpsc::TryRecvError::Empty) if Instant::now() >= deadline => {
                    return Err("Playback of the probe tone timed out.".into());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            },
        }
        thread::sleep(POLL);
    }
}

fn play(wav: &Path) -> mpsc::Receiver<(bool, Instant, Instant)> {
    let mut filename: Vec<_> = wav.as_os_str().encode_wide().collect();
    filename.push(0);
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let start = Instant::now();
        let success = unsafe {
            PlaySoundW(
                PCWSTR(filename.as_ptr()),
                None,
                SND_FILENAME | SND_NODEFAULT | SND_SYNC,
            )
        }
        .as_bool();
        let _ = sender.send((success, start, Instant::now()));
    });
    receiver
}

fn env_path(name: &str) -> TestResult<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .ok_or_else(|| format!("set {name} via scripts/voice-harness/run.ps1").into())
}

fn measure(
    case: Case,
    root: &Path,
    voice: &mut PushToTalk<Microphone, Vosk>,
) -> TestResult<Sample> {
    let reference = words(&case.reference);
    if reference.is_empty() {
        return Err("missing reference transcript".into());
    }
    let wav = root.join(&case.wav).canonicalize()?;
    let (played, released) = capture(voice, &wav)?;
    let transcript = voice.release_and_transcribe()?.unwrap_or_default();
    let final_at = Instant::now();
    let (task_success, outcome, dispatched) = run_task(&transcript, &case.target);
    let verified_at = Instant::now();
    let errors = word_errors(&reference, &words(&transcript));
    Ok(Sample {
        case,
        transcript,
        reference_words: reference.len(),
        word_errors: errors,
        word_error_rate: errors as f64 / reference.len() as f64,
        playback_ms: played.1.duration_since(played.0).as_millis(),
        playback_end_to_final_ms: final_at.duration_since(played.1).as_millis(),
        release_to_final_ms: final_at.duration_since(released).as_millis(),
        playback_end_to_verified_ms: task_success
            .then(|| verified_at.duration_since(played.1).as_millis()),
        task_success,
        outcome,
        dispatched,
    })
}

fn capture(
    voice: &mut PushToTalk<Microphone, Vosk>,
    wav: &Path,
) -> TestResult<((Instant, Instant), Instant)> {
    voice.press_to_talk()?;
    let lead_in = Instant::now() + PAD;
    while Instant::now() < lead_in {
        voice.poll_partial()?;
        thread::sleep(POLL);
    }
    let receiver = play(wav);
    let deadline = Instant::now() + PLAYBACK_TIMEOUT;
    let (start, end) = loop {
        voice.poll_partial()?;
        match receiver.try_recv() {
            Ok((true, start, end)) => break (start, end),
            Ok((false, _, _)) => return Err("Windows could not play the fixture WAV".into()),
            Err(mpsc::TryRecvError::Disconnected) => return Err("playback thread exited".into()),
            Err(mpsc::TryRecvError::Empty) if Instant::now() >= deadline => {
                return Err("fixture playback timed out".into());
            }
            Err(mpsc::TryRecvError::Empty) => thread::sleep(POLL),
        }
    };
    while Instant::now() < end + PAD {
        voice.poll_partial()?;
        thread::sleep(POLL);
    }
    Ok(((start, end), Instant::now()))
}

struct RecordedExecutor {
    fixture: FixtureExecutor,
    action: Option<Action>,
}

impl ActionExecutor for RecordedExecutor {
    fn is_simulated(&self) -> bool {
        self.fixture.is_simulated()
    }

    fn execute(&mut self, action: &Action, route: Route) -> Result<Receipt, ActionError> {
        self.action = Some(action.clone());
        self.fixture.execute(action, route)
    }
}

fn run_task(transcript: &str, target: &str) -> (bool, String, Option<String>) {
    let decoy = if target.eq_ignore_ascii_case("Cancel") {
        "Save"
    } else {
        "Cancel"
    };
    let snapshot = Snapshot {
        version: TARGET.snapshot,
        quality: TreeQuality::Usable,
        elements: [target, decoy]
            .into_iter()
            .enumerate()
            .map(|(index, name)| Element {
                reference: ElementRef {
                    id: TARGET.id + index as u64,
                    ..TARGET
                },
                role: Role::Button,
                name: name.into(),
            })
            .collect(),
    };
    let mut events = FixtureUi::default();
    let mut actions = RecordedExecutor {
        fixture: FixtureExecutor::new(snapshot.clone(), events.event_sink()),
        action: None,
    };
    let outcome = Engine {
        reader: &mut FixtureUi::new(snapshot, []),
        events: &mut events,
        commands: &Grammar,
        safety: &FixedPolicy,
        actions: &mut actions,
        verifier: &mut EventVerifier,
    }
    .run_step(transcript, Duration::from_millis(200));
    let expected = Action {
        target: TARGET,
        operation: Operation::Invoke,
    };
    (
        actions.action.as_ref() == Some(&expected)
            && outcome == StepOutcome::Completed(Verification::Verified),
        format!("{outcome:?}"),
        actions.action.map(|action| format!("{action:?}")),
    )
}

fn peak_working_set() -> windows::core::Result<usize> {
    let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let mut counters = PROCESS_MEMORY_COUNTERS {
        cb: size,
        ..Default::default()
    };
    unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size)? };
    Ok(counters.PeakWorkingSetSize)
}

#[test]
fn task_requires_the_intended_action_even_when_the_decoy_was_verified() {
    assert!(run_task("click save", "Save").0);
    let (success, outcome, dispatched) = run_task("click cancel", "Save");
    assert!(!success);
    assert_eq!(outcome, "Completed(Verified)");
    assert!(dispatched.is_some());
    assert!(!run_task("", "Save").0);
}
